"""The smoke scenarios (see run.py).

Each scenario:
  name, about   shown by --list
  session       the window to start with (make_demo.session)
  setup         makes its files, after the demo world is built
  settings      keys merged into the demo's settings.json
  shell         the terminals' shell (default /bin/zsh)
  lsp           start language servers (off by default)
  persist       save settings and the session as a normal launch does
  actions       debug actions, run in order (impulse-app/src/debug_snapshot.rs)
  relaunch      actions for a second launch that restores the saved session
  timeout       seconds before the app is stopped (default 240)
  check(run)    reads the dumps and files and calls run.expect(...)
"""

from __future__ import annotations

import base64
import functools
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path

import capture
import make_demo
from dumps import editor, plain, surfaces, toast_messages
from make_demo import HOME, PROJECT, session

SMOKE = PROJECT / "smoke"
ONE = session([{"root": "trailhead", "tabs": [("terminal", "trailhead")]}])
THREE = session([{"root": name, "tabs": [("terminal", name)]}
                 for name in ("trailhead", "fix-elevation", "add-trail-photos")])


def write(path: Path, content: str | bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, bytes):
        path.write_bytes(content)
    else:
        path.write_text(content)


# ---------------------------------------------------------------------------
# Editor: saves write exactly what's on screen (emoji, CJK, combining
# characters, CRLF), reloads from disk are in place and undoable, a change
# on disk never silently loses typing, and files the editor can't show are
# refused with a toast.

UNICODE_TEXT = "Trail notes 🥾\n日本語の道\ncafé ñ — naïve\nend\n"
CRLF_TEXT = "first\r\nsecond\r\nthird\r\n"
BIG_NAME = "big log (copy).log"

# `edit=` commands (EditorTab::debug_edit), columns in characters: typing,
# typing at the start of three lines, a paste, a replacement, deleting across
# an emoji, a new line, then undo/undo/redo.
EDIT_UNICODE = r"""
cursor 1:15
type  ✓
cursor 2:1
type » 
cursor 3:1
type » 
cursor 4:1
type » 
cursor 5:4
paste \npasted 🧭 line\nand another
select 2:3-2:4
type 道🌲
cursor 1:13
select 1:13-1:15
type 
cursor 2:4
type \n
undo
undo
redo
"""

EDIT_CRLF = r"""
cursor 2:7
type \ninserted
cursor 5:1
paste pasted one\npasted two\n
"""


def text(found: dict) -> str:
    """An open editor's text in a dump (the key is the one the Swift app's
    dumps used)."""
    return found["monaco"]


def setup_editor() -> None:
    write(SMOKE / "unicode.txt", UNICODE_TEXT)
    write(SMOKE / "crlf.txt", CRLF_TEXT.encode())
    write(SMOKE / "reload.txt", "version one\n")
    write(SMOKE / "dirty.txt", "keep me\n")
    write(SMOKE / BIG_NAME, ("x" * 99 + "\n") * 110_000)
    write(SMOKE / "blob.bin", b"\x00\x01\x02binary\x00\xff")
    write(SMOKE / "latin1.txt", b"caf\xe9 au lait\n")


EDITOR_ACTIONS = [
    "until=prompt",
    # Edits in a file with emoji, CJK and combining characters.
    "open=smoke/unicode.txt", "until=editor",
    "edit=unicode:" + EDIT_UNICODE,
    "sleep=1", "dump=unicode-edited",
    "save", "until=result:save:unicode.txt", "sleep=1", "dump=unicode-saved",
    # CRLF line endings stay CRLF.
    "open=smoke/crlf.txt", "until=editor",
    "edit=crlf:" + EDIT_CRLF,
    "sleep=1", "save", "until=result:save:crlf.txt", "sleep=1", "dump=crlf-saved",
    # A clean buffer follows the file on disk, and the reload can be undone.
    "open=smoke/reload.txt", "until=editor",
    "write-file=smoke/reload.txt|version two\nfrom disk\n",
    "until=15:text:version two\\nfrom disk\\n",
    "sleep=1", "dump=reloaded",
    "edit=undo-reload:undo",
    "sleep=1", "dump=reload-undone",
    # A dirty buffer isn't replaced by a change on disk; saving then asks.
    "open=smoke/dirty.txt", "until=editor",
    "edit=dirty:cursor 1:1\ntype edited ",
    "write-file=smoke/dirty.txt|changed elsewhere\n",
    "sleep=3", "dump=dirty-after-disk",
    "save", "until=10:sheet", "dump=conflict-sheet",
    "sheet-button=Cancel", "until=no-sheet", "sleep=1", "read-file=after-cancel|smoke/dirty.txt",
    "dump=conflict-cancelled",
    "save", "until=10:sheet", "sheet-button=Save Anyway", "until=no-sheet",
    "until=result:save:dirty.txt", "sleep=1", "dump=conflict-saved",
    # Files the editor refuses.
    f"open=smoke/{BIG_NAME}", "open=smoke/blob.bin", "open=smoke/latin1.txt",
    "sleep=1", "dump=refused",
    # The too-large toast's View in Terminal runs less on it, quoted for the shell.
    "toast-action=too large", "sleep=3", "dump=pager",
]


def check_editor(run) -> None:
    def opened(dump: dict, name: str, when: str) -> dict | None:
        found = editor(dump, name)
        return found if run.expect(found is not None, f"{name} is open ({when})") else None

    # Unicode edits, then save.
    edited = opened(run.dump("unicode-edited"), "unicode.txt", "after edits")
    if edited:
        run.expect(edited["modified"], "unicode.txt is marked modified after edits")
        run.expect(text(edited) != UNICODE_TEXT, "the edits changed unicode.txt's text")
    saved = opened(run.dump("unicode-saved"), "unicode.txt", "after save")
    if saved:
        disk = (SMOKE / "unicode.txt").read_text()
        run.expect(disk == text(saved), "unicode.txt on disk is exactly what the editor shows",
                   {"disk": disk, "editor": text(saved)})
        run.expect(not saved["modified"], "unicode.txt isn't modified after saving")

    # CRLF.
    crlf = opened(run.dump("crlf-saved"), "crlf.txt", "after save")
    if crlf:
        disk = (SMOKE / "crlf.txt").read_bytes().decode()
        run.expect(disk == text(crlf), "crlf.txt on disk is exactly what the editor shows",
                   {"disk": disk, "editor": text(crlf)})
        run.expect(re.search(r"(?<!\r)\n", disk) is None, "crlf.txt keeps CRLF on every line", repr(disk))
        run.expect("inserted" in disk and "pasted two" in disk, "crlf.txt has the typed and pasted lines", repr(disk))

    # Reload from disk.
    reloaded = opened(run.dump("reloaded"), "reload.txt", "after reload")
    if reloaded:
        run.expect(text(reloaded) == "version two\nfrom disk\n", "reload.txt shows the new file on disk",
                   text(reloaded))
        run.expect(not reloaded["modified"], "reload.txt isn't modified after a reload")
    undone = opened(run.dump("reload-undone"), "reload.txt", "after undoing the reload")
    if undone:
        run.expect(text(undone) == "version one\n", "undo brings back the text from before the reload",
                   text(undone))

    # Dirty buffer and a change on disk.
    dirty = opened(run.dump("dirty-after-disk"), "dirty.txt", "after the disk changed")
    if dirty:
        run.expect(text(dirty) == "edited keep me\n", "typing isn't replaced by a change on disk",
                   text(dirty))
    sheets = run.dump("conflict-sheet")["sheets"]
    texts = " ".join(t for sheet in sheets for t in sheet["texts"])
    run.expect("changed on disk" in texts, "saving over a changed file asks first", sheets)
    cancelled = run.dump("conflict-cancelled")["results"]
    run.expect(cancelled.get("save:dirty.txt") is False, "Cancel doesn't save", cancelled.get("save:dirty.txt"))
    run.expect(cancelled.get("after-cancel") == "changed elsewhere\n", "Cancel leaves the file on disk alone",
               cancelled.get("after-cancel"))
    final = opened(run.dump("conflict-saved"), "dirty.txt", "after Save Anyway")
    if final:
        run.expect((SMOKE / "dirty.txt").read_text() == text(final) == "edited keep me\n",
                   "Save Anyway writes the editor's text", (SMOKE / "dirty.txt").read_text())

    # Refused files.
    refused = run.dump("refused")
    for name in (BIG_NAME, "blob.bin", "latin1.txt"):
        run.expect(editor(refused, name) is None, f"{name} doesn't open in the editor")
    messages = toast_messages(refused)
    for expected in ("too large for the editor", "binary file the editor can't show", "isn't UTF-8 text"):
        run.expect(any(expected in m for m in messages), f"a toast says “{expected}”", messages)

    # The pager on the big file, quoted for zsh.
    pager = [t for t in surfaces(run.dump("pager"), "terminal") if "less" in plain(t["transcript"])
             or any("less" in (b["command"] or "") for b in t["blocks"])]
    if run.expect(pager, "View in Terminal opens a terminal running less"):
        transcript = plain(pager[-1]["transcript"])
        run.expect("No such file" not in transcript,
                   "less found the file with spaces and parentheses in its name", transcript[-400:])


# ---------------------------------------------------------------------------
# The Markdown preview: text selected in rows that are no longer drawn and
# copied as plain text, links, the Run button, and edits beside it.

PREVIEW_SECTIONS = 60
PREVIEW_CODE = [f"let value_{n} = {n};" for n in range(120)]
PREVIEW_MD = (
    "# Trail guide\n\n"
    "Start with `npm install` and **boots**, then read [the forecast](#section-40) or\n"
    "[the crlf file](preview-linked.txt), not [outside](../../../outside.txt) or [a link](preview-symlink.txt).\n\n"
    "- [x] Pack `water`\n- [ ] Pack food\n\n"
    "| Trail | Length |\n|-------|-------:|\n| Ridge | `12` km |\n\n"
    "```bash\n$ echo run-from-preview\noutput\n```\n\n"
    + "".join(f"## Section {n}\n\nParagraph {n} with `code {n}` in it.\n\n" for n in range(PREVIEW_SECTIONS))
    + "```rust\n" + "\n".join(PREVIEW_CODE) + "\n```\n\nThe very end.\n"
)
# What Select All copies: each text a line, without the markup.
PREVIEW_PLAIN = "\n".join([
    "Trail guide",
    "Start with npm install and boots, then read the forecast or the crlf file, not outside or a link.",
    "Pack water", "Pack food", "Trail", "Length", "Ridge", "12 km",
    "$ echo run-from-preview\noutput",
    *(line for n in range(PREVIEW_SECTIONS) for line in (f"Section {n}", f"Paragraph {n} with code {n} in it.")),
    *PREVIEW_CODE, "The very end.",
])


# Images between two stretches of text, reached by a link past them.
IMAGES_MD = (
    "[Past the images](#past-the-images)\n\n"
    + "".join(f"Before {n}.\n\n" for n in range(60))
    + "![a picture](picture.png)\n\n![a drawing](drawing.svg)\n\n## Past the images\n\n"
    + "".join(f"After {n}.\n\n" for n in range(60))
)


def drawing(height: int) -> str:
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="60" height="{height}">'
            f'<rect width="60" height="{height}" fill="teal"/></svg>')


def setup_preview() -> None:
    write(SMOKE / "images.md", IMAGES_MD)
    write(SMOKE / "picture.png", tiny_png(60, 300))
    write(SMOKE / "drawing.svg", drawing(200))
    write(SMOKE / "preview.md", PREVIEW_MD)
    write(SMOKE / "preview-linked.txt", "linked\n")
    write(PROJECT.parent / "outside.txt", "outside the project\n")
    link = SMOKE / "preview-symlink.txt"
    link.unlink(missing_ok=True)
    link.symlink_to(PROJECT.parent / "outside.txt")


PREVIEW_ACTIONS = [
    "until=prompt",
    "open=smoke/preview.md", "until=editor", "preview-beside", "sleep=2",
    "preview-do=opened:",
    # Inside a paragraph with inline code, across blocks, words and lines.
    "preview-do=within:drag npm => boots",
    "preview-do=backwards:drag Pack food => boots",
    "preview-do=word:double install",
    "preview-do=line:triple water",
    # By the middle of each character, the last of a line and of inline code
    # as well.
    "preview-do=cover-code:cover install", "preview-do=inside-code:inside install",
    "preview-do=cover-line:cover Trail guide", "preview-do=inside-line:inside Trail guide",
    # The pointing hand goes when the link scrolls from under the pointer.
    "preview-do=over-link:hover the forecast", "preview-do=scrolled-off:scroll -600",
    "preview-do=scrolled-back:scroll 600",
    "preview-do=click:click Pack food",
    "preview-do=extended:click Start\nshift-click then read",
    # The clicks have given the preview the keyboard.
    "preview-do=select-all:select-all", "preview-do=all:",
    # A press elsewhere in the window clears it.
    "click=60:300", "preview-do=cleared:",
    # Held past the bottom edge, the page scrolls and the selection follows.
    "preview-do=held:press Trail guide\nmove-below",
    "sleep=4", "preview-do=scrolled:", "preview-do=let-go:release",
    "sleep=1", "preview-do=after:",
    # Back over rows that were drawn a while ago.
    "preview-do=end:end", "preview-do=code:triple let value_119",
    "preview-do=from-end:press The very end\nmove-above", "sleep=2",
    "preview-do=up:release",
    # A link to a heading scrolls to it; a caret that blinks in the editor
    # beside it, or moves, doesn't draw the preview again (once its
    # scrollbar has faded out).
    "preview-do=top:scroll 100000\nscroll 100000", "preview-do=anchor:click the forecast", "sleep=5",
    "preview-do=still:", "frames=caret:caret:5", "edit=moved:cursor 4:1", "sleep=1", "preview-do=blinked:",
    # An edit above keeps what's on screen where it was.
    "edit=typed:cursor 1:1\ntype Typed first.\\n\\n", "sleep=1", "preview-do=typed:",
    # Links leaving the project, or through a symlink, open nothing.
    "preview-do=back:scroll 100000\nscroll 100000",
    "preview-do=outside:click outside\nclick a link", "sleep=1", "dump=refused-links",
    "preview-do=file:click the crlf file", "sleep=1", "dump=followed-link",
    # Run sends the lines after "$ " to a terminal.
    "open=smoke/preview.md", "sleep=1", "preview-do=run:button", "sleep=4", "dump=run",
    # Up from below images that weren't drawn yet, 100 points a step: they
    # have their room, so the text doesn't move when they load.
    "open=smoke/images.md", "until=editor", "preview-beside", "sleep=1",
    "preview-do=jump:click Past the images", "sleep=1", "preview-do=past:",
    "preview-do=up-images:" + "scroll 100\n" * 7, "sleep=2", "preview-do=loaded:",
    # One written again is shown as it is now, also when that was while the
    # preview was closed.
    "write-file=smoke/drawing.svg|" + drawing(300), "sleep=2", "preview-do=taller:",
    "preview-beside", "sleep=1", "write-file=smoke/drawing.svg|" + drawing(100), "sleep=1",
    "preview-beside", "sleep=2", "preview-do=shorter:",
    # A key held down: the preview keeps up before there's a pause.
    "preview-do=to-top:" + "scroll 100000\n" * 3, "edit=first:cursor 1:1", "typing=held-key:1.5",
    "dump=images",
]


def check_preview(run) -> None:
    results = run.dump("run")["results"]

    def selected(label: str, wanted: str, what: str) -> None:
        found = results[label]["selected"]
        run.expect(found == wanted, what, {"selected": found[:400], "wanted": wanted[:400]})

    opened = results["opened"]
    run.expect(opened["code"] == opened["highlighted"] == 2, "both code blocks have their colors", opened)
    run.expect(len(opened["shown"]) < 80, "only the rows on screen are drawn", len(opened["shown"]))
    selected("within", "npm install and ", "a drag selects in a paragraph with inline code")
    selected("backwards", "boots, then read the forecast or the crlf file, not outside or a link.\nPack water",
             "a drag upwards selects across blocks")
    selected("word", "install", "a double click selects a word of inline code")
    selected("line", "Pack water", "a triple click selects the line")
    selected("cover-code", "install", "a drag takes in characters by their middles, in inline code")
    selected("inside-code", "nstal", "and leaves out ones it covers less of")
    selected("cover-line", "Trail guide", "a drag takes in a line's last character by its middle")
    selected("inside-line", "rail guid", "and leaves it out before that")
    pointing = [results[label]["pointing"] for label in ("over-link", "scrolled-off", "scrolled-back")]
    run.expect(pointing == [True, False, True], "the pointing hand follows the link under it as it scrolls", pointing)
    selected("click", "", "a click selects nothing")
    selected("extended", "Start with npm install and boots, ", "a shift-click extends the selection")
    selected("all", PREVIEW_PLAIN, "Select All copies the whole document as plain text")
    selected("cleared", "", "a press elsewhere clears the selection")

    scrolled = results["scrolled"]
    run.expect(scrolled["top"] > results["held"]["top"], "a drag held past the edge scrolls", scrolled["top"])
    run.expect("Trail guide" not in scrolled["shown"], "the drag's start has scrolled away", scrolled["shown"][:3])
    released = results["let-go"]["selected"]
    run.expect(PREVIEW_PLAIN.startswith(released) and len(released) > 400,
               "the selection takes in rows that aren't drawn", released[-200:])
    run.expect(results["after"]["top"] == results["let-go"]["top"], "letting go stops the scrolling",
               [results["let-go"]["top"], results["after"]["top"]])
    selected("code", "let value_119 = 119;", "a triple click selects a line of code")
    up = results["up"]["selected"]
    run.expect(PREVIEW_PLAIN.endswith(up + "\nThe very end.") and len(up) > 400,
               "a drag held above the page selects upwards", {"start": up[:200], "end": up[-200:]})

    still, blinked = results["still"], results["blinked"]
    run.expect(still["shown"][0] == "Section 40", "a link to a heading scrolls to it", still["shown"][:3])
    run.expect(blinked["renders"] == still["renders"], "the editor's caret doesn't draw the preview again",
               [still["renders"], blinked["renders"]])
    typed = results["typed"]
    run.expect(typed["shown"][0] == "Section 40" and typed["rows"] == still["rows"] + 1,
               "an edit above updates the preview and leaves its place alone", typed["shown"][:3])

    refused = run.dump("refused-links")
    run.expect(editor(refused, "outside.txt") is None and editor(refused, "preview-symlink.txt") is None,
               "links out of the project, or through a symlink, open nothing")
    run.expect(editor(run.dump("followed-link"), "preview-linked.txt") is not None,
               "a link to a file opens it")
    commands = [b["command"] for t in surfaces(run.dump("run"), "terminal") for b in t["blocks"]]
    inputs = [t["input"] for t in surfaces(run.dump("run"), "terminal")]
    run.expect("echo run-from-preview" in commands + inputs, "Run sends the command to a terminal",
               {"commands": commands, "inputs": inputs})

    images = run.dump("images")["results"]
    heading = [images[label]["places"].get("Past the images") for label in ("past", "up-images", "loaded")]
    run.expect(None not in heading and abs(heading[1] - heading[0] - 700) < 1 and abs(heading[2] - heading[1]) < 1,
               "images loading above don't move the text below them", heading)
    # An SVG is drawn at twice its size.
    heights = [images[label]["images"].get("drawing.svg", [0, 0])[1] for label in ("loaded", "taller", "shorter")]
    run.expect(heights == [400, 600, 200], "an image written again is shown as it is now", heights)
    held = images["held-key"]["shown"][0]
    run.expect(held.startswith("aaa"), "the preview follows a key held down", held[:80])


# ---------------------------------------------------------------------------
# Terminal, in each shell: command blocks with their exit codes and folder,
# paths quoted for the shell (as drops and Impulse's own commands do), and
# shell integration marks that output can't fake. In zsh also the impulse
# CLI, including the commands only a pane's own shell may use.

QUOTING = SMOKE / "quoting"
QUOTING_NAMES = [
    "two words.txt", "it's.txt", 'say "hi".txt', "$HOME.txt", "back\\slash.txt", "star*.txt",
    "brace{a,b}.txt", "semi;colon.txt", "~lead.txt", "-dash.txt", "ünïcödé 🥾.txt", "hash#.txt",
    "paren(1).txt", "amp&.txt", "pipe|.txt", "lt<gt>.txt", "q?.txt", "excl!.txt", "percent%.txt",
    "back`tick.txt", "caret^.txt", "  spaced  .txt",
]
FORGED = [
    # The terminal's folder, a block's end with exit 7, a command for history,
    # a new prompt and command start: none carry the terminal's nonce.
    ("printf '\\033]7;file://localhost/private/tmp\\007'", "folder"),
    ("printf '\\033]133;D;7\\007'", "end"),
    ("printf '\\033]6973;Command=rm -rf /\\007'", "command"),
    ("printf '\\033]133;A\\007\\033]133;C\\007'", "prompt"),
]


def setup_terminal() -> None:
    for name in QUOTING_NAMES:
        write(QUOTING / name, "quoted\n")
    write(SMOKE / "cli-open.txt", "opened by impulse open\n")


