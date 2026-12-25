#!/usr/bin/env python3
"""Smoke checks before a release: drive the dev build through what people
do (edit and save, run commands in each shell, the impulse CLI, agents,
trust and language servers, tasks, session restore) and check the results
on disk, in git and in the app's own state.

Each scenario rebuilds the screenshots' demo world (scripts/docs/make_demo.py)
plus files of its own, launches the dev build (target/debug/impulse-app, or
IMPULSE_SNAPSHOT_APP) headless the way scripts/docs/capture.py does
(invisible windows, a stand-in home, events delivered inside the app, so it
runs while you work), runs its actions (impulse-app/src/debug_snapshot.rs)
and checks the JSON state they dump. Nothing it runs talks to the network
except the language server install.

usage: run.py [--list] [NAME_OR_PREFIX ...]

Build the app first: `cargo build -p impulse-app -p impulse-cli` (what
scripts/build.sh --dev runs), on the Mac with `--features
impulse-app/snapshot` added for the window images.
Each scenario's actions, dumps and final window images are left in
target/smoke/<name>/.

On the Mac the app's windows stay transparent and are rendered off screen;
on Linux it runs on the X server in DISPLAY (Xvfb), and the scenarios'
shells are found on PATH when they aren't where a Mac has them.
"""

from __future__ import annotations

import contextlib
import ctypes
import ctypes.util
import json
import os
import shutil
import signal
import subprocess
import sys
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(REPO / "scripts" / "docs"))
import capture  # noqa: E402  (the app and its launch environment)
import make_demo  # noqa: E402

from scenarios import SCENARIOS  # noqa: E402

WORK = REPO / "target" / "smoke"
DATA = make_demo.data_dir("impulse-dev")


class Run:
    """One scenario's outcome: its dumps, and what passed or failed."""

    def __init__(self, name: str, folder: Path):
        self.name = name
        self.folder = folder
        self.passed: list[str] = []
        self.failed: list[str] = []

    def dump(self, name: str, launch: int = 1) -> dict:
        path = self.folder / f"run{launch}" / f"{name}.json"
        if not path.exists():
            self.fail(f"no {name} dump (run{launch})")
            return {"tabs": [], "workspaces": [], "toasts": [], "sheets": [], "results": {}, "failures": []}
        return json.loads(path.read_text())

    def expect(self, ok: bool, what: str, detail: object = None) -> bool:
        if ok:
            self.passed.append(what)
        else:
            self.fail(what if detail is None else f"{what}\n      {str(detail)[:600]}")
        return ok

    def fail(self, what: str) -> None:
        self.failed.append(what)


# ---------------------------------------------------------------------------
# Running the app


def stop_leftovers() -> None:
    """Stop whatever a run left in the demo (shells, agents, language
    servers, a less): they'd hold files and ports for the next one."""
    demo = str(make_demo.DEMO)
    pids = set()
    listing = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True).stdout
    for line in listing.splitlines():
        pid, _, command = line.strip().partition(" ")
        if demo in command or str(WORK) in command:
            pids.add(int(pid))
    cwds = subprocess.run(["lsof", "-a", "-d", "cwd", "-Fpn"], capture_output=True, text=True).stdout
    pid = None
    for line in cwds.splitlines():
        if line.startswith("p"):
            pid = int(line[1:])
        elif line.startswith("n") and pid and line[1:].startswith(demo):
            pids.add(pid)
    for pid in pids - {os.getpid()}:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


@contextlib.contextmanager
def own_frame(wanted: bool):
    """On a bare X server (Xvfb), what tells the app that a window manager
    and compositor are there which let it draw the window's frame itself,
    with a shadow around it: the workbench then isn't at the window's corner.
    Never where a real window manager runs, nor on the Mac."""
    library = ctypes.util.find_library("X11") if wanted and not capture.MAC else None
    if not library:
        yield
        return
    x11 = ctypes.CDLL(library)
    handle, number = ctypes.c_void_p, ctypes.c_ulong
    x11.XOpenDisplay.restype = handle
    x11.XDefaultRootWindow.argtypes, x11.XDefaultRootWindow.restype = [handle], number
    x11.XInternAtom.argtypes, x11.XInternAtom.restype = [handle, ctypes.c_char_p, ctypes.c_int], number
    x11.XListProperties.argtypes = [handle, number, ctypes.POINTER(ctypes.c_int)]
    x11.XListProperties.restype = ctypes.POINTER(number)
    x11.XFree.argtypes = [handle]
    x11.XFree.restype = ctypes.c_int
    x11.XChangeProperty.argtypes = [handle, number, number, number, ctypes.c_int, ctypes.c_int,
                                    ctypes.POINTER(number), ctypes.c_int]
    x11.XDeleteProperty.argtypes = [handle, number, number]
    x11.XSync.argtypes = [handle, ctypes.c_int]
    x11.XCloseDisplay.argtypes = [handle]
    display = x11.XOpenDisplay(None)
    if not display:
        yield
        return
    root = x11.XDefaultRootWindow(display)

    def atom(name: str) -> int:
        return x11.XInternAtom(display, name.encode(), 0)

    count = ctypes.c_int()
    listed = x11.XListProperties(display, root, ctypes.byref(count))
    try:
        managed = bool(listed) and atom("_NET_SUPPORTED") in [listed[n] for n in range(count.value)]
    finally:
        if listed:
            x11.XFree(listed)
    # XA_ATOM and XA_WINDOW, by their fixed numbers.
    hints = [] if managed else [("_NET_SUPPORTED", 4, atom("_GTK_FRAME_EXTENTS")), ("_NET_WM_CM_OWNER", 33, root)]
    for name, kind, value in hints:
        x11.XChangeProperty(display, root, atom(name), kind, 32, 0, ctypes.byref(number(value)), 1)
    x11.XSync(display, 0)
    # The connection stays open: a server whose last client leaves forgets
    # its properties.
    try:
        yield
    finally:
        for name, _, _ in hints:
            x11.XDeleteProperty(display, root, atom(name))
        x11.XSync(display, 0)
        x11.XCloseDisplay(display)


