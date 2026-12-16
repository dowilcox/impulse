#!/usr/bin/env bash
# Times the app's frames in its headless snapshot mode, in a throwaway home,
# so your settings, session and running Impulse are left alone.
#
#   scripts/frames.sh <folder> <action> [<action>…]
#
# The folder opens as the workspace; the actions are the snapshot mode's
# (impulse-app/src/debug_snapshot.rs), `frames=<label>:<kind>[:<count>]`
# among them (`time_frames`: chrome, spinner, scroll, drag, hover, terminal,
# caret, typing, edit, wrap, run <command>).
# For example, a Markdown preview opened, scrolled and selected in:
#
#   scripts/frames.sh docs preview=agents.md sleep=1 \
#     'frames=open:run toggle_markdown_preview' frames=scroll:scroll frames=drag:drag:5
#
# Build it optimized first; a debug build's times say little:
#
#   cargo build --profile dev-app -p impulse-app --features impulse-app/snapshot
#
# IMPULSE_SNAPSHOT_APP names another binary.
set -euo pipefail

if [ $# -lt 2 ]; then
  sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
fi
repo=$(cd "$(dirname "$0")/.." && pwd)
app=${IMPULSE_SNAPSHOT_APP:-${CARGO_TARGET_DIR:-$repo/target}/dev-app/impulse-app}
folder=$(cd "$1" && pwd)
shift
# Under /tmp: a socket's path has to be short.
work=$(mktemp -d /tmp/impulse-frames.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home" "$work/out"
mkdir -m 700 "$work/run"
# A JSON list, as an action may hold commas.
python3 -c 'import json, sys; print(json.dumps(sys.argv[1:]))' "$@" >"$work/actions.json"
env -i HOME="$work/home" USER=impulse-frames SHELL="${FRAMES_SHELL:-/bin/zsh}" \
  PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="$work" DISPLAY="${DISPLAY:-}" \
  XDG_CONFIG_HOME="$work/home/.config" XDG_DATA_HOME="$work/home/.local/share" \
  XDG_CACHE_HOME="$work/home/.cache" XDG_STATE_HOME="$work/home/.local/state" \
  XDG_RUNTIME_DIR="$work/run" RUST_LOG="${RUST_LOG:-warn}" \
  "$app" --impulse-snapshot "$work/out" --impulse-snapshot-no-lsp \
  --impulse-snapshot-delay 2 --impulse-snapshot-size "${FRAMES_SIZE:-1440x900}" \
  --cwd "$folder" --impulse-snapshot-actions-file "$work/actions.json"