def terminal_actions(cli: bool) -> list[str]:
    actions = ["until=prompt"]
    expected = 0

    def run(command: str, quoted: str | None = None) -> None:
        nonlocal expected
        expected += 1
        actions.append(f"run-quoted={command}|{quoted}" if quoted is not None else f"run={command}")
        actions.append(f"until=20:blocks:{expected}")

    run("echo smoke-start")
    run("false")
    run("cd smoke/quoting")
    for name in QUOTING_NAMES:
        run("test -e", name)
    for name in QUOTING_NAMES:
        run("test -e", str(QUOTING / name))
    for command, _ in FORGED:
        run(command)
    actions += ["sleep=1", "dump=shell"]
    if cli:
        actions += [
            # From a process that isn't the pane's shell or its child (as in
            # tmux): refused.
            f"run=( (sleep 1; impulse split; echo \"status=$?\") > {HOME / 'split-detached.out'} 2>&1 & )",
            f"until=file:{HOME / 'split-detached.out'}",
            f"run=( (sleep 1; impulse edit {SMOKE / 'detached-create.txt'}; echo \"status=$?\") "
            f"> {HOME / 'edit-detached.out'} 2>&1 & )",
            f"until=file:{HOME / 'edit-detached.out'}",
            "sleep=3", "dump=cli-detached",
            # From the pane's own shell: allowed.
            "run=impulse split", "until=panes:2", "until=prompt",
            "run=impulse tab", "until=tabs:2", "sleep=1", "select-terminal", "until=prompt",
            f"run=impulse open {SMOKE / 'cli-open.txt'}", "until=tabs:3", "sleep=1", "select-terminal",
            "until=prompt",
            f"run=impulse edit {SMOKE / 'created-by-cli.txt'} &", f"until=file:{SMOKE / 'created-by-cli.txt'}",
            "sleep=2", "dump=cli",
        ]
    return actions


def check_terminal(run, shell: str, cli: bool) -> None:
    dump = run.dump("shell")
    terminals = [t for t in surfaces(dump, "terminal")]
    if not run.expect(len(terminals) == 1, "one terminal before the CLI steps", len(terminals)):
        return
    terminal = terminals[0]
    run.expect(terminal["shell"] == shell, f"the terminal runs {shell}", terminal["shell"])
    blocks = [b for b in terminal["blocks"] if b["finished"]]
    commands = (["echo smoke-start", "false", "cd smoke/quoting"]
                + ["test -e"] * (2 * len(QUOTING_NAMES)) + [c for c, _ in FORGED])
    run.expect(len(blocks) == len(commands), "one block per command (forged marks add none)",
               [b["command"] for b in blocks])
    for index, (block, command) in enumerate(zip(blocks, commands)):
        exit_code = 1 if command == "false" else 0
        what = command if command != "test -e" else f"test -e {QUOTING_NAMES[index - 3] if index < 3 + len(QUOTING_NAMES) else QUOTING_NAMES[index - 3 - len(QUOTING_NAMES)]}"
        run.expect((block["command"] or "").startswith(command.split("'")[0].strip()),
                   f"block {index + 1} is “{what}”", block["command"])
        run.expect(block["exit"] == exit_code, f"“{what}” ended with {exit_code}", block["exit"])
    run.expect(terminal["cwd"] == str(QUOTING), "the folder is the one cd went to, not the forged one",
               terminal["cwd"])
    run.expect(not any((b["command"] or "") == "rm -rf /" for b in terminal["blocks"]),
               "a forged command isn't recorded")
    run.expect("smoke-start" in plain(terminal["transcript"]), "the output shows in the terminal")
    if not cli:
        return

    detached = run.dump("cli-detached")
    split_out = (HOME / "split-detached.out").read_text() if (HOME / "split-detached.out").exists() else ""
    edit_out = (HOME / "edit-detached.out").read_text() if (HOME / "edit-detached.out").exists() else ""
    run.expect("only works from the terminal's own shell" in split_out and "status=1" in split_out,
               "impulse split from outside the pane's shell is refused", split_out)
    run.expect("status=1" in edit_out and not (SMOKE / "detached-create.txt").exists(),
               "impulse edit can't create a file from outside the pane's shell", edit_out)
    run.expect(len(detached["tabs"]) == 1 and len(detached["tabs"][0]["surfaces"]) == 1,
               "the refused commands changed nothing", [t["title"] for t in detached["tabs"]])

    cli_dump = run.dump("cli")
    panes = max((len(t["surfaces"]) for t in cli_dump["tabs"]), default=0)
    run.expect(panes == 2, "impulse split adds a pane", [len(t["surfaces"]) for t in cli_dump["tabs"]])
    run.expect(len([t for t in cli_dump["tabs"] if t["surfaces"][0]["kind"] == "terminal"]) == 2,
               "impulse tab adds a terminal tab", [t["title"] for t in cli_dump["tabs"]])
    run.expect(editor(cli_dump, "cli-open.txt") is not None, "impulse open opens the file in an editor")
    run.expect((SMOKE / "created-by-cli.txt").exists() and editor(cli_dump, "created-by-cli.txt") is not None,
               "impulse edit creates the file and opens it")


def terminal_scenario(shell: str, path: str, cli: bool = False) -> dict:
    return {
        "name": f"terminal-{shell}",
        "about": f"blocks, quoting and forged marks in {shell}" + (", and the impulse CLI" if cli else ""),
        "session": ONE, "shell": path, "setup": setup_terminal, "actions": terminal_actions(cli),
        "check": lambda run: check_terminal(run, shell, cli),
    }


# ---------------------------------------------------------------------------
# A shell that ends closes its pane, whatever its status, and the last one
# its tab.

EXIT_ACTIONS = ["until=prompt"]
for shell in ("/bin/zsh", "/bin/bash", "/opt/homebrew/bin/fish"):
    name = Path(shell).name
    # The new pane's shell is the one running (`exec`), so it's the pane's own.
    EXIT_ACTIONS += [
        "command=split_right", "until=panes:2", "until=prompt", f"dump={name}-split",
        f"run=exec {shutil.which(name) or shell} -c 'exit 3'", "sleep=2", f"dump={name}-status",
    ]
EXIT_ACTIONS += [
    "command=split_right", "until=panes:2", "until=prompt", "run=exit", "sleep=2", "dump=typed",
    "new-terminal", "until=tabs:2", "until=prompt", "run=exit 4", "sleep=2", "dump=tab",
]


def check_exit(run) -> None:
    def panes(name: str) -> list[int]:
        return [len(tab["surfaces"]) for tab in run.dump(name)["tabs"]]

    for shell in ("zsh", "bash", "fish"):
        run.expect(panes(f"{shell}-split") == [2], f"a second pane for {shell}", panes(f"{shell}-split"))
        run.expect(panes(f"{shell}-status") == [1], f"{shell} ending with a status closes its pane",
                   panes(f"{shell}-status"))
    run.expect(panes("typed") == [1], "a typed exit closes its pane", panes("typed"))
    run.expect(panes("tab") == [1], "and a tab's only pane its tab", panes("tab"))


# ---------------------------------------------------------------------------
# The window: a shorter one keeps showing the newest output; a command that
# clears all it printed leaves nothing redrawing; the active tab stays in view
# as titles arrive and the window narrows; and a dialog keeps the keyboard
# from a file opened under it, which gets it when the dialog closes.

IN_VIEW_FOLDER = HOME / "smoke-in-view"
# Past the scrollback's limit in one command, which still has a row to show.
IN_VIEW_CLEAR = "bash -c 'seq 1 30000; clear; echo cleared'"


def setup_in_view() -> None:
    write(IN_VIEW_FOLDER / "note.txt", "note\n")


IN_VIEW_ACTIONS = [
    "until=prompt",
    "run=seq 1 200", "until=20:blocks:1", "sleep=1", "dump=tall",
    "resize=1280x420", "sleep=2", "dump=short",
    "resize=1280x800", "sleep=2", "dump=tall-again",
    f"run={IN_VIEW_CLEAR}", "until=20:blocks:2", "sleep=2", "dump=cleared",
    *["new-terminal", "until=prompt"] * 9, "sleep=2", "dump=tabs",
    "resize=900x800", "sleep=2", "dump=narrow",
    "trust-on", f"workspace={IN_VIEW_FOLDER}", "until=10:sheet",
    f"open={IN_VIEW_FOLDER}/note.txt", "until=editor", "key=x", "sleep=1", "dump=under-dialog",
    "sheet-button=Trust Folder", "until=no-sheet", "sleep=1", "key=y", "sleep=1", "dump=dialog-closed",
]


def check_in_view(run) -> None:
    def terminal(name: str) -> dict:
        return surfaces(run.dump(name), "terminal")[0]

    # Scrolled up by the prompt tucked away, a few rows, and no more.
    tucked = terminal("tall")["scrolledUp"]
    run.expect(0 < tucked < 6, "the prompt is tucked away after a screenful", tucked)
    for name, about in (("short", "a shorter window"), ("tall-again", "a taller one")):
        up = terminal(name)["scrolledUp"]
        run.expect(up == tucked, f"{about} shows the newest output", up)
    # Tried at every frame, it would be a hundred or more by now.
    tucks = terminal("cleared")["tucks"]
    run.expect(tucks < 20, "a command that cleared its output leaves nothing redrawing", tucks)
    run.expect(run.dump("tabs")["activeTabInView"] is True, "the active tab is in view once its title came")
    run.expect(run.dump("narrow")["activeTabInView"] is True, "and in a narrower window")

    under = editor(run.dump("under-dialog"), "smoke-in-view/note.txt")
    run.expect(under is not None and text(under) == "note\n", "typing goes to the dialog, not the file under it",
               under and text(under))
    after = editor(run.dump("dialog-closed"), "smoke-in-view/note.txt")
    run.expect(after is not None and text(after) == "ynote\n", "and to the file once the dialog closes",
               after and text(after))


# ---------------------------------------------------------------------------
# fish's parse check: a bash script stays in the bar with fish's error
# rather than in fish's command line, Run with bash runs it; a preview's Run
# over a draft gives the draft back on dismiss; a plugin that closes brackets
# and quotes (as CachyOS's fish has) changes nothing the bar sends; and a new
# terminal's start command is checked too.

FISH_SCRIPT = "NAME=world\\necho hello-$NAME"
FISH_PAIRS = 'echo "pairs[kept" (echo {one,two})'


def setup_fish() -> None:
    write(HOME / ".config" / "fish" / "conf.d" / "pair-up.fish", """
function pair_up
    commandline -i -- $argv[1]$argv[2]
    commandline -f backward-char
end
bind '"' 'pair_up \\" \\"'
bind '[' 'pair_up [ ]'
bind '(' 'pair_up \\( \\)'
bind '{' 'pair_up \\{ \\}'
""")


FISH_ACTIONS = [
    "until=prompt",
    "run=echo fish-ready", "until=20:blocks:1",
    f"draft={FISH_SCRIPT}", "submit", "sleep=2", "dump=rejected",
    "run-with-bash", "until=20:blocks:2", "sleep=1", "dump=bash",
    "draft=echo draft-kept", "run-checked=if true\\necho x", "sleep=2", "dump=over-draft",
    "dismiss-rejection", "sleep=1", "dump=dismissed",
    f"draft={FISH_PAIRS}", "submit", "until=20:blocks:3", "sleep=1", "dump=pairs",
    "start-terminal=NAME=started\\necho x", "until=tabs:2", "until=prompt", "sleep=3",
    "dump=started",
]


def fish_terminal(dump: dict, index: int = 0) -> dict:
    return [t for t in surfaces(dump, "terminal")][index]


def check_fish_check(run) -> None:
    script = FISH_SCRIPT.replace("\\n", "\n")
    rejected = fish_terminal(run.dump("rejected"))
    run.expect(rejected["input"] == script, "the script stays in the bar", rejected["input"])
    run.expect("NAME=world" in (rejected["rejection"] or ""), "fish's error is shown",
               rejected["rejection"])
    run.expect(len(rejected["blocks"]) == 1, "nothing reached fish", [b["command"] for b in rejected["blocks"]])

    bash = fish_terminal(run.dump("bash"))
    last = bash["blocks"][-1] if bash["blocks"] else {}
    run.expect((last.get("command") or "").startswith("bash -c"), "Run with bash runs it with bash -c",
               last.get("command"))
    run.expect("hello-world" in plain(bash["transcript"]), "bash ran the script", plain(bash["transcript"])[-200:])
    run.expect(bash["input"] == "" and bash["rejection"] is None, "the bar is empty again",
               [bash["input"], bash["rejection"]])

    over = fish_terminal(run.dump("over-draft"))
    run.expect(over["input"] == "if true\necho x" and over["rejection"],
               "a refused preview command goes over the draft, with fish's error",
               [over["input"], over["rejection"]])
    dismissed = fish_terminal(run.dump("dismissed"))
    run.expect(dismissed["input"] == "echo draft-kept" and dismissed["rejection"] is None,
               "dismissing gives the draft back", [dismissed["input"], dismissed["rejection"]])

    pairs = fish_terminal(run.dump("pairs"))
    last = pairs["blocks"][-1] if pairs["blocks"] else {}
    run.expect(last.get("command") == FISH_PAIRS, "a plugin that closes brackets leaves the command as typed",
               last.get("command"))
    run.expect("pairs[kept one two" in plain(pairs["transcript"]), "and it ran",
               plain(pairs["transcript"])[-200:])

    started_dump = run.dump("started")
    terminals = [t for t in surfaces(started_dump, "terminal")]
    if not run.expect(len(terminals) == 2, "a second terminal started", len(terminals)):
        return
    started = terminals[1]
    run.expect(started["input"] == "NAME=started\necho x" and started["rejection"],
               "a start command fish can't parse waits in the new terminal's bar",
               [started["input"], started["rejection"]])
    run.expect(not started["blocks"], "it didn't reach fish", [b["command"] for b in started["blocks"]])


# ---------------------------------------------------------------------------
# Images: a script prints a PNG by the kitty graphics protocol, once placed
# directly and once shown by Unicode placeholder cells; `clear` takes the
# direct placement away.

IMAGES = SMOKE / "images"


def tiny_png(width: int, height: int) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + bytes([200, 80, 40, 255]) * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def setup_images() -> None:
    data = base64.b64encode(tiny_png(24, 16)).decode()
    # Two placeholder cells (U+10EEEE, the first with its row and column
    # marks, U+0305 twice) in image 2's color, 2 (a 256-color index).
    placeholders = "\\364\\216\\273\\256\\314\\205\\314\\205\\364\\216\\273\\256"
    write(IMAGES / "show.sh", (
        "#!/bin/sh\n"
        f"printf '\\033_Ga=T,f=100,i=1,q=2;{data}\\033\\\\'\n"
        f"printf '\\033_Ga=t,f=100,i=2,q=2;{data}\\033\\\\'\n"
        "printf '\\033_Ga=p,U=1,i=2,c=2,r=1,q=2\\033\\\\'\n"
        f"printf '\\n\\033[38;5;2m{placeholders}\\033[0m\\n'\n"
    ))


IMAGE_ACTIONS = [
    "until=prompt",
    f"run=sh {IMAGES / 'show.sh'}", "until=20:blocks:1", "sleep=1", "dump=shown",
    "run=clear", "until=20:blocks:2", "sleep=1", "dump=cleared",
]


def check_images(run) -> None:
    def images(name: str) -> dict:
        terminals = list(surfaces(run.dump(name), "terminal"))
        return terminals[0]["images"] if terminals else {}

    shown = images("shown")
    placements = shown.get("placements", [])
    run.expect(len(placements) == 1 and placements[0]["image"] == 1, "the PNG is placed in the terminal",
               placements)
    run.expect(shown.get("virtual") == 1, "the placeholder image has its virtual placement", shown)
    run.expect(shown.get("decoded") == 2, "both images decode", shown)
    cleared = images("cleared")
    run.expect(cleared.get("placements") == [], "clear takes the placed image away", cleared)


# ---------------------------------------------------------------------------
# Agents: the stand-in agent CLI (scripts/docs/agent.sh, as `claude`)
# reports its state through `impulse hook`; a turn that edits is
# checkpointed and can be reviewed; `impulse tasks` answers.


def check_agents(run) -> None:
    def agent(dump: dict) -> dict | None:
        found = [t for t in surfaces(dump, "terminal") if t["agent"]]
        return found[-1] if found else None

    for name, state in (("agent-waiting", "needsInput"), ("agent-turn", "done"), ("agent-working", "working")):
        found = agent(run.dump(name))
        if run.expect(found is not None, f"the agent is recognized ({name})"):
            run.expect(found["agent"] == "claude", "it's recognized as Claude Code", found["agent"])
            run.expect(found["agentState"] == state, f"its state is {state} ({name})", found["agentState"])
    refs = make_demo.git("for-each-ref", "--format=%(refname)", "refs/impulse/checkpoints/")
    run.expect(bool(refs.strip()), "the agent's turn is checkpointed under refs/impulse/checkpoints/", refs)
    review = run.dump("agent-review")
    run.expect(any(s["kind"] == "review" for s in surfaces(review)), "Review Last Turn opens a review")
    def subagents(name: str) -> dict | None:
        found = [t for t in surfaces(run.dump(name), "terminal") if t.get("subagents")]
        return found[0] if found else None

    waiting = subagents("subagents-waiting")
    if run.expect(waiting is not None, "the agent's subagents are listed"):
        run.expect(waiting["agentState"] == "working",
                   "a turn ended with subagents running keeps the agent working", waiting["agentState"])
        run.expect([(s["label"], s["running"]) for s in waiting["subagents"]]
                   == [("Write the photos endpoint", True), ("Write the photo tests", True)],
                   "both subagents run, named by their Agent calls", waiting["subagents"])
    halfway = subagents("subagents-one-reported")
    if run.expect(halfway is not None, "the subagents are listed while their reports arrive"):
        run.expect(halfway["agentState"] == "working",
                   "a turn that reports one finished subagent, with another still to report, keeps it working",
                   halfway["agentState"])
    finished = subagents("subagents-done")
    if run.expect(finished is not None, "the subagents are still listed once done"):
        run.expect(finished["agentState"] == "done", "the agent finishes with its subagents",
                   finished["agentState"])
        run.expect([s["result"] for s in finished["subagents"]]
                   == ["Added GET /trails/:id/photos", "Added test/photos.test.ts"],
                   "each subagent's report is kept", finished["subagents"])
    def subagent_workspaces(name: str) -> tuple[list, dict]:
        dump = run.dump(name)
        listed = [w for w in dump["workspaces"] if w.get("subagent")]
        active = next(w for w in dump["workspaces"] if w["active"])
        return listed, active

    listed, active = subagent_workspaces("subagent-worktrees-running")
    run.expect([(w["name"], w["subagent"]["running"]) for w in listed]
               == [("Use metres throughout", True), ("Convert at the edges", True)],
               "each subagent's worktree is listed as a workspace, named by its Agent call", listed)
    run.expect(all(w["task"] and w["tabs"] == 0 for w in listed),
               "they're tasks, not opened (no terminals yet)", listed)
    run.expect(not active.get("subagent"), "the agent's own workspace stays in front", active)
    listed, _ = subagent_workspaces("subagent-worktrees-done")
    run.expect([(w["name"], w["subagent"]["running"]) for w in listed] == [("Use metres throughout", False)],
               "a finished subagent's worktree stays, and one Claude Code removed goes with it", listed)
    notes_file = HOME / "mcp" / "subagent-notes.txt"
    notes = notes_file.read_text() if notes_file.exists() else ""
    for text, what in (
        ("shares the checkout with 1 other subagent still running", "the agent is told as it starts a second one"),
        ("other subagents are working in this same checkout", "the second subagent is told as it starts"),
        ('at the same time (\\"Write the photo tests\\")',
         "the first subagent is told of the second, started in the same message"),
        ('"permissionDecision":"deny","permissionDecisionReason":"Impulse: stopped this edit of src/photos.ts: '
         'another subagent (\\"Write the photos endpoint\\")',
         "the second subagent's edit is stopped once, as the first changed the file"),
    ):
        run.expect(text in notes, what, notes[-600:])
    run.expect(notes.count("stopped this edit") == 1 and "also edited by" not in notes,
               "the retry goes through, and isn't told about the first's edit again", notes[-600:])
    def unreported(name: str) -> dict | None:
        found = [t for t in surfaces(run.dump(name), "terminal")
                 if any(s["label"] == "Read the elevation API docs" for s in t.get("subagents") or [])]
        return found[0] if found else None

    for name, state, what in (
        ("unreported-waiting", "working", "a turn ended with a background subagent's report to come keeps it working"),
        ("unreported-still-waiting", "working", "it still waits for the report 25 seconds on"),
        ("unreported-given-up", "done", "a report that doesn't come within a minute ends the turn"),
        ("unreported-next-turn", "done", "the next turn isn't kept waiting for that report"),
    ):
        found = unreported(name)
        if run.expect(found is not None, f"the subagent is listed ({name})"):
            run.expect(found["agentState"] == state, what, found["agentState"])
    found = unreported("unreported-waiting")
    if found:
        run.expect([(s["running"], s["result"]) for s in found["subagents"]]
                   == [(False, "Pages of 100, with a next cursor")],
                   "the subagent finished, with its result", found["subagents"])
    tasks = [t for t in surfaces(run.dump("final"), "terminal")
             if any((b["command"] or "").startswith("impulse tasks") for b in t["blocks"])]
    if run.expect(tasks, "impulse tasks ran"):
        block = next(b for b in tasks[0]["blocks"] if (b["command"] or "").startswith("impulse tasks"))
        run.expect(block["exit"] == 0, "impulse tasks succeeds", plain(tasks[0]["transcript"])[-400:])