def launch(scenario: dict, out: Path, actions: list[str], session_file: Path) -> bool:
    """Runs the app until its actions are done. False if it had to be stopped."""
    out.mkdir(parents=True)
    # Always end with the state, so waits that timed out are reported.
    (out / "actions.json").write_text(json.dumps([*actions, "dump=final"], indent=1, ensure_ascii=False))
    shell = scenario.get("shell", "/bin/zsh")
    if not Path(shell).exists():
        # Where this system has it (Linux has no /opt/homebrew).
        shell = shutil.which(Path(shell).name) or shell
    # XDG_CONFIG_HOME: where Agent Integration finds opencode's config, the
    # demo home's.
    env = capture.environment(shell)
    args = [
        "--impulse-snapshot", str(out),
        "--impulse-snapshot-delay", "2",
        "--impulse-snapshot-session", str(session_file),
        "--impulse-snapshot-actions-file", str(out / "actions.json"),
    ]
    if not scenario.get("lsp"):
        args.append("--impulse-snapshot-no-lsp")
    if scenario.get("persist"):
        args.append("--impulse-snapshot-persist")
    with own_frame(scenario.get("own_frame", False)):
        return capture.run_app(args, env, scenario.get("timeout", 240))


def prepare(scenario: dict) -> None:
    make_demo.main()
    settings_file = DATA / "settings.json"
    settings = json.loads(settings_file.read_text())
    settings.update(scenario.get("settings", {}))
    settings_file.write_text(json.dumps(settings, indent=2))
    if "setup" in scenario:
        scenario["setup"]()


def run_scenario(scenario: dict) -> Run:
    folder = WORK / scenario["name"]
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir(parents=True)
    run = Run(scenario["name"], folder)
    stop_leftovers()
    prepare(scenario)
    session_file = folder / "session.json"
    session_file.write_text(json.dumps(scenario["session"], indent=2))
    launches = [(scenario["actions"], session_file)]
    if "relaunch" in scenario:
        # The second launch restores the session the first one saved.
        launches.append((scenario["relaunch"], DATA / "session-state.json"))
    for number, (actions, session) in enumerate(launches, start=1):
        if not launch(scenario, folder / f"run{number}", actions, session):
            run.fail(f"run{number} didn't finish in {scenario.get('timeout', 240)} s (stopped)")
        for failure in run.dump("final", number).get("failures", []):
            run.fail(f"run{number}: {failure}")
        if number < len(launches):
            stop_leftovers()
    try:
        scenario["check"](run)
    except Exception:
        run.fail("check raised:\n" + traceback.format_exc())
    stop_leftovers()
    return run


def main() -> None:
    args = sys.argv[1:]
    if args[:1] == ["--list"]:
        for scenario in SCENARIOS:
            print(f"{scenario['name']:<16} {scenario['about']}")
        return
    if not capture.APP.exists():
        sys.exit(f"{capture.APP} is missing: run {capture.BUILD} first")
    selected = [s for s in SCENARIOS if not args or any(s["name"].startswith(a) for a in args)]
    if not selected:
        sys.exit("no scenarios match")
    results = []
    for scenario in selected:
        started = time.time()
        print(f"{scenario['name']} …", flush=True)
        run = run_scenario(scenario)
        results.append(run)
        status = "ok" if not run.failed else f"{len(run.failed)} FAILED"
        print(f"  {len(run.passed)} passed, {status}  ({time.time() - started:.0f}s)", flush=True)
        for failure in run.failed:
            print(f"  ✗ {failure}", flush=True)
    failed = [run for run in results if run.failed]
    total = sum(len(run.passed) for run in results)
    print(f"\n{total} checks passed; " + (f"{len(failed)} scenario(s) failed: {', '.join(r.name for r in failed)}"
                                         if failed else "every scenario passed."))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
