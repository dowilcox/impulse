#!/usr/bin/env python3
"""Capture the homepage's real-app micro-reels (website/assets/reels/*.{mp4,webm,png}).

Runs the dev build with `--features impulse-app/snapshot` in the headless demo
home (make_demo.py), records live GPUI frames via `record=start:30` /
`record=stop` in debug_snapshot.rs, composites the macOS window traffic lights,
and encodes web-ready MP4 (H.264), WebM (VP9) and PNG poster frames.

Usage:
  python3 scripts/docs/reels.py              # capture all reels
  python3 scripts/docs/reels.py terminal     # capture matching reel(s)
  python3 scripts/docs/reels.py --list       # list defined reels
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE))

import capture  # noqa: E402
import make_demo  # noqa: E402
import shots  # noqa: E402

OUT = REPO / "website" / "assets" / "reels"
WORK = REPO / "target" / "docs-reels"
FFMPEG = shutil.which("ffmpeg") or "/opt/homebrew/bin/ffmpeg"
TRAFFIC_LIGHTS = HERE / "traffic-lights@2x.png"

# Crisp 16:10 output matching the 1280x800 logical window at 1.25x (2x source downscaled cleanly).
OUT_W, OUT_H = 1600, 1000
FPS = 30


def session(workspaces: list, active: int = 0) -> dict:
    """The drawer is wide in every reel: at its default width a workspace's
    card with a port or a warning on it has no room for its name."""
    return make_demo.session(workspaces, active=active, sidebar_width=shots.WIDE_DRAWER_W)


REELS = [
    {
        "name": "terminal",
        "title": "Terminal & Blocks",
        "session": session([
            shots.trailhead(("terminal", "trailhead"), ("file", "trailhead/src/forecast.ts")),
            shots.FIX_ELEVATION,
            shots.SCRATCH,
        ]),
        "actions": [
            "select-workspace=fix-elevation",
            "run=claude waiting",
            "select-workspace=trailhead",
            shots.DEV_SERVER_BG,
            "sleep=0.8",
            "run=git status -sb",
            "sleep=1.0",
            "action-gap=0.15",
            f"record=start:{FPS}",
            "sleep=0.55",
            "type-draft=npm test --silent",
            "sleep=0.2",
            "submit",
            "sleep=1.55",
            "type-draft=npm run lint --silent",
            "sleep=0.2",
            "submit",
            "sleep=1.15",
            "type-draft=git switch f",
            "complete",
            "sleep=1.2",
            "record=stop",
        ],
        "delay": 6,
        "speed": 1.35,
        "poster_at": 4.2,
    },
    {
        "name": "agents",
        "title": "Coding Agents",
        "session": session([
            shots.trailhead(),
            shots.FIX_ELEVATION,
            shots.TRAIL_PHOTOS,
        ]),
        "actions": [
            "run=claude working",
            "newtab",
            "run=codex waiting",
            "select-workspace=fix-elevation",
            "run=claude turn",
            "sleep=3.5",
            "select-workspace=add-trail-photos",
            "run=claude working",
            "select-workspace=trailhead",
            "sleep=0.8",
            "action-gap=0.2",
            f"record=start:{FPS}",
            "sleep=0.9",
            # Open the titlebar's Agents menu.
            "agents-menu",
            "sleep=2.1",
            # Expand it into Agent Activity (which closes the menu).
            "command=agent_activity",
            "sleep=1.7",
            # Switch to fix-elevation to show the completed turn toolbelt + composer.
            "select-workspace=fix-elevation",
            "sleep=0.9",
            "composer=Also check @src/server.ts for any null elevation fallback",
            "sleep=1.6",
            "record=stop",
        ],
        "delay": 6,
        "speed": 1.15,
        "poster_at": 1.7,
    },
    {
        "name": "tasks",
        "title": "Parallel Tasks",
        "session": session([
            shots.trailhead(),
            shots.FIX_ELEVATION,
            shots.TRAIL_PHOTOS,
        ], active=1),
        "files": {**shots.FIX_FILES, "project.toml": '[scripts]\nsetup = "npm run lint --silent"\n'},
        "actions": [
            "until=prompt",
            shots.FIX_ELEVATION_WORK,
            "until=20:blocks:1",
            # The setup commands name folders of the Mac this runs on.
            "run=clear",
            "sleep=0.6",
            "select-workspace=add-trail-photos",
            "run=claude working",
            "select-workspace=trailhead",
            "until=prompt",
            "run=mkdir -p .git/impulse && cp {files}/project.toml .git/impulse/",
            "until=20:blocks:1",
            "trust-project-settings",
            "run=clear",
            "sleep=0.6",
            "run=git status -sb",
            "sleep=1.4",
            "action-gap=0.2",
            f"record=start:{FPS}",
            "sleep=1.0",
            "task-sheet=Add trail difficulty filter|claude|main",
            "sleep=2.0",
            "task-sheet-create",
            "sleep=2.6",
            "select-workspace=fix-elevation",
            "review",
            "sleep=1.5",
            "record=stop",
        ],
        "delay": 4,
        "speed": 1.15,
        "poster_at": 1.8,
    },
    {
        "name": "review",
        "title": "Review & History",
        "session": session([shots.trailhead()]),
        "actions": [
            "review",
            "sleep=1.2",
            "review-scope=uncommitted",
            "sleep=1.2",
            "review-reveal=src/lib/cache.ts",
            "sleep=0.6",
            "action-gap=0.2",
            f"record=start:{FPS}",
            "sleep=1.0",
            "review-comment=Expired entries count as misses here. Is that what the metrics should report?",
            "sleep=1.6",
            "review-split",
            "sleep=1.5",
            "history",
            "sleep=0.8",
            "history-all",
            "sleep=1.7",
            "record=stop",
        ],
        "delay": 5,
        "poster_at": 1.8,
    },
    {
        "name": "editor",
        "title": "Editor & Splits",
        "session": session([
            shots.trailhead({
                "panes": [
                    ("terminal", "trailhead"),
                    ("file", "trailhead/src/server.ts"),
                    ("terminal", "trailhead"),
                ],
                "layout": {
                    "axis": "horizontal",
                    "ratios": [0.5, 0.5],
                    "children": [
                        {"pane": 0},
                        {
                            "axis": "vertical",
                            "ratios": [0.64, 0.36],
                            "children": [{"pane": 1}, {"pane": 2}],
                        },
                    ],
                },
            }),
        ]),
        "actions": [
            "run=npm run dev",
            "sleep=2.0",
            "focus-pane=1",
            "sleep=0.5",
            "action-gap=0.2",
            f"record=start:{FPS}",
            "sleep=1.3",
            "open=README.md",
            "sleep=0.5",
            "preview-beside",
            "sleep=1.6",
            "type-palette=>split",
            "sleep=1.4",
            "record=stop",
        ],
        "delay": 5,
        "poster_at": 0.4,
    },
]


def run_reel(reel: dict) -> None:
    name = reel["name"]
    folder = WORK / name
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True, exist_ok=True)
    OUT.mkdir(parents=True, exist_ok=True)

    print(f"→ Recording {name}…", flush=True)
    capture.prepare(reel, folder)

    session_file = folder / "session.json"
    session_file.write_text(json.dumps(reel["session"], indent=2))
    actions_file = folder / "actions.json"
    actions = [a.replace("{files}", str(folder)) for a in reel["actions"]]
    actions_file.write_text(json.dumps(actions, indent=2))

    env = capture.environment(shutil.which("zsh") or "/bin/zsh")
    env["IMPULSE_FFMPEG"] = FFMPEG

    width, height = reel.get("size", (1280, 800))
    args = [
        "--impulse-snapshot", str(folder),
        "--impulse-snapshot-no-lsp",
        "--impulse-snapshot-delay", str(reel.get("delay", 5)),
        "--impulse-snapshot-size", f"{width}x{height}",
        "--impulse-snapshot-session", str(session_file),
        "--impulse-snapshot-actions-file", str(actions_file),
    ]
    ok = capture.run_app(args, env, 180)
    capture.cleanup()
    if not ok:
        sys.exit(f"{name}: timed out waiting for impulse-app")

    raw_mp4 = folder / "reel-raw.mp4"
    if not raw_mp4.exists():
        log = folder / "snapshot.log"
        detail = log.read_text() if log.exists() else "no snapshot.log"
        sys.exit(f"{name}: missing {raw_mp4}\n{detail}")

    meta = json.loads((folder / "reel-meta.json").read_text())
    src_w, src_h = meta["width"], meta["height"]
    scale_factor = round(src_w / width)
    tl_x = 11 * scale_factor
    tl_y = 11 * scale_factor
    print(f"  captured {meta['frames']} frames at {src_w}x{src_h} @ {meta['fps']}fps", flush=True)

    # Composite traffic lights (scaled if 1x), optionally tighten pacing, and downscale cleanly.
    speed = float(reel.get("speed", 1.0))
    pts = f",setpts=PTS/{speed:.3f},fps={FPS}" if speed != 1.0 else ""
    if scale_factor == 2:
        filt = (
            f"[0:v][1:v]overlay={tl_x}:{tl_y}:format=auto,"
            f"scale={OUT_W}:{OUT_H}:flags=lanczos{pts},format=yuv420p[v]"
        )
    else:
        filt = (
            f"[1:v]scale=iw/2:ih/2:flags=lanczos[tl];"
            f"[0:v][tl]overlay={tl_x}:{tl_y}:format=auto,"
            f"scale={OUT_W}:{OUT_H}:flags=lanczos{pts},format=yuv420p[v]"
        )

    out_mp4 = OUT / f"{name}.mp4"
    out_webm = OUT / f"{name}.webm"
    out_png = OUT / f"{name}.png"

    # 1. H.264 MP4 (faststart for instant browser streaming)
    subprocess.run([
        FFMPEG, "-y", "-loglevel", "error",
        "-i", str(raw_mp4),
        "-i", str(TRAFFIC_LIGHTS),
        "-filter_complex", filt,
        "-map", "[v]",
        "-c:v", "libx264", "-profile:v", "high", "-level", "4.1",
        "-preset", "slow", "-crf", "22",
        "-movflags", "+faststart", "-an",
        str(out_mp4),
    ], check=True)

    # 2. VP9 WebM (smaller payload on Chrome/Firefox/Edge)
    subprocess.run([
        FFMPEG, "-y", "-loglevel", "error",
        "-i", str(raw_mp4),
        "-i", str(TRAFFIC_LIGHTS),
        "-filter_complex", filt,
        "-map", "[v]",
        "-c:v", "libvpx-vp9", "-crf", "31", "-b:v", "0",
        "-deadline", "good", "-cpu-used", "2", "-row-mt", "1", "-an",
        str(out_webm),
    ], check=True)

    # 3. Crisp poster PNG for immediate paint & reduced-motion fallback
    poster_at = str(reel.get("poster_at", 1.0))
    subprocess.run([
        FFMPEG, "-y", "-loglevel", "error",
        "-ss", poster_at,
        "-i", str(out_mp4),
        "-frames:v", "1",
        str(out_png),
    ], check=True)

    mp4_kb = out_mp4.stat().st_size / 1024
    webm_kb = out_webm.stat().st_size / 1024
    png_kb = out_png.stat().st_size / 1024
    print(f"  wrote {out_mp4.name} ({mp4_kb:.0f} KB), {out_webm.name} ({webm_kb:.0f} KB), {out_png.name} ({png_kb:.0f} KB)", flush=True)


def main() -> None:
    if not Path(FFMPEG).exists():
        sys.exit(f"ffmpeg not found at {FFMPEG}")
    if not capture.APP.exists():
        sys.exit(f"missing {capture.APP}; build with: {capture.BUILD}")

    args = sys.argv[1:]
    if "--list" in args:
        for r in REELS:
            print(f"{r['name']:12s} {r['title']}")
        return

    wanted = [r for r in REELS if not args or any(r["name"].startswith(a) for a in args)]
    if not wanted:
        sys.exit(f"no reels match {args}")

    for reel in wanted:
        run_reel(reel)


if __name__ == "__main__":
    main()