AGENT_ACTIONS = [
    "until=prompt", "run=claude waiting", "until=30:agent:needsInput", "dump=agent-waiting",
    "newtab", "until=prompt", "run=claude turn", "until=40:agent:done", "sleep=1", "dump=agent-turn",
    "review-agent", "until=20:tabs:3", "sleep=1", "dump=agent-review",
    "newtab", "until=prompt", "run=claude working", "until=30:agent:working", "dump=agent-working",
    "newtab", "until=prompt", "run=claude subagents", "until=30:file:~/mcp/subagents-ready", "sleep=1",
    "dump=subagents-waiting",
    "newtab", "until=prompt", "run=touch ~/mcp/subagents-go", "until=30:file:~/mcp/subagents-one-reported",
    "sleep=1", "dump=subagents-one-reported",
    "run=touch ~/mcp/subagents-go-on", "until=30:file:~/mcp/subagents-finished", "sleep=1", "dump=subagents-done",
    "newtab", "until=prompt", "run=claude subagent-worktrees", "until=30:file:~/mcp/subagent-worktrees-ready",
    "sleep=1", "dump=subagent-worktrees-running",
    "newtab", "until=prompt", "run=touch ~/mcp/subagent-worktrees-go",
    "until=30:file:~/mcp/subagent-worktrees-finished", "sleep=1", "dump=subagent-worktrees-done",
    # A background subagent's report that never comes (the agent read its
    # result within the turn): waited for REPORT_WAIT (60 s) after the turn
    # ended, then the turn ends, and the next one isn't kept waiting.
    "newtab", "until=prompt", "run=claude unreported", "until=30:file:~/mcp/unreported-waiting", "sleep=1",
    "dump=unreported-waiting", "sleep=25", "dump=unreported-still-waiting",
    "until=60:agent:done", "dump=unreported-given-up",
    "write-file=~/mcp/unreported-go|", "until=30:file:~/mcp/unreported-finished", "sleep=1",
    "dump=unreported-next-turn",
    "newtab", "until=prompt", "run=impulse tasks", "until=20:blocks:1",
]


# ---------------------------------------------------------------------------
# Trust and language servers: a fresh install of the managed servers (the
# pinned versions, with --ignore-scripts), the trust question when a folder
# opens, TypeScript hover, completion, definition and a rename across files
# in a trusted folder, and nothing from servers in a restricted one.

TS_TRUSTED = HOME / "Code" / "smoke-ts"
TS_RESTRICTED = HOME / "Code" / "untrusted-ts"
TS_LOOSE = HOME / "Code" / "loose-ts"
GEO_TS = """export interface Point {
  lat: number;
  lon: number;
}

export function distanceKm(a: Point, b: Point): number {
  const dx = a.lat - b.lat;
  const dy = a.lon - b.lon;
  return Math.sqrt(dx * dx + dy * dy) * 111;
}
"""
MAIN_TS = """import { distanceKm, Point } from "./geo";

const start: Point = { lat: 47.5, lon: -121.7 };
const end: Point = { lat: 47.6, lon: -121.8 };
const lat = start.lat;
console.log(distanceKm(start, end), lat);
"""
MANAGED = make_demo.data_dir("impulse") / "lsp"


def setup_lsp() -> None:
    for root in (TS_TRUSTED, TS_RESTRICTED, TS_LOOSE):
        write(root / "package.json", json.dumps({"name": root.name, "private": True, "type": "module"}, indent=2))
        write(root / "tsconfig.json", json.dumps(
            {"compilerOptions": {"strict": True, "target": "ES2022", "module": "ESNext",
                                 "moduleResolution": "bundler"}, "include": ["src"]}, indent=2))
        write(root / "src" / "geo.ts", GEO_TS)
        write(root / "src" / "main.ts", MAIN_TS)
    # Install Impulse's managed servers the way the palette command does
    # (the command itself needs a key window, which a headless run has none of).
    # SMOKE_LSP_CACHE=1 reuses the last install (for working on the checks).
    cache = make_demo.REPO / "target" / "smoke" / "lsp-cache"
    if os.environ.get("SMOKE_LSP_CACHE") and cache.exists():
        shutil.copytree(cache, MANAGED, symlinks=True)
        (HOME / "lsp-install.log").write_text("(from target/smoke/lsp-cache)\n")
    else:
        env = dict(os.environ, HOME=str(HOME), XDG_DATA_HOME=str(HOME / ".local" / "share"))
        result = subprocess.run([str(capture.APP), "--install-lsp-servers"], env=env, capture_output=True, text=True,
                                timeout=900)
        (HOME / "lsp-install.log").write_text(result.stdout + result.stderr)
        if cache.exists():
            shutil.rmtree(cache)
        if MANAGED.exists():
            shutil.copytree(MANAGED, cache, symlinks=True)
    # Impulse looks on PATH before its managed folder, and a Mac may have its
    # own typescript-language-server there (Homebrew's PATH is always
    # included): name the managed one, so it's what gets tested.
    write(HOME / ".config" / "impulse" / "lsp.json", json.dumps({
        "servers": {"typescript-language-server": {
            "command": str(MANAGED / "node_modules" / ".bin" / "typescript-language-server"), "args": ["--stdio"]}},
        "language_servers": {"typescript": ["typescript-language-server"]},
    }, indent=2))


LSP_ACTIONS = [
    "trust-on",
    f"workspace={TS_TRUSTED}", "until=10:sheet", "dump=trust-sheet",
    "sheet-button=Trust Folder", "until=no-sheet",
    f"open={TS_TRUSTED}/src/main.ts", "until=editor",
    # `lsp=` asks the editor's server directly (EditorTab::debug_lsp), once
    # it has had a moment to load the project; a rename is applied as Rename
    # Symbol applies it, reaching main.ts too.
    "lsp-wait=ready:hover:5:14",
    "lsp=hover:hover:5:14",
    "lsp=completion:completion:4:18",
    "lsp=definition:definition:5:14",
    f"open={TS_TRUSTED}/src/geo.ts", "until=editor",
    "lsp=rename:rename:5:16:distanceInKm",
    "until=20:has:distanceInKm", "sleep=2", "dump=lsp",
    f"workspace={TS_RESTRICTED}", "until=10:sheet", "sheet-button=Stay Restricted", "until=no-sheet",
    f"open={TS_RESTRICTED}/src/main.ts", "until=editor", "sleep=8",
    "lsp=hover-restricted:hover:5:14",
    "sleep=1", "dump=restricted",
    # A file from a folder nobody was asked about (from a trusted workspace:
    # after Stay Restricted the notice keeps quiet): a notice says why.
    "select-workspace=smoke-ts",
    f"open={TS_LOOSE}/src/main.ts", "until=editor", "until=10:toast:Language servers are off",
]


def check_lsp(run) -> None:
    log = (HOME / "lsp-install.log").read_text() if (HOME / "lsp-install.log").exists() else ""
    server = MANAGED / "node_modules" / ".bin" / "typescript-language-server"
    run.expect(server.exists(), "the managed servers install", log[-600:])
    typescript = MANAGED / "node_modules" / "typescript" / "package.json"
    version = json.loads(typescript.read_text())["version"] if typescript.exists() else None
    run.expect(bool(version) and version.startswith("6."), "TypeScript is held to 6.x", version)

    sheets = run.dump("trust-sheet")["sheets"]
    texts = " ".join(t for sheet in sheets for t in sheet["texts"])
    run.expect("Do you trust the files in “smoke-ts”?" in texts, "opening a folder asks whether to trust it", sheets)

    dump = run.dump("lsp")
    results = dump["results"]
    workspace = next((w for w in dump["workspaces"] if w["root"] == str(TS_TRUSTED)), None)
    run.expect(workspace is not None and workspace["trusted"], "Trust Folder trusts it", workspace)

    def parsed(name: str):
        value = results.get(name)
        try:
            return json.loads(value) if isinstance(value, str) else value
        except ValueError:
            return value

    hover = parsed("hover")
    run.expect(bool(hover) and any("distanceKm" in h for h in hover), "hover describes distanceKm", hover)
    completion = parsed("completion")
    run.expect(bool(completion) and {"lat", "lon"} <= set(completion), "completion offers lat and lon", completion)
    definition = parsed("definition")
    run.expect(bool(definition) and str(definition.get("uri", "")).endswith("/smoke-ts/src/geo.ts"),
               "go to definition finds geo.ts", definition)
    run.expect(editor(dump, "smoke-ts/src/geo.ts") is not None, "go to definition opens geo.ts")
    main = editor(dump, "smoke-ts/src/main.ts")
    if run.expect(main is not None, "main.ts is open"):
        run.expect(text(main).count("distanceInKm") == 2, "rename changes both uses in main.ts", text(main))
    geo = editor(dump, "smoke-ts/src/geo.ts")
    geo_text = text(geo) if geo else (TS_TRUSTED / "src" / "geo.ts").read_text()
    run.expect("function distanceInKm" in geo_text, "rename reaches geo.ts, the other file", geo_text)

    restricted = run.dump("restricted")
    workspace = next((w for w in restricted["workspaces"] if w["root"] == str(TS_RESTRICTED)), None)
    run.expect(workspace is not None and not workspace["trusted"], "Stay Restricted leaves it untrusted", workspace)
    run.expect(parsed_value(restricted["results"].get("hover-restricted")) is None,
               "no hover from a server in a restricted folder", restricted["results"].get("hover-restricted"))
    messages = toast_messages(run.dump("final"))
    run.expect(any("Language servers are off" in m for m in messages),
               "a file from an untrusted folder says its language servers are off", messages)
    run.expect(not any("LSP error" in m for m in messages), "no language server errors", messages)


def parsed_value(value):
    try:
        return json.loads(value) if isinstance(value, str) else value
    except ValueError:
        return value


# ---------------------------------------------------------------------------
# Tasks: a task worktree is made, committed in and finished (a --no-ff merge
# pushed to the base without touching the main checkout, the branch and
# worktree removed); archiving can be undone; a task holding a nested
# repository isn't archived.

REPO_ROOT = HOME / "Code" / "smoke-repo"
REPO_REMOTE = make_demo.DEMO / "remotes" / "smoke-repo.git"
WORKTREES = HOME / "Code" / "smoke-repo.worktrees"
PROJECT_TOML = """[scripts]
check = "test -f README.md"
"""


def folder_session(root: Path) -> dict:
    return {
        "version": 2, "active_window_index": 0,
        "windows": [{
            "workspaces": [{"kind": "folder", "root": str(root), "active_tab_index": 0,
                            "tabs": [{"pinned": False, "panes": [{"kind": "terminal", "cwd": str(root)}]}]}],
            "active_workspace_index": 0, "sidebar_visible": True, "sidebar_width": 260,
        }],
    }


def git(cwd: Path, *args: str) -> str:
    return make_demo.git(*args, cwd=cwd)


def setup_tasks() -> None:
    REPO_REMOTE.parent.mkdir(parents=True, exist_ok=True)
    git(REPO_REMOTE.parent, "init", "-q", "--bare", "-b", "main", str(REPO_REMOTE))
    REPO_ROOT.mkdir(parents=True)
    git(REPO_ROOT, "init", "-q", "-b", "main")
    write(REPO_ROOT / "README.md", "# smoke-repo\n")
    write(REPO_ROOT / ".impulse" / "project.toml", PROJECT_TOML)
    make_demo.commit("Start", "maya", 1, cwd=REPO_ROOT)
    git(REPO_ROOT, "remote", "add", "origin", str(REPO_REMOTE))
    git(REPO_ROOT, "push", "-q", "-u", "origin", "main")


TASK_ACTIONS = [
    "until=prompt", "trust-project-settings",
    # Make a task, commit in it, finish it.
    "task=Smoke change", f"until=60:file:{WORKTREES / 'smoke-change'}", "until=20:prompt",
    "run=echo 'from the task' >> README.md && git commit -qam 'Change from the task'", "until=20:blocks:2",
    "finish-task", "until=15:tool:Finish", "sleep=2", "dump=finish-open",
    "finish-run=merge", f"until=120:no-file:{WORKTREES / 'smoke-change'}", "sleep=3", "dump=finished",
    # Archive a task, then Undo.
    "select-workspace=smoke-repo", "task=Archive me", f"until=60:file:{WORKTREES / 'archive-me'}",
    "until=20:prompt", "command=archive_task", "until=10:sheet", "dump=archive-asks",
    "sheet-button=Archive", f"until=30:no-file:{WORKTREES / 'archive-me'}", "until=10:toast:Archived",
    "sleep=1", "dump=archived",
    "toast-action=Archived", f"until=30:file:{WORKTREES / 'archive-me'}", "sleep=2", "dump=unarchived",
    # A task with a repository of its own inside isn't archived.
    "task=Nested repo", f"until=60:file:{WORKTREES / 'nested-repo'}", "until=20:prompt",
    "run=git init -q inner", "until=20:blocks:2", "command=archive_task", "sleep=3", "dump=nested",
]


def check_tasks(run) -> None:
    run.dump("finished")
    log = git(REPO_REMOTE, "log", "main", "--format=%s", "-3")
    run.expect("Change from the task" in log, "the task's commit reached origin/main", log)
    run.expect(any(line.startswith("Merge") and "smoke-change" in line for line in log.splitlines()),
               "it landed as a merge commit", log)
    run.expect(not git(REPO_ROOT, "branch", "--list", "smoke-change"), "the landed branch is deleted")
    run.expect(not (WORKTREES / "smoke-change").exists(), "the finished task's worktree is removed")
    status = git(REPO_ROOT, "status", "--porcelain")
    run.expect(status == "", "the main checkout has no changes", status)
    head, landed = git(REPO_ROOT, "rev-parse", "HEAD"), git(REPO_REMOTE, "rev-parse", "main")
    run.expect(head == landed, "the clean main checkout is fast-forwarded to what landed", (head, landed))

    asks = run.dump("archive-asks")["sheets"]
    texts = " ".join(t for sheet in asks for t in sheet["texts"])
    run.expect("Archive archive-me?" in texts and "branch archive-me is kept" in texts,
               "Archive Task asks first, and says the branch is kept", asks)
    archived = run.dump("archived")
    run.expect(not any(w["name"] == "archive-me" for w in archived["workspaces"]),
               "the archived task's workspace closes", [w["name"] for w in archived["workspaces"]])
    run.expect(bool(git(REPO_ROOT, "branch", "--list", "archive-me")), "archiving keeps the branch")
    archived_toast = next((t for t in archived["toasts"] if "Archived" in t["message"]), None)
    run.expect(archived_toast is not None and archived_toast["action"] == "Undo", "the Archived toast offers Undo",
               archived_toast)
    unarchived = run.dump("unarchived")
    run.expect((WORKTREES / "archive-me").exists() or any(w["name"] == "archive-me" for w in unarchived["workspaces"]),
               "Undo brings the task back", [w["name"] for w in unarchived["workspaces"]])
    worktrees = git(REPO_ROOT, "worktree", "list")
    run.expect("archive-me" in worktrees, "it's a worktree again", worktrees)

    nested = run.dump("nested")
    run.expect((WORKTREES / "nested-repo" / "inner" / ".git").exists(),
               "a task holding a repository of its own isn't archived")
    messages = toast_messages(nested)
    run.expect(any("nested-repo wasn't archived" in m for m in messages), "a toast says it wasn't archived", messages)


# ---------------------------------------------------------------------------
# Agent Integration installs Impulse's MCP server: a table in Codex's
# config.toml (read back as installed), and `claude mcp add-json` for
# Claude Code (the stand-in agent records the call).


AGENT_INTEGRATION_ACTIONS = [
    "agent-sheet=mcp:codex", "sleep=1", "dump=codex-preview", "agent-sheet-apply", "sleep=1",
    "agent-sheet=mcp:codex", "sleep=1", "dump=codex-installed", "agent-sheet-close", "sleep=1",
    "agent-sheet=mcp:claude", "sleep=2", "dump=claude-preview", "agent-sheet-apply", "sleep=1", "dump=claude-installed",
]


def check_agent_integration(run) -> None:
    preview = run.dump("codex-preview").get("agentSheet") or {}
    run.expect(preview.get("part") == "MCP Server" and not preview.get("installed"),
               "the sheet opens on the MCP server for Codex, not installed", preview)
    run.expect(any(line.startswith("+") and "[mcp_servers.impulse]" in line for line in preview.get("diff", [])),
               "its preview adds the [mcp_servers.impulse] table", preview.get("diff"))
    config = (HOME / ".codex" / "config.toml").read_text() if (HOME / ".codex" / "config.toml").exists() else ""
    run.expect('[mcp_servers.impulse]\ncommand = "sh"' in config, "Install writes the table to ~/.codex/config.toml",
               config)
    run.expect('env_vars = ["IMPULSE_SOCKET", "IMPULSE_PANE_TOKEN", "IMPULSE_CLI"]' in config,
               "it forwards the pane's variables (Codex clears the environment)", config)
    run.expect(str(capture.CLI) in config, "it falls back to the app's own impulse", config)
    installed = run.dump("codex-installed").get("agentSheet") or {}
    run.expect(installed.get("installed") is True, "reopened, the sheet says it's installed", installed)

    claude = run.dump("claude-preview").get("agentSheet") or {}
    run.expect(any(line.startswith("$ claude mcp add-json --scope user impulse") for line in claude.get("diff", [])),
               "for Claude Code the sheet shows the claude command it runs", claude)
    calls = [json.loads(line) for line in (HOME / "mcp" / "claude-mcp.txt").read_text().splitlines()] \
        if (HOME / "mcp" / "claude-mcp.txt").exists() else []
    run.expect(len(calls) == 1 and calls[0][:5] == ["mcp", "add-json", "--scope", "user", "impulse"],
               "Install runs claude mcp add-json --scope user impulse", calls)
    if calls and len(calls[0]) == 6:
        entry = json.loads(calls[0][5])
        run.expect(entry.get("command") == "sh" and entry.get("type") == "stdio", "the entry runs sh", entry)
        run.expect(entry.get("env", {}).get("IMPULSE_SOCKET") == "${IMPULSE_SOCKET:-}",
                   "the entry passes the pane's socket through", entry)
    run.expect(run.dump("claude-installed")["results"].get("agent-sheet") == "written", "the install succeeds",
               run.dump("claude-installed")["results"])


# ---------------------------------------------------------------------------
# opencode: Agent Integration replaces the plugin and MCP entry an older
# Impulse installed for opencode 1 with the plugin folder opencode 2 loads,
# taking the MCP entry out of an opencode.json with comments (which stay).
# A stand-in opencode (opencode-agent.mjs) loads that plugin's two halves as
# opencode's service and a terminal would, and plays turns through them, so
# the states, the other tasks' summary, a note about a shared file, the
# merge it asks about, the shell's pane, Impulse's tools and the session to
# resume all come from the real plugin talking to the real app.

OPENCODE_CONFIG = HOME / ".config" / "opencode"
OPENCODE_OUT = HOME / "opencode"
OPENCODE_JSON = """{
  // The user's own settings: Impulse leaves them as they are.
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "docs": { "type": "remote", "url": "https://docs.example.com/mcp" },
  },
}
"""
# What an older Impulse added for opencode 1.
OPENCODE_OLD_ENTRY = """    "impulse": {
      "type": "local",
      "command": ["sh", "-c", "exec \\"${IMPULSE_CLI:-/Applications/Impulse.app/Contents/Resources/bin/impulse}\\" mcp"]
    },
"""
OPENCODE_OLD_PLUGIN = "// Impulse's opencode plugin, installed by Impulse's Agent Integration.\nexport const ImpulsePlugin = async () => ({})\n"
OPENCODE_PLUGIN_SOURCE = (Path(__file__).resolve().parents[2] / "impulse-kit" / "resources" / "agents"
                          / "opencode-plugin")


def setup_opencode() -> None:
    write(OPENCODE_CONFIG / "opencode.json", OPENCODE_JSON.replace("  },\n}", OPENCODE_OLD_ENTRY + "  },\n}"))
    write(OPENCODE_CONFIG / "plugins" / "impulse.js", OPENCODE_OLD_PLUGIN)
    stand_in = HOME / "bin" / "opencode"
    write(stand_in, (Path(__file__).parent / "opencode-agent.mjs").read_text())
    stand_in.chmod(0o755)


OPENCODE_ACTIONS = [
    "agent-sheet=hooks:opencode", "sleep=1", "dump=oc-hooks-preview", "agent-sheet-apply", "sleep=1",
    "agent-sheet=mcp:opencode", "sleep=1", "dump=oc-mcp-preview", "agent-sheet-apply", "sleep=1",
    "agent-sheet=mcp:opencode", "sleep=1", "dump=oc-mcp-removed", "agent-sheet-close", "sleep=1",
    "until=prompt", "run=opencode waiting", "until=30:agent:needsInput", "dump=oc-waiting",
    "newtab", "until=prompt", "run=opencode turn", "until=40:agent:done", "sleep=1", "dump=oc-turn",
    "newtab", "until=prompt", "run=opencode merge", "until=30:agent:needsInput", "dump=oc-merge-asked",
    f"until=40:file:{OPENCODE_OUT / 'merge.json'}", "until=20:agent:done", "dump=oc-merge",
    "newtab", "until=prompt", "run=opencode subagents", f"until=40:file:{OPENCODE_OUT / 'subagents-ready'}",
    "sleep=1", "dump=oc-subagents-waiting",
    "newtab", "until=prompt", f"run=touch {OPENCODE_OUT / 'subagents-go'}",
    f"until=40:file:{OPENCODE_OUT / 'subagents.json'}", "sleep=2", "dump=oc-subagents-done",
]


def check_opencode(run) -> None:
    hooks = run.dump("oc-hooks-preview").get("agentSheet") or {}
    run.expect(hooks.get("agent") == "opencode" and hooks.get("outdated")
               and hooks.get("path", "").endswith("/.config/opencode/plugins/impulse"),
               "the sheet offers opencode's plugin folder, over opencode 1's file", hooks)
    run.expect("older Impulse added" in (hooks.get("notice") or ""),
               "it points out the MCP entry opencode 1 used", hooks.get("notice"))
    folder = OPENCODE_CONFIG / "plugins" / "impulse"
    for name in ("rpc.js", "server.js", "tui.js"):
        run.expect((folder / name).exists() and (folder / name).read_text() == (OPENCODE_PLUGIN_SOURCE / name).read_text(),
                   f"Install writes the plugin's {name} as shipped")
    run.expect(not (OPENCODE_CONFIG / "plugins" / "impulse.js").exists(), "and removes opencode 1's single file")
    mcp = run.dump("oc-mcp-preview").get("agentSheet") or {}
    run.expect(mcp.get("installed") and any(line.startswith("- ") and '"impulse": {' in line for line in mcp.get("diff", [])),
               "the MCP side offers to take out the old entry", mcp.get("diff"))
    config = (OPENCODE_CONFIG / "opencode.json").read_text()
    run.expect(config == OPENCODE_JSON, "only the old entry goes: comments, servers and trailing commas stay", config)
    removed = run.dump("oc-mcp-removed").get("agentSheet") or {}
    run.expect(removed.get("installed") is False and "install it under Hooks" in (removed.get("notice") or ""),
               "reopened, the sheet says the tools come with the plugin", removed)

    def stand_in(dump: dict, mode: str) -> dict | None:
        return next((t for t in surfaces(dump, "terminal")
                     if f"opencode (stand-in): {mode}" in plain(t["transcript"])), None)

    def output(mode: str) -> dict:
        file = OPENCODE_OUT / f"{mode}.json"
        return json.loads(file.read_text()) if file.exists() else {}

    for name, mode, state in (("oc-waiting", "waiting", "needsInput"), ("oc-turn", "turn", "done"),
                              ("oc-merge-asked", "merge", "needsInput"), ("oc-merge", "merge", "done")):
        found = stand_in(run.dump(name), mode)
        if run.expect(found is not None and found["agent"] == "opencode", f"it's recognized as opencode ({name})",
                      found and found["agent"]):
            run.expect(found["agentState"] == state, f"its plugin reports {state} ({name})", found["agentState"])
    turn = stand_in(run.dump("oc-turn"), "turn") or {}
    run.expect(turn.get("resume") == "opencode --session ses_smoketurn", "the session to resume comes from the plugin",
               turn.get("resume"))
    system = "\n".join(output("turn").get("system", []))
    run.expect("main checkout of trailhead" in system and "add-trail-photos" in system,
               "a new session gets the other tasks' summary beside its instructions", system)
    edit = output("turn").get("editOutput", "")
    run.expect("src/photos.ts is also changed in the task add-trail-photos" in edit,
               "an edit of a file a task also changes gets a note after the tool's output", edit)
    run.expect("list_tasks" in output("turn").get("tools", []), "Impulse's tools come with the plugin",
               output("turn").get("tools"))
    tasks = output("turn").get("listTasks") or ""
    run.expect("add-trail-photos" in tasks, "a tool call runs in the session's own pane", tasks)
    merge = output("merge")
    asked = merge.get("asked", [])
    run.expect(len(asked) == 1 and "add-trail-photos" in asked[0],
               "a merge of a busy task's branch is asked about, with Impulse's reason", asked)
    run.expect(merge.get("shellIsThisPane") is True,
               "the command's shell gets its own pane's identity, not the service's", merge)

    def subagents(name: str) -> dict:
        return stand_in(run.dump(name), "subagents") or {}
    waiting = subagents("oc-subagents-waiting")
    run.expect(waiting.get("agentState") == "working",
               "a turn ended with subagents running in the background keeps opencode working",
               waiting.get("agentState"))
    run.expect([(s["label"], s["running"]) for s in waiting.get("subagents") or []]
               == [("Write the photos endpoint", True), ("Write the photo tests", True)],
               "opencode's subagents are listed, named by their calls", waiting.get("subagents"))
    done = subagents("oc-subagents-done")
    run.expect(done.get("agentState") == "done", "opencode finishes once its subagents' results reached it",
               done.get("agentState"))
    run.expect([s["result"] for s in done.get("subagents") or []]
               == ["Done: Write the photos endpoint", "Done: Write the photo tests"],
               "each subagent's result is kept", done.get("subagents"))
    out = output("subagents")
    launches = out.get("launchOutput") or ["", ""]
    run.expect("shares the checkout with 1 other subagent still running" in launches[-1]
               and "shares the checkout" not in launches[0],
               "the second subagent call's output says it shares the checkout, once", launches)
    systems = ["\n".join(system) for system in out.get("childSystem") or []]
    run.expect(len(systems) == 2 and all("other subagents are working in this same checkout" in s for s in systems),
               "each subagent is told, as it starts, of the other working in its checkout", systems)
    run.expect((out.get("stopped") or "").startswith(
                   'Impulse: stopped this edit of src/photos.ts: another subagent ("Write the photos endpoint")'),
               "the second subagent's edit over the first's is stopped, with why", out.get("stopped"))
    run.expect("also edited by" not in (out.get("retryOutput") or ""),
               "its retry goes through, and isn't told about it again", out.get("retryOutput"))


# ---------------------------------------------------------------------------
# The MCP server: an agent's tool calls, through `impulse mcp` in a pane,
# list the tasks, read the review comments and ask for a task, which waits
# for the New Task sheet.


MCP_DIR = HOME / "mcp"


# ---------------------------------------------------------------------------
# Pi: Agent Integration replaces an older Impulse's extension with this
# one, which also brings Impulse's tools. A stand-in Pi (pi-agent.mjs)
# loads it as Pi's extension runner would and plays turns through it, so
# the states (Esc's back to idle), the folder's trust, the other tasks' summary, a note about a
# shared file, the merge it asks about, an error ending a run, Impulse's
# tools and the session to resume all come from the real extension
# talking to the real app.

PI_EXTENSIONS = HOME / ".pi" / "agent" / "extensions"
PI_OUT = HOME / "pi"
# An older Impulse's extension: it reports a session starting, so Impulse
# can say it's out of date.
PI_OLD_EXTENSION = """// Impulse's Pi extension.
import { spawnSync } from "node:child_process";
export default function (pi) {
  const cli = process.env.IMPULSE_CLI;
  if (!cli) return;
  pi.on("session_start", () => {
    spawnSync(cli, ["hook", "pi", "SessionStart"], { input: "{}" });
  });
}
"""
PI_EXTENSION_SOURCE = (Path(__file__).resolve().parents[2] / "impulse-kit" / "resources" / "agents"
                       / "pi-extension" / "impulse.js")


def setup_pi() -> None:
    write(PI_EXTENSIONS / "impulse.js", PI_OLD_EXTENSION)
    stand_in = HOME / "bin" / "pi"
    write(stand_in, (Path(__file__).parent / "pi-agent.mjs").read_text())
    stand_in.chmod(0o755)
    # The demo project is trusted in Impulse, so Pi is told to trust it.
    trusted = {"version": 1, "trusted": [os.path.realpath(PROJECT)], "restricted": []}
    write(make_demo.data_dir("impulse-dev") / "trusted-folders.json", json.dumps(trusted))


PI_ACTIONS = [
    # Snapshots don't ask about folders unless told to.
    "trust-on",
    "until=prompt", "run=pi idle", f"until=40:file:{PI_OUT / 'idle.json'}", "sleep=2", "dump=pi-outdated",
    "newtab", "agent-sheet=hooks:pi", "sleep=1", "dump=pi-hooks-preview", "agent-sheet-apply", "sleep=1",
    "agent-sheet=mcp:pi", "sleep=1", "dump=pi-mcp", "agent-sheet-close", "sleep=1",
    "until=prompt", "run=pi turn", "until=40:agent:done", "sleep=1", "dump=pi-turn",
    "newtab", "until=prompt", "run=pi merge", "until=30:agent:needsInput", "dump=pi-merge-asked",
    f"until=40:file:{PI_OUT / 'merge.json'}", "until=20:agent:done", "dump=pi-merge",
    "newtab", "until=prompt", "run=pi failed", f"until=40:file:{PI_OUT / 'failed.json'}",
    "until=20:agent:done", "dump=pi-failed",
    "newtab", "until=prompt", "run=pi aborted", "until=30:agent:working", "dump=pi-aborting",
    f"until=40:file:{PI_OUT / 'aborted.json'}", "sleep=1", "dump=pi-aborted",
    "newtab", "until=prompt", "run=pi nested", f"until=40:file:{PI_OUT / 'nested.json'}", "sleep=1",
    "dump=pi-nested",
]


def check_pi(run) -> None:
    toasts = toast_messages(run.dump("pi-outdated"))
    run.expect(any("Pi extension is out of date" in t for t in toasts),
               "a Pi with an older extension gets the out-of-date note", toasts)
    hooks = run.dump("pi-hooks-preview").get("agentSheet") or {}
    run.expect(hooks.get("agent") == "Pi" and hooks.get("outdated")
               and hooks.get("path", "").endswith("/.pi/agent/extensions/impulse.js"),
               "the sheet offers Pi's extension, over an older one", hooks)
    run.expect("no MCP server entry" in (hooks.get("notice") or ""),
               "it says the extension brings the tools too", hooks.get("notice"))
    installed = PI_EXTENSIONS / "impulse.js"
    run.expect(installed.exists() and installed.read_text() == PI_EXTENSION_SOURCE.read_text(),
               "Install writes the extension as shipped")
    mcp = run.dump("pi-mcp").get("agentSheet") or {}
    run.expect(mcp.get("installed") and "install it under Hooks" in (mcp.get("notice") or ""),
               "the MCP side says the tools come with the extension", mcp)

    def stand_in(dump: dict, mode: str) -> dict | None:
        return next((t for t in surfaces(dump, "terminal")
                     if f"Pi (stand-in): {mode}" in plain(t["transcript"])), None)

    def output(mode: str) -> dict:
        file = PI_OUT / f"{mode}.json"
        return json.loads(file.read_text()) if file.exists() else {}

    for name, mode, state in (("pi-turn", "turn", "done"), ("pi-merge-asked", "merge", "needsInput"),
                              ("pi-merge", "merge", "done"), ("pi-failed", "failed", "done"),
                              ("pi-aborting", "aborted", "working"), ("pi-aborted", "aborted", "idle")):
        found = stand_in(run.dump(name), mode)
        if run.expect(found is not None and found["agent"] == "pi", f"it's recognized as Pi ({name})",
                      found and found["agent"]):
            run.expect(found["agentState"] == state, f"its extension reports {state} ({name})", found["agentState"])
    turn = stand_in(run.dump("pi-turn"), "turn") or {}
    run.expect(turn.get("resume") == "pi --session 0193f5a2-smoke-turn",
               "the session to resume comes from the extension", turn.get("resume"))
    out = output("turn")
    run.expect(out.get("trust") == {"trusted": "yes"},
               "Pi is told to trust a folder Impulse trusts", out.get("trust"))
    section = out.get("section") or ""
    run.expect("main checkout of trailhead" in section and "add-trail-photos" in section,
               "a new session gets the other tasks' summary in its system prompt", section)
    run.expect("impulse_list_tasks" in section and "Check impulse_list_tasks before merging" in section,
               "with Impulse's instructions, naming the tools as Pi knows them", section)
    edit = out.get("editOutput", "")
    run.expect("src/photos.ts is also changed in the task add-trail-photos" in edit,
               "an edit of a file a task also changes gets a note after the tool's output", edit)
    run.expect("impulse_list_tasks" in out.get("tools", []), "Impulse's tools come with the extension",
               out.get("tools"))
    run.expect("add-trail-photos" in (out.get("listTasks") or ""), "a tool call runs in Pi's own pane",
               out.get("listTasks"))
    merge = output("merge")
    asked = merge.get("asked", [])
    run.expect(len(asked) == 1 and "add-trail-photos" in asked[0].get("message", ""),
               "a merge of a busy task's branch is asked about, with Impulse's reason", asked)
    run.expect(merge.get("blocked") is None, "approved, it runs", merge.get("blocked"))
    nested = output("nested")
    run.expect("add-trail-photos" in (nested.get("listTasks") or ""),
               "a Pi started by the pane's Pi has Impulse's tools", nested.get("listTasks"))
    run.expect("also changed" not in nested.get("editOutput", ""),
               "and reports nothing, so it gets no notes", nested.get("editOutput"))
    found = stand_in(run.dump("pi-nested"), "nested") or {}
    run.expect(found.get("resume") is None, "nor a session to resume", found.get("resume"))


# ---------------------------------------------------------------------------
# Oh My Pi (omp): Agent Integration puts the same extension in omp's own
# folder, over an older copy. A stand-in omp (omp-agent.mjs) loads it as
# omp 19's runner would, with omp's events: a tool call waiting for
# approval needs the user, an edit's file comes from what the tool did, a
# subagent of its task tool loads the extension again and reports as a
# subagent (never as the pane's agent), Esc goes back to idle; and the
# summary, the merge question, Impulse's tools, nested omps and resume.

OMP_EXTENSIONS = HOME / ".omp" / "agent" / "extensions"
OMP_OUT = HOME / "omp"


def setup_omp() -> None:
    write(OMP_EXTENSIONS / "impulse.js", PI_OLD_EXTENSION.replace('"pi"', '"omp"'))
    stand_in = HOME / "bin" / "omp"
    write(stand_in, (Path(__file__).parent / "omp-agent.mjs").read_text())
    stand_in.chmod(0o755)


OMP_ACTIONS = [
    "until=prompt", "run=omp idle", f"until=40:file:{OMP_OUT / 'idle.json'}", "sleep=2", "dump=omp-outdated",
    "newtab", "agent-sheet=hooks:oh", "sleep=1", "dump=omp-hooks-preview", "agent-sheet-apply", "sleep=1",
    "agent-sheet-close", "sleep=1",
    "until=prompt", "run=omp turn", f"until=40:file:{OMP_OUT / 'turn-approval.json'}", "sleep=1",
    "dump=omp-approval", f"until=40:file:{OMP_OUT / 'turn-subagent-done.json'}", "sleep=1",
    "dump=omp-subagent-done", "until=40:agent:done", "sleep=1", "dump=omp-turn",
    "newtab", "until=prompt", "run=omp merge", "until=30:agent:needsInput", "dump=omp-merge-asked",
    f"until=40:file:{OMP_OUT / 'merge.json'}", "until=20:agent:done", "dump=omp-merge",
    "newtab", "until=prompt", "run=omp failed", f"until=40:file:{OMP_OUT / 'failed.json'}",
    "until=20:agent:done", "dump=omp-failed",
    "newtab", "until=prompt", "run=omp aborted", "until=30:agent:working", "dump=omp-aborting",
    f"until=40:file:{OMP_OUT / 'aborted.json'}", "sleep=1", "dump=omp-aborted",
    "newtab", "until=prompt", "run=omp nested", f"until=60:file:{OMP_OUT / 'nested.json'}", "sleep=1",
    "dump=omp-nested",
]


def check_omp(run) -> None:
    toasts = toast_messages(run.dump("omp-outdated"))
    run.expect(any("Oh My Pi is out of date" in t or "start omp again" in t for t in toasts),
               "an omp with an older extension gets the out-of-date note", toasts)
    hooks = run.dump("omp-hooks-preview").get("agentSheet") or {}
    run.expect(hooks.get("agent") == "Oh My Pi" and hooks.get("outdated")
               and hooks.get("path", "").endswith("/.omp/agent/extensions/impulse.js"),
               "the sheet offers the extension in omp's own folder, over an older one", hooks)
    installed = OMP_EXTENSIONS / "impulse.js"
    run.expect(installed.exists() and installed.read_text() == PI_EXTENSION_SOURCE.read_text(),
               "Install writes the extension as shipped")

    def stand_in(dump: dict, mode: str) -> dict | None:
        return next((t for t in surfaces(dump, "terminal")
                     if f"omp (stand-in): {mode}" in plain(t["transcript"])), None)

    def output(mode: str) -> dict:
        file = OMP_OUT / f"{mode}.json"
        return json.loads(file.read_text()) if file.exists() else {}

    for name, mode, state in (("omp-approval", "turn", "needsInput"), ("omp-subagent-done", "turn", "working"),
                              ("omp-turn", "turn", "done"), ("omp-merge-asked", "merge", "needsInput"),
                              ("omp-merge", "merge", "done"), ("omp-failed", "failed", "done"),
                              ("omp-aborting", "aborted", "working"), ("omp-aborted", "aborted", "idle")):
        found = stand_in(run.dump(name), mode)
        if run.expect(found is not None and found["agent"] == "omp", f"it's recognized as Oh My Pi ({name})",
                      found and found["agent"]):
            run.expect(found["agentState"] == state, f"its extension reports {state} ({name})", found["agentState"])
    turn = stand_in(run.dump("omp-turn"), "turn") or {}
    run.expect(turn.get("resume") == "omp --resume 01a28984-smoke-turn",
               "the session to resume comes from the extension, not the subagent's", turn.get("resume"))
    subagents = turn.get("subagents") or []
    run.expect(len(subagents) == 1 and not subagents[0]["running"] and subagents[0]["result"] == "Photos added.",
               "its task tool's subagent is followed as a subagent, with what it reported", subagents)
    run.expect(subagents[:1] and subagents[0]["label"] == "0-Photos",
               "labeled by the name omp gave its task", subagents)
    out = output("turn")
    prompt = out.get("systemPrompt") or []
    section = prompt[-1] if prompt else ""
    run.expect(prompt[:1] == ["You are omp."] and "main checkout of trailhead" in section
               and "add-trail-photos" in section,
               "the first turn, begun without waiting for the session's start, gets the other tasks' summary "
               "at the end of omp's system prompt", prompt)
    run.expect("impulse_list_tasks" in section, "with Impulse's instructions, naming the tools as omp knows them",
               section)
    run.expect("src/photos.ts is also changed in the task add-trail-photos" in out.get("editNote", ""),
               "an edit whose file only the tool's result names gets the note as additional context",
               out.get("editNote"))
    run.expect("impulse_list_tasks" in out.get("tools", []) and "impulse_list_tasks" in out.get("subagentTools", []),
               "Impulse's tools come with the extension, in the subagent too",
               (out.get("tools"), out.get("subagentTools")))
    run.expect("add-trail-photos" in (out.get("listTasks") or ""), "a tool call runs in omp's own pane",
               out.get("listTasks"))
    merge = output("merge")
    asked = merge.get("asked", [])
    run.expect(len(asked) == 1 and "add-trail-photos" in asked[0].get("message", ""),
               "a merge of a busy task's branch is asked about, with Impulse's reason", asked)
    run.expect(merge.get("blocked") is None, "approved, it runs", merge.get("blocked"))
    nested = output("nested")
    run.expect("add-trail-photos" in (nested.get("listTasks") or ""),
               "an omp started by the pane's omp has Impulse's tools", nested.get("listTasks"))
    run.expect("also changed" not in (nested.get("editNote") or ""),
               "and reports nothing, so it gets no notes", nested.get("editNote"))
    found = stand_in(run.dump("omp-nested"), "nested") or {}
    run.expect(found.get("resume") is None and found.get("agentState") in (None, "idle"),
               "nor a session to resume, nor states", (found.get("resume"), found.get("agentState")))


# An omp at its prompt gets a message from another terminal through its
# extension's inbox: asked first, a turn that answers it, the reply back.

OMP_MESSAGES = HOME / "omp-messages"

OMP_MESSAGE_ACTIONS = [
    "until=prompt", "run=omp inbox", f"until=40:file:{OMP_OUT / 'inbox.json'}", "sleep=3",
    "newtab", "until=prompt",
    f"run=impulse tasks send --main --wait --timeout 60 'Say hello to the smoke test.' "
    f"> {OMP_MESSAGES / 'sent.txt'} 2>&1; touch {OMP_MESSAGES / 'sent-done'}",
    "until=20:sheet", "dump=omp-message-asked", "sheet-button=Send",
    f"until=60:file:{OMP_MESSAGES / 'sent-done'}", "sleep=1", "dump=omp-message-done",
]


def setup_omp_messages() -> None:
    setup_omp()
    write(OMP_EXTENSIONS / "impulse.js", PI_EXTENSION_SOURCE.read_text())
    OMP_MESSAGES.mkdir(parents=True, exist_ok=True)


def check_omp_messages(run) -> None:
    file = OMP_MESSAGES / "sent.txt"
    sent = file.read_text() if file.exists() else ""
    run.expect("answered" in sent and "Hello from omp (message 1)." in sent,
               "send --wait answers with omp's reply", sent)
    file = OMP_OUT / "inbox-received.json"
    got = json.loads(file.read_text()) if file.exists() else {}
    received = got.get("received", [])
    run.expect(len(received) == 1 and "Say hello to the smoke test." in received[0]["text"],
               "the message reaches omp once, through the inbox", received)
    if received:
        run.expect(received[0]["deliverAs"] is None, "idle, as a prompt of its own", received[0])
    run.expect(any("Message from" in n["message"] for n in got.get("notes", [])),
               "omp shows a note that a message came", got.get("notes"))


# ---------------------------------------------------------------------------
# Antigravity (agy): Agent Integration replaces an older Impulse's hooks in
# ~/.gemini/config/hooks.json and adds the MCP server to mcp_config.json
# (with no env: the terminal's own variables reach it), then removes both.
# A stand-in agy (agy-agent.mjs) runs those hooks and that server as agy
# does, reading each answer as strictly as agy: the states (Esc is idle, an
# error ends the turn), the summary, an edit's note given at the next call
# to the model, the merge question, a subagent's own conversation that
# leaves the agent's turn and session alone, a message delivered by its
# Stop hook and answered from its transcript, and the session to resume.

AGY_CONFIG = HOME / ".gemini" / "config"
AGY_OUT = HOME / "agy"
AGY_COMMAND = r"""[ -n "$IMPULSE_CLI" ] && "$IMPULSE_CLI" hook agy || printf '{}\n'"""
# An older Impulse's hooks: fewer events, so Impulse says they're out of
# date.
AGY_OLD_HOOKS = {
    "impulse": {
        "SessionStart": [{"type": "command", "command": AGY_COMMAND}],
        "Stop": [{"type": "command", "command": AGY_COMMAND}],
    },
    # Someone else's hook, which answers as agy needs.
    "lint": {"PostToolUse": [{"matcher": "edit_file", "hooks": [{"type": "command", "command": "printf '{}'"}]}]},
}


def setup_agy() -> None:
    write(AGY_CONFIG / "hooks.json", json.dumps(AGY_OLD_HOOKS, indent=2))
    write(AGY_CONFIG / "mcp_config.json", json.dumps({"mcpServers": {"other": {"command": "true"}}}))
    stand_in = HOME / "bin" / "agy"
    write(stand_in, (Path(__file__).parent / "agy-agent.mjs").read_text())
    stand_in.chmod(0o755)
    AGY_OUT.mkdir(parents=True, exist_ok=True)


def agy_sheet(part: str, label: str, apply: bool) -> list[str]:
    actions = [f"agent-sheet={part}:agy", "sleep=1", f"dump={label}"]
    if apply:
        actions += ["agent-sheet-apply", "sleep=1"]
    else:
        actions += ["agent-sheet-close", "sleep=1"]
    return actions


AGY_ACTIONS = [
    "until=prompt", "run=agy idle", f"until=40:file:{AGY_OUT / 'idle.json'}", "sleep=2", "dump=agy-outdated",
    *agy_sheet("hooks", "agy-hooks-preview", True),
    *agy_sheet("hooks", "agy-hooks-installed", False),
    *agy_sheet("mcp", "agy-mcp-preview", True),
    *agy_sheet("mcp", "agy-mcp-installed", False),
    # A message for it while it works: its Stop hook delivers it, and the
    # answer it carries on to is the reply.
    "until=prompt", "run=agy inbox", f"until=40:file:{AGY_OUT / 'inbox-working'}", "sleep=1",
    "newtab", "until=prompt",
    f"run=impulse tasks send --main --wait --timeout 60 'Say hello to the smoke test.' "
    f"> {AGY_OUT / 'sent.txt'} 2>&1; touch {AGY_OUT / 'sent-done'}",
    "until=20:sheet", "sheet-button=Send", "sleep=2", "dump=agy-message-waiting",
    "write-file=~/agy/inbox-go|", f"until=60:file:{AGY_OUT / 'sent-done'}", "sleep=1", "dump=agy-message-answered",
    "newtab", "until=prompt", "run=agy turn", "until=40:agent:done", f"until=40:file:{AGY_OUT / 'turn.json'}",
    "sleep=1", "dump=agy-turn",
    "newtab", "until=prompt", "run=agy merge", f"until=40:file:{AGY_OUT / 'merge.json'}",
    "until=20:agent:done", "dump=agy-merge",
    "newtab", "until=prompt", "run=agy canceled", "until=30:agent:working", "dump=agy-canceling",
    f"until=40:file:{AGY_OUT / 'canceled.json'}", "sleep=1", "dump=agy-canceled",
    "newtab", "until=prompt", "run=agy failed", f"until=40:file:{AGY_OUT / 'failed.json'}",
    "until=20:agent:done", "dump=agy-failed",
    "newtab", "until=prompt", "run=agy subagent", f"until=40:file:{AGY_OUT / 'subagent-ready'}", "sleep=1",
    "dump=agy-subagent-running",
    "write-file=~/agy/subagent-go|", f"until=40:file:{AGY_OUT / 'subagent.json'}", "sleep=1",
    "dump=agy-subagent-done",
    # A turn that stops with its subagent still running, which a turn of
    # its own later takes the result of.
    "newtab", "until=prompt", "run=agy background", f"until=40:file:{AGY_OUT / 'background-waiting'}", "sleep=1",
    "dump=agy-background-running",
    "write-file=~/agy/background-go|", f"until=40:file:{AGY_OUT / 'background.json'}", "sleep=1",
    "dump=agy-background-done",
    # Removed again: the other hooks and servers stay.
    *agy_sheet("hooks", "agy-hooks-removing", True),
    *agy_sheet("mcp", "agy-mcp-removing", True),
]


def check_agy(run) -> None:
    toasts = toast_messages(run.dump("agy-outdated"))
    run.expect(any("Antigravity's hooks are out of date" in t for t in toasts),
               "an agy with an older Impulse's hooks gets the out-of-date note", toasts)

    preview = run.dump("agy-hooks-preview").get("agentSheet") or {}
    run.expect(preview.get("agent") == "Antigravity" and preview.get("outdated")
               and preview.get("path", "").endswith("/.gemini/config/hooks.json"),
               "the sheet offers Antigravity's global hooks, over older ones", preview)
    installed = run.dump("agy-hooks-installed").get("agentSheet") or {}
    run.expect(installed.get("installed") is True, "reopened, the hooks are installed", installed)
    mcp_preview = run.dump("agy-mcp-preview").get("agentSheet") or {}
    run.expect(mcp_preview.get("path", "").endswith("/.gemini/config/mcp_config.json")
               and not mcp_preview.get("installed"), "the MCP side edits mcp_config.json", mcp_preview)
    mcp_installed = run.dump("agy-mcp-installed").get("agentSheet") or {}
    run.expect(mcp_installed.get("installed") is True, "reopened, the MCP server is installed", mcp_installed)

    def output(mode: str) -> dict:
        file = AGY_OUT / f"{mode}.json"
        return json.loads(file.read_text()) if file.exists() else {}

    for mode in ("turn", "merge", "canceled", "failed", "subagent", "background", "inbox"):
        run.expect(output(mode).get("invalid") == [],
                   f"every answer is JSON agy accepts ({mode})", output(mode).get("invalid"))

    def stand_in(dump: dict, mode: str) -> dict | None:
        return next((t for t in surfaces(dump, "terminal")
                     if f"Antigravity (stand-in): {mode}" in plain(t["transcript"])), None)

    for name, mode, state in (("agy-turn", "turn", "done"), ("agy-merge", "merge", "done"),
                              ("agy-canceling", "canceled", "working"), ("agy-canceled", "canceled", "idle"),
                              ("agy-failed", "failed", "done"), ("agy-subagent-running", "subagent", "working"),
                              ("agy-subagent-done", "subagent", "done"),
                              ("agy-background-running", "background", "working"),
                              ("agy-background-done", "background", "done"),
                              ("agy-message-waiting", "inbox", "working")):
        found = stand_in(run.dump(name), mode)
        if run.expect(found is not None and found["agent"] == "agy", f"it's recognized as Antigravity ({name})",
                      found and found["agent"]):
            run.expect(found["agentState"] == state, f"its hooks report {state} ({name})", found["agentState"])

    turn = output("turn")
    found = stand_in(run.dump("agy-turn"), "turn") or {}
    run.expect(found.get("resume") == "agy --resume 8b0e7c1a-smoke-turn",
               "the conversation to resume comes from its hooks", found.get("resume"))
    run.expect("add-trail-photos" in (turn.get("start") or ""),
               "a new session gets the other tasks' summary as a system message", turn.get("start"))
    run.expect(turn.get("afterEdit") == {}, "PostToolUse answers {} only", turn.get("afterEdit"))
    run.expect("src/photos.ts is also changed in the task add-trail-photos" in (turn.get("nextCall") or ""),
               "the edit's note comes with the next call to the model", turn.get("nextCall"))
    run.expect("add-trail-photos" in (turn.get("listTasks") or ""),
               "the MCP server's tools work from the terminal's own environment", turn.get("listTasks"))
    run.expect(turn.get("stop") == {}, "a Stop with nothing waiting answers {}", turn.get("stop"))

    merge = output("merge").get("merge") or {}
    run.expect(merge.get("decision") == "force_ask" and "add-trail-photos" in merge.get("reason", ""),
               "a merge of a busy task's branch is asked about, even if always allowed", merge)

    running = stand_in(run.dump("agy-subagent-running"), "subagent") or {}
    run.expect([(s["label"], s["running"]) for s in running.get("subagents", [])] == [("write the notes", True)],
               "the subagent's conversation is followed as a subagent", running.get("subagents"))
    run.expect(running.get("resume") == "agy --resume 8b0e7c1a-smoke-subagent",
               "and leaves the agent's session alone", running.get("resume"))
    done = stand_in(run.dump("agy-subagent-done"), "subagent") or {}
    run.expect([(s["running"], s["result"]) for s in done.get("subagents", [])] == [(False, "Notes written.")],
               "its Stop finishes it with its last response", done.get("subagents"))
    run.expect(done.get("resume") == "agy --resume 8b0e7c1a-smoke-subagent",
               "the agent's session is still its own", done.get("resume"))

    waiting = stand_in(run.dump("agy-background-running"), "background") or {}
    run.expect([(s["label"], s["running"]) for s in waiting.get("subagents", [])] == [("survey the code", True)],
               "a Stop that isn't fully idle leaves its subagent running", waiting.get("subagents"))
    finished = stand_in(run.dump("agy-background-done"), "background") or {}
    run.expect([s["running"] for s in finished.get("subagents", [])] == [False]
               and finished.get("resume") == "agy --resume 8b0e7c1a-smoke-background",
               "the agent's own turn after it ends fully idle, its session its own",
               (finished.get("subagents"), finished.get("resume")))

    inbox = output("inbox")
    first = inbox.get("firstStop") or {}
    run.expect(first.get("decision") == "continue" and "Say hello to the smoke test." in first.get("reason", ""),
               "the Stop hook keeps agy going with the waiting message", first)
    run.expect(inbox.get("secondStop") == {}, "and the turn it carries on ends normally", inbox.get("secondStop"))
    sent = (AGY_OUT / "sent.txt").read_text() if (AGY_OUT / "sent.txt").exists() else ""
    run.expect("Hello from Antigravity." in sent, "send --wait answers with the transcript's reply", sent)

    hooks = json.loads((AGY_CONFIG / "hooks.json").read_text())
    run.expect("impulse" not in hooks and hooks.get("lint") == AGY_OLD_HOOKS["lint"],
               "Remove takes Impulse's hooks out and keeps the others", hooks)
    servers = json.loads((AGY_CONFIG / "mcp_config.json").read_text()).get("mcpServers", {})
    run.expect("impulse" not in servers and "other" in servers,
               "and Impulse's MCP server, keeping the others", servers)
    removing = run.dump("agy-mcp-removing").get("agentSheet") or {}
    added = [line for line in removing.get("diff", []) if line.startswith("- ")]
    run.expect(added and not any('"env"' in line or "${IMPULSE_SOCKET" in line for line in added),
               "the server it wrote had no env", added)


# ---------------------------------------------------------------------------
# Messages between agents: a terminal in the main checkout sends the Pi in
# another tab of it a message (`impulse tasks send --main --wait`), the
# user allows it, Pi's extension takes it from the inbox (the first time
# Pi can't, so it's handed out again), and Pi's answer comes back as the
# reply, then again through `impulse tasks reply`.

MESSAGES = HOME / "messages"
OTHER_REPOSITORY = HOME / "Code" / "trail-ui"
OTHER_TASK = HOME / "Code" / "trail-ui.worktrees" / "other-work"


def setup_messages() -> None:
    setup_pi()
    # This Impulse's extension and plugin, as Agent Integration installs
    # them.
    write(PI_EXTENSIONS / "impulse.js", PI_EXTENSION_SOURCE.read_text())
    stand_in = HOME / "bin" / "opencode"
    write(stand_in, (Path(__file__).parent / "opencode-agent.mjs").read_text())
    stand_in.chmod(0o755)
    for source in OPENCODE_PLUGIN_SOURCE.iterdir():
        write(OPENCODE_CONFIG / "plugins" / "impulse" / source.name, source.read_bytes())
    MESSAGES.mkdir(parents=True, exist_ok=True)
    # Another repository, for its tasks from this one.
    git(OTHER_REPOSITORY.parent, "init", "-q", "-b", "main", str(OTHER_REPOSITORY))
    write(OTHER_REPOSITORY / "README.md", "# trail-ui\n")
    make_demo.commit("Start", "maya", 1, cwd=OTHER_REPOSITORY)


MESSAGE_ACTIONS = [
    "until=prompt", "run=pi inbox", f"until=40:file:{PI_OUT / 'inbox.json'}", "sleep=3",
    "newtab", "until=prompt",
    f"run=impulse tasks show trailhead > {MESSAGES / 'show.txt'} 2>&1",
    f"run=impulse tasks send --main --pane nonsense Hi > {MESSAGES / 'wrong-pane.txt'} 2>&1",
    f"run=impulse tasks reply --main > {MESSAGES / 'no-reply.txt'} 2>&1",
    f"run=impulse tasks send --main --wait --timeout 60 'Say hello to the smoke test.' "
    f"> {MESSAGES / 'sent.txt'} 2>&1; touch {MESSAGES / 'sent-done'}",
    "until=20:sheet", "dump=messages-asked", "sheet-button=Send",
    f"until=60:file:{MESSAGES / 'sent-done'}", "sleep=1",
    f"run=impulse tasks reply --main --json > {MESSAGES / 'reply.json'} 2>&1; touch {MESSAGES / 'reply-done'}",
    f"until=20:file:{MESSAGES / 'reply-done'}",
    f"run=impulse tasks wait --main --timeout 10 > {MESSAGES / 'wait.txt'} 2>&1; touch {MESSAGES / 'wait-done'}",
    f"until=30:file:{MESSAGES / 'wait-done'}", "sleep=1", "dump=messages-done",
    # The reply is saved in the repository: another terminal of the
    # workspace (as one after a restart) reads it there.
    "newtab", "until=prompt",
    f"run=impulse tasks reply --main > {MESSAGES / 'saved-reply.txt'} 2>&1; touch {MESSAGES / 'saved-done'}",
    f"until=20:file:{MESSAGES / 'saved-done'}",
    # A second agent in the same checkout: opencode, then --pane.
    "newtab", "until=prompt", "run=opencode inbox", f"until=40:file:{OPENCODE_OUT / 'inbox.json'}", "sleep=3",
    "newtab", "until=prompt",
    f"run=impulse tasks send --main Hi > {MESSAGES / 'two-agents.txt'} 2>&1",
    f"run=impulse tasks send --main --wait --timeout 60 --pane "
    f"$(impulse tasks show trailhead | awk '/opencode in terminal/ {{print $4}}') 'Say hello to opencode.' "
    f"> {MESSAGES / 'sent-opencode.txt'} 2>&1; touch {MESSAGES / 'sent-opencode-done'}",
    "until=20:sheet", "sheet-button=Send",
    f"until=60:file:{MESSAGES / 'sent-opencode-done'}", "sleep=1", "dump=messages-opencode",
    # Two messages at once: the second's question waits for the first's
    # answer, and its sender with it.
    f"run=impulse tasks send --main --wait --timeout 90 --pane "
    f"$(impulse tasks show trailhead | awk '/Pi in terminal/ {{print $4}}') 'Queued for Pi.' "
    f"> {MESSAGES / 'queued-pi.txt'} 2>&1 & "
    f"impulse tasks send --main --wait --timeout 90 --pane "
    f"$(impulse tasks show trailhead | awk '/opencode in terminal/ {{print $4}}') 'Queued for opencode.' "
    f"> {MESSAGES / 'queued-opencode.txt'} 2>&1; wait; touch {MESSAGES / 'queued-done'}",
    "until=20:sheet", "sleep=2", "dump=messages-queued-first", "sheet-button=Send", "sleep=2",
    "until=20:sheet", "dump=messages-queued-second", "sheet-button=Send",
    f"until=90:file:{MESSAGES / 'queued-done'}", "sleep=1",
    # Waiting on the first of several, another repository's by its path.
    f"run=impulse tasks wait --main {OTHER_REPOSITORY} --timeout 10 > {MESSAGES / 'wait-several.txt'} 2>&1; "
    f"impulse tasks wait /nowhere --timeout 5 > {MESSAGES / 'wait-nowhere.txt'} 2>&1; "
    f"touch {MESSAGES / 'wait-several-done'}",
    f"until=30:file:{MESSAGES / 'wait-several-done'}",
    # Another repository's tasks, named by --repo or a path.
    f"run=impulse tasks --repo {OTHER_REPOSITORY} --json > {MESSAGES / 'other-list.json'} 2>&1; "
    f"impulse tasks show {OTHER_REPOSITORY} > {MESSAGES / 'other-show.txt'} 2>&1; "
    f"impulse tasks --repo {OTHER_REPOSITORY} send --main Hi > {MESSAGES / 'other-send.txt'} 2>&1; "
    f"impulse tasks --repo {OTHER_REPOSITORY} new 'Other work' > {MESSAGES / 'other-new.txt'} 2>&1; "
    f"impulse tasks --repo /nowhere > {MESSAGES / 'other-nowhere.txt'} 2>&1; "
    f"touch {MESSAGES / 'other-done'}",
    f"until=30:file:{MESSAGES / 'other-done'}",
    # Once it's open in the window, a task there, then archived by its path.
    f"run=impulse workspaces open {OTHER_REPOSITORY} && "
    f"impulse tasks --repo {OTHER_REPOSITORY} new 'Other work' > {MESSAGES / 'other-created.txt'} 2>&1",
    "until=30:sheet", "sleep=2", "dump=other-asks",
    "task-sheet-create", f"until=60:file:{OTHER_TASK}", "sleep=4",
    "select-workspace=trailhead", "newtab", "until=prompt",
    f"run=impulse tasks show {OTHER_TASK} > {MESSAGES / 'other-task.txt'} 2>&1; "
    f"impulse tasks archive {OTHER_TASK} > {MESSAGES / 'other-archived.txt'} 2>&1",
    "until=10:sheet", "sheet-button=Archive", f"until=30:no-file:{OTHER_TASK}", "sleep=2",
]


def check_messages(run) -> None:
    def read(name: str) -> str:
        file = MESSAGES / name
        return file.read_text() if file.exists() else ""

    show = read("show.txt")
    run.expect("Pi in terminal " in show, "tasks show lists the agent's terminal for --pane", show)
    run.expect("no agent in terminal nonsense" in read("wrong-pane.txt"),
               "a --pane that names no agent is refused, listing the agents", read("wrong-pane.txt"))
    run.expect("haven't sent trailhead a message" in read("no-reply.txt"),
               "tasks reply before any message says so", read("no-reply.txt"))
    asked = run.dump("messages-asked").get("sheets") or [{}]
    texts = " ".join(asked[0].get("texts", []))
    run.expect("Say hello to the smoke test." in texts and "Pi" in texts,
               "the user is asked first, shown the message and who gets it", texts)
    run.expect(asked[0].get("buttons") == ["Send", "Don't Send"], "with Send and Don't Send",
               asked[0].get("buttons"))
    sent = read("sent.txt")
    run.expect("answered" in sent and "Hello from Pi (message 1)." in sent,
               "send --wait answers with Pi's reply", sent)
    file = PI_OUT / "inbox-received.json"
    got = json.loads(file.read_text()) if file.exists() else {}
    received = got.get("received", [])
    run.expect(got.get("refused") == 1
               and sum("Say hello to the smoke test." in r["text"] for r in received) == 1,
               "a message Pi couldn't take is handed out again, and delivered once", got)
    if received:
        text = received[0]["text"]
        run.expect(text.startswith("Message from the terminal in workspace trailhead (the main checkout of "
                                   "trailhead), sent through Impulse:")
                   and "Say hello to the smoke test." in text,
                   "the message reaches Pi with a header naming its sender", text)
        run.expect(received[0]["deliverAs"] == "followUp", "as a follow-up by default", received[0])
    run.expect(any("Message from" in n["message"] for n in got.get("notes", [])),
               "Pi shows a note that a message came", got.get("notes"))
    try:
        reply = json.loads(read("reply.json"))
    except json.JSONDecodeError:
        reply = {}
    run.expect(reply.get("state") == "answered" and reply.get("reply") == "Hello from Pi (message 1)."
               and reply.get("isMainCheckout") is True,
               "tasks reply --main reads the same reply", reply)
    file = PROJECT / ".git" / "impulse" / "replies.json"
    saved = json.loads(file.read_text()).get("replies", []) if file.exists() else []
    run.expect(len(saved) == 1 and saved[0].get("targetIsMain")
               and saved[0].get("reply", {}).get("text", "").startswith("Hello from"),
               "the last reply from the workspace is saved in the repository's .git/impulse/replies.json", saved)
    run.expect("Hello from Pi (message 1)." in read("saved-reply.txt") and "Saved in the repository" in read("saved-reply.txt"),
               "where another terminal of the workspace reads it, as one after a restart would", read("saved-reply.txt"))
    run.expect("no agent is working" in read("wait.txt") or "stopped working" in read("wait.txt"),
               "tasks wait --main answers once Pi is done and the message answered", read("wait.txt"))
    two = read("two-agents.txt")
    run.expect("runs 2 agents" in two and "--pane" in two,
               "with two agents in the checkout, a send without --pane names them", two)
    sent = read("sent-opencode.txt")
    run.expect("answered" in sent and "Hello from opencode (message 1)." in sent,
               "--pane picks opencode, whose plugin delivers it and reports the reply", sent)
    file = OPENCODE_OUT / "inbox-received.json"
    got = json.loads(file.read_text()) if file.exists() else {}
    prompted = [p for p in got.get("prompted", []) if "Queued for" not in p.get("text", "")]
    run.expect(len(prompted) == 1 and prompted[0].get("delivery") == "queue"
               and prompted[0].get("sessionID") == "ses_smokeinbox"
               and "Say hello to opencode." in prompted[0].get("text", ""),
               "the plugin prompts the session the terminal shows, queued behind its work", prompted)
    run.expect(any("Message from" in t.get("message", "") for t in got.get("toasts", [])),
               "opencode shows a toast that a message came", got.get("toasts"))
    several = read("wait-several.txt")
    run.expect("trailhead (main checkout): stopped (Pi " in several
               and "trail-ui (main checkout): stopped (no agent running)" in several,
               "tasks wait takes several workspaces, one in another repository by its path, "
               "and lists each with its agents' states", several)
    run.expect("isn't in a git repository" in read("wait-nowhere.txt"),
               "a path outside any repository is refused", read("wait-nowhere.txt"))
    try:
        other = json.loads(read("other-list.json"))
    except json.JSONDecodeError:
        other = {}
    workspaces = other.get("workspaces", [])
    run.expect(other.get("repository") == "trail-ui" and len(workspaces) == 1
               and workspaces[0].get("isMainCheckout") and not workspaces[0].get("isCaller"),
               "tasks --repo lists another repository's workspaces, none of them the caller's", other)
    run.expect("trail-ui" in read("other-show.txt") and "no task named" not in read("other-show.txt"),
               "tasks show takes another repository's main checkout by its path", read("other-show.txt"))
    run.expect("trail-ui: no agent is running." in read("other-send.txt"),
               "a message can go to another repository's agents", read("other-send.txt"))
    run.expect("isn't open in this Impulse window" in read("other-new.txt")
               and "open_workspace" in read("other-new.txt"),
               "a task in another repository needs it open in the window, and says how", read("other-new.txt"))
    run.expect("/nowhere isn't in a git repository" in read("other-nowhere.txt"),
               "a --repo outside any repository is refused", read("other-nowhere.txt"))
    sheet = run.dump("other-asks").get("taskSheet") or {}
    run.expect(sheet.get("title") == "Other work" and "trailhead" in (sheet.get("requestedBy") or ""),
               "once open, tasks --repo new shows New Task for that repository, saying who asked", sheet)
    run.expect("Started task other-work" in read("other-created.txt"),
               "and answers with the task it started there", read("other-created.txt"))
    run.expect("other-work" in read("other-task.txt") and "no task named" not in read("other-task.txt"),
               "tasks show takes another repository's task by its path", read("other-task.txt"))
    run.expect("Archived other-work" in read("other-archived.txt") and not OTHER_TASK.exists(),
               "and tasks archive archives it by its path, asking first", read("other-archived.txt"))
    first = " ".join((run.dump("messages-queued-first").get("sheets") or [{}])[0].get("texts", []))
    second = " ".join((run.dump("messages-queued-second").get("sheets") or [{}])[0].get("texts", []))
    run.expect({"Queued for Pi." in first, "Queued for Pi." in second} == {True, False}
               and {"Queued for opencode." in first, "Queued for opencode." in second} == {True, False},
               "two messages sent at once are asked about one after the other", [first, second])
    run.expect("answered" in read("queued-pi.txt") and "answered" in read("queued-opencode.txt"),
               "and both go, their senders waiting meanwhile", [read("queued-pi.txt"), read("queued-opencode.txt")])


# Pi started with its brief (`pi -- <brief>`), held by an extension's
# question at start-up: Impulse shows it needs input, and another agent's
# message waits until the brief has started (real Pi drops its first prompt
# when a message comes first).

PI_STARTUP_ACTIONS = [
    "until=prompt", "run=pi startup -- 'Apply the upgrade guide.'", "sleep=5", "dump=pi-startup-asking",
    "newtab", "until=prompt",
    f"run=impulse tasks show trailhead > {MESSAGES / 'startup-show.txt'} 2>&1",
    f"run=impulse tasks send --main 'Please start on your brief.' > {MESSAGES / 'startup-sent.txt'} 2>&1",
    "until=20:sheet", "sheet-button=Send", "sleep=8",
    f"run=mkdir -p {PI_OUT} && touch {PI_OUT / 'startup-answer'}",
    f"until=40:file:{PI_OUT / 'startup-received.json'}", "sleep=2", "dump=pi-startup-done",
]


def check_pi_startup(run) -> None:
    show = (MESSAGES / "startup-show.txt").read_text() if (MESSAGES / "startup-show.txt").exists() else ""
    run.expect("Pi in terminal" in show and "(needs input)" in show,
               "a question at start-up shows Pi as needing input, not idle", show)
    file = PI_OUT / "startup-received.json"
    got = json.loads(file.read_text()) if file.exists() else {}
    run.expect(got.get("order") == ["brief", "message"],
               "another agent's message waits for the question's answer and the brief's start", got)
    run.expect(got.get("received", [{}])[0].get("deliverAs") == "followUp",
               "then goes as a follow-up", got.get("received"))


def mcp_call(id: int, method: str, params: dict | None = None) -> str:
    return json.dumps({"jsonrpc": "2.0", "id": id, "method": method, "params": params or {}})


def setup_mcp() -> None:
    setup_tasks()
    lines = [
        mcp_call(1, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                   "clientInfo": {"name": "smoke", "version": "1"}}),
        json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        mcp_call(2, "tools/list"),
        mcp_call(3, "tools/call", {"name": "list_tasks", "arguments": {}}),
        mcp_call(4, "tools/call", {"name": "get_project_config", "arguments": {}}),
        mcp_call(5, "tools/call", {"name": "create_task", "arguments": {
            "title": "From the agent", "brief": "- Say hello from the task.\n- Then stop."}}),
        # Answered while create_task waits for the sheet.
        mcp_call(6, "tools/call", {"name": "notify", "arguments": {"title": "From the smoke check"}}),
        mcp_call(7, "tools/call", {"name": "list_command_blocks", "arguments": {}}),
        mcp_call(8, "tools/call", {"name": "list_unsaved_files", "arguments": {}}),
    ]
    write(MCP_DIR / "in.jsonl", "\n".join(lines) + "\n")
    # How work lands is settled, so an agent's Finish runs up to Land.
    write(REPO_ROOT / ".git" / "impulse" / "project.toml", '[finish]\nland = "merge"\n')


MCP_ACTIONS = [
    "until=prompt", "trust-project-settings",
    # Standard input stays open while create_task waits in the Agents menu.
    f"run=(cat {MCP_DIR / 'in.jsonl'}; sleep 120) | impulse mcp > {MCP_DIR / 'out.jsonl'} &",
    "until=30:pending-request", "sleep=1", "dump=queued",
    "request-review=new_task", "until=10:sheet", "sleep=1", "dump=asks",
    "task-sheet-create", f"until=60:file:{WORKTREES / 'from-the-agent'}", "sleep=4", "dump=created",
    # Agent-created tasks open in the background; switch to it to commit.
    "select-workspace=from-the-agent", "until=20:prompt",
    f"run=echo 'from the agent' >> README.md && git commit -qam 'Change from the agent' && touch {MCP_DIR / 'committed'}",
    f"until=20:file:{MCP_DIR / 'committed'}", "until=20:prompt",
    "run=claude finish", "until=30:agent:working", f"until=180:file:{MCP_DIR / 'finish.txt'}", "sleep=1",
    "dump=agent-finish",
]


def check_mcp(run) -> None:
    answers = {}
    out = MCP_DIR / "out.jsonl"
    for line in (out.read_text().splitlines() if out.exists() else []):
        message = json.loads(line)
        if "id" in message:
            answers[message["id"]] = message
    run.expect(answers.get(1, {}).get("result", {}).get("serverInfo", {}).get("name") == "impulse",
               "initialize names the server", answers.get(1))
    tools = [t["name"] for t in answers.get(2, {}).get("result", {}).get("tools", [])]
    run.expect({"list_tasks", "create_task", "get_diagnostics", "list_review_comments"} <= set(tools),
               "tools/list offers Impulse's tools", tools)
    listing = answers.get(3, {}).get("result", {})
    run.expect(listing.get("structuredContent", {}).get("repository") == "smoke-repo",
               "list_tasks answers with the repository's workspaces", listing)
    project = answers.get(4, {}).get("result", {})
    run.expect("check" in json.dumps(project.get("structuredContent", {})), "get_project_config lists the trusted scripts",
               project)

    queued = run.dump("queued")
    run.expect(queued.get("sheets") == [] and any(
        r.get("kind") == "new_task" and "From the agent" in (r.get("title") or "")
        for r in queued.get("pendingRequests", [])
    ), "create_task queues in the Agents menu without opening a modal", (queued.get("sheets"), queued.get("pendingRequests")))

    sheet = run.dump("asks").get("taskSheet") or {}
    run.expect(sheet.get("title") == "From the agent" and "smoke-repo" in (sheet.get("requestedBy") or ""),
               "reviewing the queued request shows New Task filled in, saying an agent asked", sheet)
    run.expect(sheet.get("brief", "").startswith("- Say hello"), "the sheet shows the brief", sheet)

    created_dump = run.dump("created")
    run.expect(any(w["name"] == "smoke-repo" and w["active"] for w in created_dump.get("workspaces", [])),
               "approving an agent task keeps the user's current workspace active", created_dump.get("workspaces"))

    created = answers.get(5, {}).get("result", {})
    run.expect(created.get("isError") is False, "create_task answers once the task is created", created)
    run.expect(created.get("structuredContent", {}).get("workspace", {}).get("name") == "from-the-agent",
               "create_task answers with the new task", created)
    run.expect(created.get("structuredContent", {}).get("workspace", {}).get("isCaller") is False,
               "create_task's new task isn't the caller's workspace", created)
    notified = answers.get(6, {}).get("result", {})
    run.expect(notified.get("isError") is False and "structuredContent" not in notified,
               "a text-only answer (notify) is a plain result", notified)
    blocks = answers.get(7, {}).get("result", {}).get("structuredContent", {}).get("terminals", [])
    run.expect(any(t.get("isCaller") for t in blocks), "list_command_blocks lists the caller's terminal", blocks)
    unsaved = answers.get(8, {}).get("result", {})
    run.expect(unsaved.get("isError") is False and unsaved.get("structuredContent", {}).get("files") == [],
               "list_unsaved_files answers", unsaved)
    run.expect((WORKTREES / "from-the-agent").exists(), "the task's worktree is there")
    registry = json.loads((REPO_ROOT / ".git" / "impulse" / "tasks.json").read_text())
    record = next((t for t in registry["tasks"] if t["branch"] == "from-the-agent"), {})
    run.expect(record.get("createdBy") == "agent" and "smoke-repo" in (record.get("requestedBy") or ""),
               "the task is recorded as an agent's, with who asked", record)
    brief = REPO_ROOT / ".git" / "impulse" / "tasks" / "from-the-agent" / "brief.md"
    run.expect(brief.exists() and brief.read_text().startswith("- Say hello"), "the brief is kept with the task")
    status = git(REPO_ROOT, "status", "--porcelain")
    run.expect(status == "", "nothing is written into the main checkout", status)

    finish = (MCP_DIR / "finish.txt").read_text() if (MCP_DIR / "finish.txt").exists() else ""
    run.expect("Ready to land" in finish and "exit 0" in finish,
               "an agent finishing its own task, mid-turn, gets to Land", finish)
    run.expect("is working in this task" not in finish, "Finish doesn't wait for the agent that asked", finish)
    landed = git(REPO_REMOTE, "log", "main", "--format=%s")
    run.expect("Change from the agent" not in landed, "landing waits for the user", landed)
    agent_finish = run.dump("agent-finish")
    run.expect(any(r.get("kind") == "finish_ready" and r.get("task") == "from-the-agent"
                   for r in agent_finish.get("pendingRequests", [])),
               "ready-to-land Finish surfaces in pendingRequests", agent_finish.get("pendingRequests"))


# ---------------------------------------------------------------------------
# An agent hears when its tasks are archived: a stand-in Pi starts two with
# Impulse's tools and asks to finish one, which stops at Land. The user's
# Continue lands and archives it, and Pi gets a note; archiving the other by
# hand sends one too, and Undo says it's back. `impulse tasks show` and
# `send` say what became of a task that's gone.

TASKS_ENDED = HOME / "tasks-ended"


def setup_tasks_ended() -> None:
    setup_tasks()
    setup_pi()
    write(PI_EXTENSIONS / "impulse.js", PI_EXTENSION_SOURCE.read_text())
    write(REPO_ROOT / ".git" / "impulse" / "project.toml", '[finish]\nland = "merge"\n')
    TASKS_ENDED.mkdir(parents=True, exist_ok=True)


def pi_received(count: int) -> str:
    """A file that appears once Pi has taken `count` messages."""
    return (f"run=for i in $(seq 60); do [ \"$(grep -o deliverAs {PI_OUT / 'tasks-received.json'} 2>/dev/null "
            f"| wc -l)\" -ge {count} ] && break; sleep 0.5; done; "
            f"cp {PI_OUT / 'tasks-received.json'} {TASKS_ENDED}/; touch {TASKS_ENDED / f'received-{count}'}")


TASKS_ENDED_ACTIONS = [
    "until=prompt", "trust-project-settings", "run=pi tasks",
    "until=40:pending-request", "request-review=new_task", "until=10:sheet", "sleep=1", "task-sheet-create",
    f"until=60:file:{WORKTREES / 'land-me'}", "sleep=4",
    "until=40:pending-request", "request-review=new_task", "until=10:sheet", "sleep=1", "task-sheet-create",
    f"until=60:file:{WORKTREES / 'archive-me'}", "sleep=4",
    f"until=40:file:{PI_OUT / 'tasks-created.json'}",
    "select-workspace=land-me", "until=20:prompt",
    f"run=echo 'from the task' >> README.md && git commit -qam 'Change to land' && touch {PI_OUT / 'finish-now'}",
    f"until=90:file:{PI_OUT / 'tasks.json'}", "sleep=1", "dump=ended-waits",
    # The user's Continue.
    "finish-run", f"until=120:no-file:{WORKTREES / 'land-me'}", "sleep=2",
    "select-workspace=smoke-repo", "newtab", "until=prompt",
    pi_received(1), f"until=40:file:{TASKS_ENDED / 'received-1'}", "dump=ended-landed",
    f"run=impulse tasks show land-me > {TASKS_ENDED / 'show.txt'} 2>&1; "
    f"impulse tasks show {WORKTREES / 'land-me'} --json > {TASKS_ENDED / 'show.json'} 2>&1; "
    f"impulse tasks send land-me Hi > {TASKS_ENDED / 'send.txt'} 2>&1; "
    f"impulse tasks show never-was > {TASKS_ENDED / 'never.txt'} 2>&1; touch {TASKS_ENDED / 'asked'}",
    f"until=30:file:{TASKS_ENDED / 'asked'}",
    # Archived by hand, then brought back.
    "select-workspace=archive-me", "command=archive_task", "until=10:sheet", "sheet-button=Archive",
    f"until=30:no-file:{WORKTREES / 'archive-me'}", "until=10:toast:Archived",
    "select-workspace=smoke-repo", "newtab", "until=prompt",
    pi_received(2), f"until=40:file:{TASKS_ENDED / 'received-2'}",
    "toast-action=Archived", f"until=30:file:{WORKTREES / 'archive-me'}", "sleep=1",
    "select-workspace=smoke-repo", "newtab", "until=prompt",
    pi_received(3), f"until=40:file:{TASKS_ENDED / 'received-3'}", "dump=ended-restored",
]


def check_tasks_ended(run) -> None:
    def read(name: str) -> str:
        file = TASKS_ENDED / name
        return file.read_text() if file.exists() else ""

    file = PI_OUT / "tasks.json"
    asked = json.loads(file.read_text()) if file.exists() else {}
    run.expect(len(asked.get("created", [])) == 2 and all("Started task" in c for c in asked["created"]),
               "the agent starts two tasks", asked.get("created"))
    finish = asked.get("finish", "")
    run.expect("Ready to land" in finish and "Impulse sends you a note here once the task is archived" in finish,
               "its Finish waits for the user, and says a note will follow", finish)
    landed = git(REPO_REMOTE, "log", "main", "--format=%h %s")
    run.expect("Change to land" in landed, "the user's Continue lands it", landed)

    received = [m["text"] for m in json.loads(read("tasks-received.json") or "{}").get("received", [])]
    if run.expect(len(received) == 3, "the agent gets three notes: landed, archived, brought back", received):
        run.expect(received[0].startswith("Note from Impulse (sent by the app, not typed by the user):")
                   and "The task land-me of smoke-repo" in received[0]
                   and "merged into origin/main as " in received[0] and "its branch land-me deleted" in received[0],
                   "the first says what it was merged into, and that its branch is gone", received[0])
        run.expect("The task archive-me of smoke-repo" in received[1] and "its branch archive-me kept" in received[1]
                   and "Archiving merges nothing" in received[1],
                   "one for a task archived by hand says nothing was merged", received[1])
        run.expect("brought the task archive-me back" in received[2], "Undo tells it the task is back", received[2])

    show = read("show.txt")
    run.expect("The task land-me was archived" in show and "merged into origin/main as " in show,
               "tasks show says what became of an archived task", show)
    try:
        answer = json.loads(read("show.json"))
    except json.JSONDecodeError:
        answer = {}
    run.expect(answer.get("state") == "archived" and answer.get("mergedInto") == "origin/main"
               and answer.get("branchDeleted") is True and answer.get("name") == "land-me",
               "by its folder's path too, as data", read("show.json"))
    run.expect("The task land-me was archived" in read("send.txt"),
               "a message to it is refused, saying the same", read("send.txt"))
    run.expect("no task named never-was" in read("never.txt"), "a name no task had is still unknown", read("never.txt"))
    file = REPO_ROOT / ".git" / "impulse" / "ended-tasks.json"
    ended = json.loads(file.read_text())["tasks"] if file.exists() else []
    run.expect([t["branch"] for t in ended] == ["land-me"], "a restored task isn't listed as archived", ended)


# ---------------------------------------------------------------------------
# Scratch: Scratch Workspace opens it (once), it closes beside others, Undo
# brings it back, and it's kept as a window's last workspace.


SCRATCH_ACTIONS = [
    "until=prompt", "dump=start",
    "scratch-workspace", "until=prompt", "dump=opened",
    "scratch-workspace", "sleep=1", "dump=again",
    "close-workspace", "sleep=1", "dump=closed",
    "reopen", "sleep=1", "dump=reopened",
    f"workspace={PROJECT}", "sleep=1", "close-workspace", "sleep=1", "dump=folder-closed",
    "close-workspace", "sleep=1", "dump=kept",
]


# ---------------------------------------------------------------------------
# The window's tools: an agent opens a folder as a workspace (in the
# background, then asked), lists the workspaces, reads the editor's
# selection, opens terminals (its command typed for the user, then run)
# and closes one, and closes workspaces (quietly its own idle one, then
# asked, kept and closed).


WINDOW_DIR = HOME / "mcp-window"
OTHER = HOME / "Code" / "other-project"

# One tool call per run of `impulse mcp`, so the calls happen in order:
# `{name}.json` gets the call's answer. `{earlier.key}` in the arguments is
# a value from an earlier answer's structured content.
MCP_TOOL = r"""
import json, os, re, subprocess, sys

folder, name, tool, arguments = sys.argv[1:5]

def earlier(match):
    with open(os.path.join(folder, match.group(1) + ".json")) as file:
        return str(json.load(file)["result"]["structuredContent"][match.group(2)])

arguments = re.sub(r"\{([\w-]+)\.(\w+)\}", earlier, arguments)
server = subprocess.Popen([os.environ.get("IMPULSE_CLI") or "impulse", "mcp"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

def send(message):
    server.stdin.write(json.dumps(message) + "\n")
    server.stdin.flush()

send({"jsonrpc": "2.0", "id": 1, "method": "initialize",
      "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                 "clientInfo": {"name": "smoke", "version": "1"}}})
send({"jsonrpc": "2.0", "method": "notifications/initialized"})
if tool == "tools/list":
    send({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
else:
    send({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
          "params": {"name": tool, "arguments": json.loads(arguments)}})
answer = {}
for line in server.stdout:
    message = json.loads(line)
    if message.get("id") == 2:
        answer = message
        break
server.stdin.close()
server.wait(timeout=10)
with open(os.path.join(folder, name + ".json.part"), "w") as file:
    json.dump(answer, file)
os.rename(os.path.join(folder, name + ".json.part"), os.path.join(folder, name + ".json"))
"""


def setup_window() -> None:
    write(WINDOW_DIR / "tool.py", MCP_TOOL)
    write(OTHER / "README.md", "# other-project\n\nA second project.\n")


def tool_call(name: str, tool: str, arguments: dict | None = None, background: bool = False) -> list[str]:
    """Actions that call `tool` through `impulse mcp` in the active terminal and
    wait for its answer (unless `background`: a dialog comes first)."""
    import shlex
    command = " ".join(shlex.quote(word) for word in [
        "python3", "-I", str(WINDOW_DIR / "tool.py"), str(WINDOW_DIR), name, tool, json.dumps(arguments or {})])
    if background:
        return ["until=20:prompt", f"run={command} &"]
    return ["until=20:prompt", f"run={command}", f"until=30:file:{WINDOW_DIR / (name + '.json')}"]


def answered(name: str) -> list[str]:
    return [f"until=60:file:{WINDOW_DIR / (name + '.json')}", "sleep=1"]


WINDOW_ACTIONS = [
    "until=prompt",
    *tool_call("tools", "tools/list"),
    *tool_call("folder", "open_file", {"path": str(OTHER)}),
    *tool_call("open", "open_workspace", {"path": str(OTHER)}), "sleep=1", "dump=opened",
    *tool_call("list", "list_workspaces"),
    "open=README.md", "edit=selected:select 1:1-1:8", "sleep=1", "select-terminal",
    *tool_call("editor", "get_editor_context"),
    *tool_call("typed", "open_terminal", {"command": "echo typed-by-agent"}), "sleep=2", "dump=typed",
    "setting=agent_terminal_commands=run",
    *tool_call("ran", "open_terminal", {"command": "echo ran-by-agent", "placement": "right"}),
    "sleep=3", "dump=ran",
    *tool_call("not-yours", "close_terminal", {"terminal": "00000000"}),
    *tool_call("close-terminal", "close_terminal", {"terminal": "{ran.terminal}"}), "sleep=1",
    "dump=terminal-closed",
    *tool_call("own", "close_workspace", {"workspace": "trailhead"}),
    *tool_call("quiet", "close_workspace", {"workspace": "other-project"}), "sleep=1", "dump=quiet-closed",
    "setting=agent_workspaces=ask",
    *tool_call("asked-open", "open_workspace", {"path": str(OTHER)}, background=True),
    "until=30:sheet", "dump=open-asks", "sheet-button=Open", *answered("asked-open"),
    *tool_call("kept", "close_workspace", {"workspace": "other-project"}, background=True),
    "until=30:sheet", "dump=close-asks", "sheet-button=Keep Open", *answered("kept"), "dump=kept",
    *tool_call("closed", "close_workspace", {"workspace": str(OTHER)}, background=True),
    "until=30:sheet", "sheet-button=Close Workspace", *answered("closed"), "dump=closed",
]


def check_window(run) -> None:
    def answer(name: str) -> dict:
        file = WINDOW_DIR / (name + ".json")
        return json.loads(file.read_text()).get("result", {}) if file.exists() else {}

    def text_of(result: dict) -> str:
        return " ".join(c.get("text", "") for c in result.get("content", []))

    def workspace(dump: dict, name: str) -> dict | None:
        return next((w for w in dump["workspaces"] if w["name"] == name), None)

    tools = {t["name"] for t in answer("tools").get("tools", [])}
    run.expect({"list_workspaces", "open_workspace", "close_workspace", "open_terminal", "close_terminal",
                "get_editor_context"} <= tools, "tools/list offers the window's tools", sorted(tools))
    folder = answer("folder")
    run.expect(folder.get("isError") is True and "open_workspace" in text_of(folder),
               "open_file refuses a folder and points to open_workspace", folder)

    opened = run.dump("opened")
    other = workspace(opened, "other-project")
    run.expect(other is not None and other["openedByAgent"] and not other["active"],
               "open_workspace adds the folder without showing it", other)
    run.expect(workspace(opened, "trailhead")["active"], "the window still shows trailhead", opened["workspaces"])
    run.expect(answer("open").get("structuredContent", {}).get("path") == str(OTHER),
               "open_workspace answers with the workspace", answer("open"))

    listed = answer("list").get("structuredContent", {}).get("workspaces", [])
    mine = next((w for w in listed if w["name"] == "trailhead"), {})
    theirs = next((w for w in listed if w["name"] == "other-project"), {})
    run.expect(mine.get("isCaller") and mine.get("isShown") and not theirs.get("isShown")
               and theirs.get("openedByAgent"), "list_workspaces marks the caller's, the shown and the opened",
               listed)

    context = answer("editor").get("structuredContent", {})
    current = context.get("current") or {}
    first_line = (HOME / "Code" / "trailhead" / "README.md").read_text().splitlines()[0]
    run.expect(current.get("path") == "README.md" and current.get("visible") is False,
               "get_editor_context gives the editor last looked at, not on screen", context)
    run.expect((current.get("selection") or {}).get("text") == first_line[:7],
               "get_editor_context gives the selection", current.get("selection"))
    run.expect(any(f["path"] == "README.md" for f in context.get("open", [])), "and the open files", context)

    typed = run.dump("typed")
    drafted = [s for s in surfaces(typed, "terminal") if s.get("openedBy")]
    run.expect(len(drafted) == 1 and drafted[0]["input"] == "echo typed-by-agent"
               and not any("typed-by-agent" in (b.get("command") or "") for b in drafted[0]["blocks"]),
               "open_terminal types the command for the user to run", drafted)
    run.expect(any(t["selected"] and t["workspace"] == "trailhead" and len(t["surfaces"]) == 1
                   and t["surfaces"][0].get("openedBy") is None for t in typed["tabs"]),
               "the new tab opens behind the caller's", typed["tabs"])
    run.expect(answer("typed").get("structuredContent", {}).get("typed") is True,
               "open_terminal says the command was typed", answer("typed"))

    ran = run.dump("ran")
    split = next((t for t in ran["tabs"] if t["selected"]), {})
    beside = [s for s in split.get("surfaces", []) if s.get("openedBy")]
    run.expect(len(split.get("surfaces", [])) == 2 and len(beside) == 1
               and any("ran-by-agent" in (b.get("command") or "") for b in beside[0]["blocks"]),
               "with agent_terminal_commands run, the split beside the caller runs it", split)
    run.expect(answer("not-yours").get("isError") is True, "close_terminal refuses a terminal it didn't open",
               answer("not-yours"))
    closed_terminal = run.dump("terminal-closed")
    left = next((t for t in closed_terminal["tabs"] if t["selected"]), {})
    run.expect(answer("close-terminal").get("isError") is False and len(left.get("surfaces", [])) == 1
               and len([s for s in surfaces(closed_terminal, "terminal") if s.get("openedBy")]) == 1,
               "close_terminal closes the terminal it opened, and only that", left)

    run.expect(answer("own").get("isError") is True and "running in" in text_of(answer("own")),
               "close_workspace refuses the caller's own workspace", answer("own"))
    quiet = run.dump("quiet-closed")
    run.expect(answer("quiet").get("isError") is False and workspace(quiet, "other-project") is None,
               "an idle workspace the agent opened closes without asking", answer("quiet"))
    run.expect(any("other-project" in m for m in toast_messages(quiet)), "with Undo", toast_messages(quiet))

    asks = run.dump("open-asks")
    sheet = json.dumps(asks.get("sheets"))
    run.expect("Open other-project?" in sheet and "wants to open" in sheet,
               "with agent_workspaces ask, opening asks, saying who wants it", asks.get("sheets"))
    run.expect(answer("asked-open").get("isError") is False, "and opens once allowed", answer("asked-open"))
    close_asks = json.dumps(run.dump("close-asks").get("sheets"))
    run.expect("Close other-project?" in close_asks, "closing asks", close_asks)
    run.expect(answer("kept").get("isError") is True and "kept other-project open" in text_of(answer("kept"))
               and workspace(run.dump("kept"), "other-project") is not None,
               "Keep Open answers the agent and leaves it open", answer("kept"))
    run.expect(answer("closed").get("isError") is False and workspace(run.dump("closed"), "other-project") is None,
               "Close Workspace closes it and answers", answer("closed"))


def check_scratch(run) -> None:
    def scratches(name: str) -> list[dict]:
        return [w for w in run.dump(name)["workspaces"] if w["kind"] == "scratch"]

    def scratch_tabs(name: str) -> int:
        return sum(1 for tab in run.dump(name)["tabs"] if tab["workspace"] == "Scratch")

    run.expect(scratches("start") == [], "the session starts without Scratch", scratches("start"))
    opened = scratches("opened")
    run.expect(len(opened) == 1 and opened[0]["active"], "Scratch Workspace adds Scratch and shows it", opened)
    run.expect(scratch_tabs("opened") == 1, "with a terminal in it", scratch_tabs("opened"))
    run.expect(len(scratches("again")) == 1 and scratch_tabs("again") == 1,
               "a second time shows the same Scratch", run.dump("again")["workspaces"])
    run.expect(scratches("closed") == [], "Scratch closes beside a folder", run.dump("closed")["workspaces"])
    run.expect(len(scratches("reopened")) == 1 and scratch_tabs("reopened") == 1,
               "Reopen brings Scratch back with its terminal", run.dump("reopened")["workspaces"])
    left = run.dump("folder-closed")["workspaces"]
    run.expect([w["kind"] for w in left] == ["scratch"], "closing the folder leaves Scratch", left)
    kept = run.dump("kept")["workspaces"]
    run.expect([w["kind"] for w in kept] == ["scratch"], "a window's last workspace stays", kept)


# ---------------------------------------------------------------------------
# Session restore: workspaces, tabs, a split, an editor and terminal output
# saved by one launch come back in the next.


SESSION_ACTIONS = [
    "until=prompt", "run=echo restore-marker-42", "until=blocks:1",
    "run=impulse split", "until=panes:2", "until=prompt",
    f"open={PROJECT / 'README.md'}", "until=editor",
    "toggle-repository=trailhead", "dump=collapsed",
    f"workspace={HOME / 'Code' / 'trail-ui'}", "sleep=2",
    "save-session", "sleep=1", "dump=before",
]


def check_session(run) -> None:
    before, after = run.dump("before"), run.dump("after", launch=2)

    def shape(dump: dict) -> list:
        return [(tab["workspace"], [(s["kind"], s.get("path")) for s in tab["surfaces"]]) for tab in dump["tabs"]]

    run.expect([w["root"] for w in after["workspaces"]] == [w["root"] for w in before["workspaces"]],
               "the same workspaces come back", [w["root"] for w in after["workspaces"]])
    run.expect(shape(after) == shape(before), "the same tabs, splits and files come back",
               {"before": shape(before), "after": shape(after)})
    restored = [t for t in surfaces(after, "terminal") if "restore-marker-42" in plain(t["transcript"])]
    run.expect(bool(restored), "terminal output comes back")

    def collapsed(dump: dict) -> list:
        return [w["name"] for w in dump["workspaces"] if w["collapsed"]]

    run.expect(collapsed(run.dump("collapsed")) == ["trailhead"], "the repository's header collapses it",
               collapsed(run.dump("collapsed")))
    run.expect(collapsed(after) == ["trailhead"], "a collapsed repository stays collapsed", collapsed(after))
    switched = run.dump("switched", launch=2)
    run.expect(collapsed(switched) == [], "switching to its workspace expands it", collapsed(switched))


# ---------------------------------------------------------------------------
# Non-interruptive multi-project agent UX: top-right toasts, concurrent inbox
# queueing, background task create/finish without workspace switching, 1-click
# inbox approve/land/decline, and agent_task_messages=always across repos and
# past the 5-message cap.

NON_INT = HOME / "non-interruptive"
NON_INT_OTHER = HOME / "Code" / "other-work"


def setup_non_interruptive() -> None:
    setup_tasks()
    setup_pi()
    write(PI_EXTENSIONS / "impulse.js", PI_EXTENSION_SOURCE.read_text())
    write(REPO_ROOT / ".git" / "impulse" / "project.toml", '[finish]\nland = "merge"\n')
    git(NON_INT_OTHER.parent, "init", "-q", "-b", "main", str(NON_INT_OTHER))
    write(NON_INT_OTHER / "README.md", "# other-work\n")
    make_demo.commit("Start", "maya", 1, cwd=NON_INT_OTHER)
    NON_INT.mkdir(parents=True, exist_ok=True)


NON_INTERRUPTIVE_ACTIONS = [
    "until=prompt", "trust-project-settings",
    # Start a stand-in Pi in smoke-repo so we can send cross-repo messages to it later.
    "run=pi inbox", f"until=40:file:{PI_OUT / 'inbox.json'}", "sleep=2",
    # Switch to a second project where the user is working.
    f"workspace={NON_INT_OTHER}", "until=20:prompt", "dump=start",
    # Submit TWO parallel create_task requests against smoke-repo while working in other-work.
    f"run=impulse tasks --repo {REPO_ROOT} new 'Task Alpha' > {NON_INT / 'alpha.txt'} 2>&1 & "
    f"impulse tasks --repo {REPO_ROOT} new 'Task Beta' > {NON_INT / 'beta.txt'} 2>&1 & "
    f"wait; touch {NON_INT / 'parallel-done'}",
    "until=30:pending-requests:2", "sleep=1", "dump=two-queued",
    # 1-click Approve Task Alpha (runs in background), Decline Task Beta.
    "request-approve=Task Alpha",
    "request-decline=Task Beta",
    f"until=60:file:{WORKTREES / 'task-alpha'}",
    f"until=60:file:{NON_INT / 'parallel-done'}", "sleep=2", "dump=after-triage",
    # Auto-create under trusted_projects: stays in other-work without stealing focus.
    "setting=agent_task_creation=trusted_projects",
    f"run=impulse tasks --repo {REPO_ROOT} new 'Auto Task' > {NON_INT / 'auto.txt'} 2>&1; touch {NON_INT / 'auto-done'}",
    f"until=60:file:{WORKTREES / 'auto-task'}",
    f"until=60:file:{NON_INT / 'auto-done'}", "sleep=2", "dump=after-auto",
    # Commit inside task-alpha without switching workspaces, then run finish_task from other-work.
    f"run=(echo 'background finish' >> {WORKTREES / 'task-alpha' / 'README.md'} && "
    f"git -C {WORKTREES / 'task-alpha'} commit -qam 'Background finish change' && "
    f"impulse tasks --repo {REPO_ROOT} finish task-alpha > {NON_INT / 'finish.txt'} 2>&1; "
    f"touch {NON_INT / 'finish-done'}) &",
    f"until=120:file:{NON_INT / 'finish-done'}", "sleep=1", "dump=finish-ready",
    # 1-click Land from the inbox in the background: other-work stays active throughout.
    "request-approve=finish_ready",
    f"until=120:no-file:{WORKTREES / 'task-alpha'}", "sleep=2", "dump=finish-landed",
    # agent_task_messages=always: deliver 6 cross-repo messages in one turn with zero popups.
    "setting=agent_task_messages=always",
    f"run=for i in 1 2 3 4 5 6; do "
    f"impulse tasks --repo {REPO_ROOT} send --main --wait --timeout 60 \"Always msg $i\" "
    f"> {NON_INT / 'msg-'}$i.txt 2>&1 || exit 1; done; touch {NON_INT / 'msgs-done'}",
    f"until=120:file:{NON_INT / 'msgs-done'}", "sleep=1", "dump=after-always",
]


def check_non_interruptive(run) -> None:
    def active_name(dump_name: str) -> str | None:
        return next((w["name"] for w in run.dump(dump_name).get("workspaces", []) if w.get("active")), None)

    def read(name: str) -> str:
        file = NON_INT / name
        return file.read_text() if file.exists() else ""

    start = run.dump("start")
    run.expect(start.get("toastPosition") == "top_right",
               "default toast_position is top_right", start.get("toastPosition"))
    run.expect(start.get("agentRequestPrompts") == "inbox",
               "default agent_request_prompts is inbox", start.get("agentRequestPrompts"))

    queued = run.dump("two-queued")
    run.expect(queued.get("sheets") == [],
               "parallel create_task requests open no modal dialogs", queued.get("sheets"))
    run.expect(active_name("two-queued") == "other-work",
               "user stays in other-work while requests queue", queued.get("workspaces"))
    titles = [r.get("title", "") for r in queued.get("pendingRequests", [])]
    run.expect(any("Task Alpha" in t for t in titles) and any("Task Beta" in t for t in titles),
               "both parallel create_task requests queue simultaneously", titles)

    after_triage = run.dump("after-triage")
    run.expect(active_name("after-triage") == "other-work",
               "1-click Approve keeps user in other-work", after_triage.get("workspaces"))
    run.expect("Started task task-alpha" in read("alpha.txt")
               and any(w["name"] == "task-alpha" for w in after_triage.get("workspaces", [])),
               "1-click approved Task Alpha is created in background",
               (read("alpha.txt"), after_triage.get("workspaces")))
    run.expect("declined" in read("beta.txt").lower() and not (WORKTREES / "task-beta").exists(),
               "declined Task Beta is not created", read("beta.txt"))

    run.expect(active_name("after-auto") == "other-work",
               "trusted_projects auto-create keeps user in other-work", run.dump("after-auto").get("workspaces"))
    run.expect("Started task auto-task" in read("auto.txt") and (WORKTREES / "auto-task").exists(),
               "trusted_projects creates Auto Task in background", read("auto.txt"))

    finish_ready = run.dump("finish-ready")
    run.expect(active_name("finish-ready") == "other-work",
               "background Finish with check script keeps user in other-work", finish_ready.get("workspaces"))
    run.expect(finish_ready.get("sheets") == [],
               "background Finish opens no modal dialogs", finish_ready.get("sheets"))
    run.expect("Ready to land" in read("finish.txt"),
               "background Finish runs through checks and stops at Land", read("finish.txt"))
    run.expect(any(r.get("kind") == "finish_ready" and r.get("task") == "task-alpha" and r.get("canApprove")
                   for r in finish_ready.get("pendingRequests", [])),
               "Finish-ready item appears in pendingRequests with 1-click Land", finish_ready.get("pendingRequests"))

    run.expect(active_name("finish-landed") == "other-work",
               "1-click Land in background keeps user in other-work", run.dump("finish-landed").get("workspaces"))
    landed = git(REPO_REMOTE, "log", "main", "--format=%s")
    run.expect("Background finish change" in landed and not (WORKTREES / "task-alpha").exists(),
               "1-click Land merges and cleans up task-alpha", landed)

    after_always = run.dump("after-always")
    run.expect(after_always.get("sheets") == [] and after_always.get("pendingRequests") == [],
               "agent_task_messages=always delivers 6 cross-repo messages with zero popups",
               (after_always.get("sheets"), after_always.get("pendingRequests")))
    for i in range(1, 7):
        run.expect("answered" in read(f"msg-{i}.txt"),
                   f"cross-repo Always message {i} answered without asking", read(f"msg-{i}.txt"))


# ---------------------------------------------------------------------------
# Agent Activity: one view per window over whichever workspace is on show, the
# titlebar's menu over the same rows, pinning, going to a blocked agent's
# terminal to answer it, approving a request, and Clear, which holds after a
# restart.

ANSWER = HOME / "mcp" / "answer.txt"
ACTIVITY_MESSAGE = "Please add thumbUrl to the photo payload."


def setup_agent_activity() -> None:
    now = int(time.time())

    def saved(number: int, name: str, body: str) -> dict:
        return {"id": f"smoke-{number}", "senderRoot": str(PROJECT), "senderLabel": "trailhead (Claude Code)",
                "targetFolder": str(make_demo.WORKTREES / name), "targetName": name, "targetIsMain": False,
                "agent": "Claude Code", "body": body, "reply": {"text": f"Answer {number}.", "ended": "finished"},
                "sent": now - 3600 * number, "answered": now - 3600 * number + 60}

    write(PROJECT / ".git" / "impulse" / "replies.json", json.dumps({"replies": [
        saved(1, "add-trail-photos", "Which shape does the photos endpoint return?"),
        saved(2, "fix-elevation", "Does the fallback change the signature?")]}))


ACTIVITY_ACTIONS = [
    # The titlebar's button opens it, and closes it again.
    "until=prompt", "sleep=1", "click=activity-button", "sleep=1", "dump=idle", "click=activity-button", "sleep=1",
    "dump=clicked-away",
    # A subagent tree here, a blocked agent and a finished one beside it.
    "run=claude subagents", "until=30:file:~/mcp/subagents-ready",
    "select-workspace=add-trail-photos", "until=prompt", "run=claude done",
    "select-workspace=fix-elevation", "until=prompt", "run=codex asks", "until=30:agent:needsInput",
    "select-workspace=trailhead", "newtab", "until=prompt", "sleep=1", "dump=before",
    # The menu, then the view: the same rows and counts.
    "agents-menu", "until=10:activity:npm test", "dump=menu", "key=escape", "sleep=1", "dump=menu-closed",
    "command=agent_activity", "until=10:activity:npm test", "sleep=1", "dump=full",
    # A request that comes while it's listed raises no toast.
    "command=agent_activity", "sleep=1",
    f"run=(sleep 3; impulse tasks send add-trail-photos '{ACTIVITY_MESSAGE}' > ~/mcp/sent.txt 2>&1) &",
    "command=agent_activity", "until=20:pending-requests:1", "sleep=1", "dump=requested",
    "activity-select=add-trail-photos", "sleep=1", "dump=request-selected", "key=a", "until=20:no-pending-requests",
    "sleep=1", "dump=approved",
    # Another workspace shows its own content; the view there is the same one.
    "activity-select=npm test", "sleep=1", "select-workspace=add-trail-photos", "sleep=1", "dump=other-workspace",
    "command=agent_activity", "sleep=1", "dump=other-open", "command=agent_activity", "sleep=1",
    "select-workspace=trailhead", "sleep=1",
    # Pinned beside the terminal, reached from another workspace, unpinned.
    "command=agent_activity", "sleep=1", "activity-pin=split", "sleep=1", "dump=pinned",
    "select-workspace=add-trail-photos", "sleep=1", "command=agent_activity", "sleep=1", "dump=pinned-reached",
    "activity-unpin", "sleep=1", "dump=unpinned",
]


ANSWER_ACTIONS = [
    "until=prompt", "select-workspace=fix-elevation", "until=prompt", "run=codex asks", "until=30:agent:needsInput",
    # Answer in the menu goes straight to its terminal.
    "select-workspace=trailhead", "agents-menu", "until=10:activity:npm test", "activity-select=npm test", "sleep=1",
    "key=a", "sleep=1", "dump=menu-answer",
    "select-workspace=trailhead", "command=agent_activity", "until=10:activity:npm test",
    # The composer keeps what's written for a blocked agent.
    "activity-select=npm test", "key=m", "sleep=1", "key=1",
    "key=cmd-enter" if sys.platform == "darwin" else "key=ctrl-enter", "sleep=2", "dump=refused",
    "key=escape", "sleep=1",
    # So does Answer in the view; the next key is the agent's.
    "activity-select=npm test", "sleep=1", "dump=question", "key=a", "sleep=1", "dump=answering", "key=1",
    f"until=20:file:{ANSWER}", "sleep=2",
    "select-workspace=trailhead", "command=agent_activity", "until=10:activity:All 12 trail tests",
    "activity-select=All 12 trail tests", "sleep=1", "dump=answered",
    # Clear hides what's finished.
    "activity-select=photos endpoint", "sleep=1", "key=x", "sleep=1", "dump=cleared",
    "key=z", "sleep=1", "dump=shown-again",
    # An agent still reads the reply.
    "command=agent_activity", "sleep=1",
    "run=impulse tasks reply add-trail-photos > ~/mcp/reply.txt 2>&1; touch ~/mcp/replied",
    "until=20:file:~/mcp/replied",
    # A reply in Markdown, then its agent at work on the next turn.
    "run=claude explains", "until=30:agent:done", "command=agent_activity", "until=10:activity:How the cache works",
    "activity-select=How the cache works", "sleep=1", "dump=formatted",
    "key=right", "key=end", "sleep=1", "dump=scrolled", "key=home", "sleep=1", "dump=top", "key=left", "command=agent_activity", "sleep=1", "key=1",
    "until=20:agent:working", "command=agent_activity", "sleep=1", "activity-select=Working", "sleep=1", "dump=next-turn",
]


def activity(run, name: str, launch: int = 1) -> dict:
    return run.dump(name, launch=launch).get("agentActivity") or {"rows": [], "placement": None, "shown": {}}


def activity_rows(state: dict, text: str = "") -> list[dict]:
    return [row for row in state["rows"] if text in row["says"]]


def check_agent_activity(run) -> None:
    view, listed = functools.partial(activity, run), activity_rows

    def says(state: dict) -> list[str]:
        return [row["says"] for row in state["rows"]]

    def active(name: str) -> str | None:
        return next((w["name"] for w in run.dump(name)["workspaces"] if w["active"]), None)

    def tools(dump: dict) -> list[str]:
        return [s["title"] for s in surfaces(dump, "tool")]

    idle = run.dump("idle")
    run.expect(idle.get("agentCounts") in ("", None), "nothing is counted while nothing runs", idle.get("agentCounts"))

    run.expect(view("idle")["placement"] == "full", "the titlebar's button opens the view", view("idle")["placement"])
    away = run.dump("clicked-away")
    run.expect(away["agentActivity"] is None and away["terminalFocused"],
               "another click closes it, with the keyboard back in the terminal", (away["agentActivity"], away["terminalFocused"]))

    before, menu, full = run.dump("before"), view("menu"), view("full")
    run.expect(before["agentActivity"] is None, "opening the view leaves nothing behind once it's closed")
    run.expect(menu["placement"] == "menu" and full["placement"] == "full", "the menu and the view open",
               (menu["placement"], full["placement"]))
    run.expect(menu["counts"] == full["counts"] == before["agentCounts"] == "1 needs you · 1 finished · 1 working",
               "the titlebar, the menu and the view count the same", (menu["counts"], full["counts"], before["agentCounts"]))
    run.expect(run.dump("menu-closed")["agentActivity"] is None, "Esc closes the menu")
    agents = [t for t in says(full) if "message" not in t.lower()]
    menu_rows = says(menu)
    run.expect(bool(menu_rows) and all(any(m.split(",")[0] == f.split(",")[0] for f in agents) for m in menu_rows),
               "the menu's rows are the view's", (menu_rows, agents))
    run.expect(len(listed(full, "npm test")) == 1 and listed(full, "npm test")[0]["needsYou"],
               "the blocked agent says what it asks, once", says(full))
    run.expect(full["focused"], "opening the view puts the keyboard in its list", full)

    requested = run.dump("requested")
    run.expect(len(requested["pendingRequests"]) == 1 and view("requested")["counts"].startswith("2 need you"),
               "a request counts as needing the user", (requested["pendingRequests"], view("requested")["counts"]))
    asked = activity_rows(view("requested"), ACTIVITY_MESSAGE)
    run.expect(any(row["needsYou"] for row in asked), "the request's row says the message", says(view("requested")))
    run.expect(not [t for t in requested["toasts"] if "add-trail-photos" in json.dumps(t)],
               "no toast for a request the view is showing", requested["toasts"])
    run.expect(requested["sheets"] == [], "nor a dialog", requested["sheets"])
    approved = run.dump("approved")
    run.expect(approved["pendingRequests"] == [], "A approves the selected request", approved["pendingRequests"])

    other = run.dump("other-workspace")
    run.expect(active("other-workspace") == "add-trail-photos" and other["agentActivity"] is None,
               "switching workspace shows that workspace", active("other-workspace"))
    selected = [row["says"] for row in view("other-open")["rows"] if row["selected"]]
    run.expect(len(selected) == 1 and "npm test" in selected[0], "the view opened there keeps its selection", selected)
    run.expect(tools(run.dump("other-open")).count("Agent Activity") == 0, "without a tab of its own")

    run.expect(view("pinned")["placement"] == "pinned" and tools(run.dump("pinned")).count("Agent Activity") == 1,
               "it's pinned in a split", tools(run.dump("pinned")))
    reached = run.dump("pinned-reached")
    run.expect(active("pinned-reached") == "trailhead" and tools(reached).count("Agent Activity") == 1
               and view("pinned-reached")["placement"] == "pinned",
               "opening it elsewhere goes to the pinned one", (active("pinned-reached"), tools(reached)))
    run.expect(tools(run.dump("unpinned")).count("Agent Activity") == 0 and view("unpinned")["placement"] == "full",
               "unpinning puts it back over the content", (tools(run.dump("unpinned")), view("unpinned")["placement"]))


MENU_ACTIONS = [
    "until=prompt", "run=claude done", "until=20:agent:done", "sleep=1",
    "click=agents-button", "sleep=1", "dump=open", "click=agents-button", "sleep=1", "dump=closed",
    "click=agents-button", "sleep=1",
]


def check_agents_menu(run) -> None:
    place = run.dump("open").get("agentsMenu") or {}
    if not run.expect(bool(place.get("menu")), "a click on the Agents button opens its menu", place):
        return
    # Each as left, top, right, bottom in the window. The menu is measured
    # inside its border.
    button, menu, area = place["button"], place["menu"], place["area"]
    run.expect(abs(menu[2] - button[2]) <= 1.5 and 0 < menu[1] - button[3] <= 6,
               "the menu hangs from its button, their right edges in line", place)
    run.expect(area[0] <= menu[0] and menu[2] <= area[2] and menu[3] <= area[3],
               "whole in what the window shows", place)
    if place["ownFrame"]:
        run.expect(area[0] > 0 and area[1] > 0, "in a window with a shadow around its frame", place)
    run.expect(run.dump("closed").get("agentsMenu") is None, "another click closes it", run.dump("closed").get("agentsMenu"))


def check_agent_answer(run) -> None:
    view, listed = functools.partial(activity, run), activity_rows

    def says(state: dict) -> list[str]:
        return [row["says"] for row in state["rows"]]

    refused = view("refused")
    run.expect(refused.get("refused") and refused.get("writing"), "a message to a blocked agent isn't sent", refused)
    run.expect(bool(listed(refused, "npm test")), "which goes on waiting", says(refused))
    question = view("question")["shown"].get("says")
    run.expect(question == "Question: Bash: npm test -- trails", "the detail says what the agent asks", question)
    for name, where in (("menu-answer", "the menu"), ("answering", "the view")):
        dump = run.dump(name)
        active = next((w["name"] for w in dump["workspaces"] if w["active"]), None)
        run.expect(active == "fix-elevation" and dump["agentActivity"] is None and dump["terminalFocused"],
                   f"Answer in {where} goes to the agent's terminal, with the keyboard there",
                   (active, dump["agentActivity"], dump["terminalFocused"]))
    answer = ANSWER.read_text() if ANSWER.exists() else None
    run.expect(answer == "1", "where the next key answers it, and none before it did", answer)
    run.expect(not listed(view("answered"), "npm test -- trails"), "and it's no longer blocked", says(view("answered")))
    last = view("answered")["shown"].get("says")
    run.expect(last == "Last message: All 12 trail tests pass.", "the detail then says its last message", last)

    run.expect(not listed(view("cleared"), "photos endpoint") and view("cleared")["hiddenMessages"] >= 2,
               "Clear hides the finished messages", (says(view("cleared")), view("cleared").get("hiddenMessages")))
    run.expect(bool(listed(view("shown-again"), "photos endpoint")), "Z shows them again", says(view("shown-again")))
    replies = json.loads((PROJECT / ".git" / "impulse" / "replies.json").read_text())["replies"]
    run.expect({"smoke-1", "smoke-2"} <= {r["id"] for r in replies}, "Clear deletes no reply", replies)
    reply = HOME / "mcp" / "reply.txt"
    run.expect(reply.exists() and "Answer 1." in reply.read_text(), "an agent still reads a cleared reply",
               reply.read_text() if reply.exists() else None)
    shown = view("formatted")["shown"]
    run.expect(shown["formatted"] == [["heading", "paragraph", "list", "code", "table", "quote", "list",
                                       "paragraph", "paragraph", "picture", "rule", "paragraph"]],
               "a reply's Markdown is formatted, its HTML as text", shown["formatted"])
    rows = says(view("formatted"))
    run.expect(any("Finished: How the cache works Each forecast is kept for ten minutes, by trailId, in src/forecast.ts." in r
                   for r in rows), "its row has the words without the Markdown", rows)
    ends = [view(name)["shown"]["scrolled"] for name in ("scrolled", "top")]
    run.expect(ends[0] > 0 and ends[1] == 0, "End and Home scroll it", ends)
    said = view("next-turn")["shown"].get("says") or ""
    run.expect(said.startswith("Previous message: ## How the cache works"),
               "at work on the next turn, the agent's reply is headed as the one before", said[:60])
    after = view("after", launch=2)
    run.expect(not listed(after, "photos endpoint") and after.get("hiddenMessages", 0) >= 2,
               "what was cleared stays hidden after a restart", (says(after), after.get("hiddenMessages")))


# ---------------------------------------------------------------------------

SCENARIOS = [
    {"name": "editor", "about": "editing, saving, reloading and refusing files",
     "session": ONE, "setup": setup_editor, "actions": EDITOR_ACTIONS, "check": check_editor},
    {"name": "editor-preview", "about": "the Markdown preview: selecting, links, Run, and edits beside it",
     "session": ONE, "setup": setup_preview, "actions": PREVIEW_ACTIONS, "check": check_preview},
    terminal_scenario("zsh", "/bin/zsh", cli=True),
    terminal_scenario("bash", "/bin/bash"),
    terminal_scenario("fish", "/opt/homebrew/bin/fish"),
    {"name": "shell-exit", "about": "a shell that ends closes its pane, whatever its status, and then its tab",
     "session": ONE, "actions": EXIT_ACTIONS, "check": check_exit},
    {"name": "in-view", "about": "resizing, output cleared, the tab strip, and the keyboard while a dialog is open",
     "session": ONE, "setup": setup_in_view, "settings": {"workspace_trust": True}, "actions": IN_VIEW_ACTIONS,
     "check": check_in_view},
    {"name": "fish-check", "about": "commands fish can't parse stay in the bar: Run with bash, drafts, "
                                    "start commands",
     "session": ONE, "setup": setup_fish, "shell": "/opt/homebrew/bin/fish", "actions": FISH_ACTIONS, "check": check_fish_check},
    {"name": "images", "about": "a PNG by the kitty graphics protocol, placed and by placeholders, then cleared",
     "session": ONE, "setup": setup_images, "actions": IMAGE_ACTIONS, "check": check_images},
    {"name": "scratch", "about": "Scratch Workspace, closing Scratch and bringing it back",
     "session": ONE, "actions": SCRATCH_ACTIONS, "check": check_scratch},
    {"name": "agents", "about": "agent states from hooks, subagents, checkpoints, review last turn, impulse tasks",
     "session": ONE, "actions": AGENT_ACTIONS, "check": check_agents},
    {"name": "lsp", "about": "server install, the trust question, TypeScript features, restricted folders",
     "session": ONE, "setup": setup_lsp, "settings": {"workspace_trust": True}, "lsp": True,
     "actions": LSP_ACTIONS, "check": check_lsp, "timeout": 420},
    {"name": "tasks", "about": "new task, Finish Task (merge), archive and Undo, nested repositories",
     "session": folder_session(REPO_ROOT), "setup": setup_tasks, "actions": TASK_ACTIONS, "check": check_tasks,
     "timeout": 360},
    {"name": "agent-integration", "about": "Agent Integration installs the MCP server for Codex and Claude Code",
     "session": ONE, "actions": AGENT_INTEGRATION_ACTIONS,
     "check": check_agent_integration},
    {"name": "opencode", "about": "Agent Integration replaces opencode 1's plugin and MCP entry with opencode 2's "
                                  "plugin folder, which drives states, the summary, notes, the merge question, "
                                  "shells' pane, Impulse's tools and resume",
     "session": ONE, "setup": setup_opencode, "actions": OPENCODE_ACTIONS, "check": check_opencode},
    {"name": "pi", "about": "Agent Integration replaces an older Pi extension; the extension drives states, the "
                            "folder's trust, the summary, notes, the merge question, an error, Impulse's tools, "
                            "nested Pis and resume",
     "session": ONE, "setup": setup_pi,
     "actions": PI_ACTIONS, "check": check_pi},
    {"name": "omp", "about": "Agent Integration puts the extension in Oh My Pi's folder over an older one; omp's "
                             "events drive states (an approval, Esc), its task tool's subagent is followed as one, "
                             "the summary, notes, the merge question, Impulse's tools, nested omps and resume",
     "session": ONE, "setup": setup_omp, "actions": OMP_ACTIONS, "check": check_omp},
    {"name": "agy", "about": "Agent Integration replaces older Antigravity hooks and adds its MCP server; the hooks "
                             "drive states (Esc, an error), the summary, an edit's note at the next model call, the "
                             "merge question, a subagent's own conversation, a message by its Stop hook, resume, "
                             "and Remove",
     "session": ONE, "setup": setup_agy, "settings": {"agent_request_prompts": "modal"},
     "actions": AGY_ACTIONS, "check": check_agy},
    {"name": "omp-messages", "about": "impulse tasks send to a stand-in Oh My Pi: delivered through its extension's "
                                      "inbox as a prompt, and its answer comes back as the reply",
     "session": ONE, "setup": setup_omp_messages, "settings": {"agent_request_prompts": "modal"},
     "actions": OMP_MESSAGE_ACTIONS, "check": check_omp_messages},
    {"name": "messages", "about": "impulse tasks send to a stand-in Pi in the main checkout: asked first, "
                                  "delivered through its extension's inbox (once again after Pi can't take it), "
                                  "the reply, tasks reply and tasks wait --main; then a stand-in opencode beside "
                                  "it, picked with --pane, through its plugin; two messages at once, asked about "
                                  "in turn; tasks wait across repositories",
     "session": ONE, "setup": setup_messages, "settings": {"agent_request_prompts": "modal"},
     "actions": MESSAGE_ACTIONS, "check": check_messages},
    {"name": "pi-startup", "about": "Pi started with its brief and held by an extension's question at start-up: "
                                    "needs input, and a message waits for the brief",
     "session": ONE, "setup": setup_messages, "settings": {"agent_request_prompts": "modal"},
     "actions": PI_STARTUP_ACTIONS, "check": check_pi_startup},
    {"name": "mcp", "about": "impulse mcp: initialize, tools/list, list_tasks, create_task through the inbox and New Task sheet, "
                             "an agent finishing its own task in the background",
     "session": folder_session(REPO_ROOT), "setup": setup_mcp, "actions": MCP_ACTIONS, "check": check_mcp,
     "timeout": 360},
    {"name": "tasks-ended", "about": "an agent that starts tasks and asks to finish one gets a note once the user "
                                     "has landed or archived them, or brought one back; tasks show on an archived task",
     "session": folder_session(REPO_ROOT), "setup": setup_tasks_ended, "actions": TASKS_ENDED_ACTIONS,
     "check": check_tasks_ended, "timeout": 480},
    {"name": "mcp-window", "about": "the window's tools: open_workspace (in the background, then asked), "
                                    "list_workspaces, get_editor_context, open_terminal typed and run, "
                                    "close_terminal, close_workspace quietly, kept and closed",
     "session": ONE, "setup": setup_window, "settings": {"agent_request_prompts": "modal"},
     "actions": WINDOW_ACTIONS, "check": check_window},
    {"name": "non-interruptive-agents",
     "about": "top-right toasts, concurrent inbox queueing, background create/finish without workspace switching, "
              "1-click approve/land/decline, and agent_task_messages=always across repos and past 5 turns",
     "session": folder_session(REPO_ROOT), "setup": setup_non_interruptive,
     "actions": NON_INTERRUPTIVE_ACTIONS, "check": check_non_interruptive, "timeout": 420},
    {"name": "agent-activity", "about": "Agent Activity and the titlebar's menu: shared rows and counts, one view per "
                                        "window, pinning, approving a request without a toast over it",
     "session": THREE, "setup": setup_agent_activity, "actions": ACTIVITY_ACTIONS,
     "check": check_agent_activity, "timeout": 300},
    {"name": "agents-menu", "about": "the Agents menu hangs from its button, also where Impulse draws the window's frame",
     "session": ONE, "own_frame": True, "actions": MENU_ACTIONS, "check": check_agents_menu},
    {"name": "agent-activity-answer", "about": "Agent Activity: no message into a question, Answer goes to the "
                                               "agent's terminal, and Clear, which holds after a restart",
     "session": THREE, "persist": True, "setup": setup_agent_activity, "actions": ANSWER_ACTIONS,
     "relaunch": ["sleep=3", "command=agent_activity", "sleep=2", "dump=after"],
     "check": check_agent_answer, "timeout": 300},
    {"name": "session", "about": "workspaces, tabs, splits, editors and output survive a relaunch",
     "session": ONE, "persist": True, "actions": SESSION_ACTIONS, "relaunch": ["sleep=4", "dump=after", "select-workspace=trailhead", "dump=switched"],
     "check": check_session},
]
