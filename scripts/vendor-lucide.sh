#!/usr/bin/env bash
# Vendor the Lucide icon subset used by Impulse's chrome.
#
# Downloads the pinned lucide-static release from the npm registry, checks it
# against its pinned checksum, and copies the icons listed below into
# vendor/lucide/, which the app reads at run time (impulse-app/src/resources.rs)
# and the packages copy. Lucide is ISC-licensed; the license is vendored alongside the
# icons.
#
# Usage: ./scripts/vendor-lucide.sh            (add names to ICONS below first)
set -euo pipefail

VERSION="1.52.0"
# SHA256 of the lucide-static npm tarball (checked against the registry's
# sha512 integrity). To update: download the new tarball, compare it with
# `npm view lucide-static@<version> dist.integrity`, then `shasum -a 256` it.
SHA256="4d2aa079171e4eba4c704844b8b0c9edb6e4cfb2fb8bd86f7b14353994f04a87"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT}/vendor/lucide"

ICONS=(
  archive arrow-down arrow-up arrow-up-down bell bell-dot bookmark bot check
  chevron-down chevron-left chevron-right chevron-up chevrons-down-up chevrons-up-down
  circle circle-alert circle-check circle-dot circle-stop circle-x clipboard clock code
  columns-2 command copy corner-down-left ellipsis external-link eye eye-off file
  file-code file-diff file-plus files filter folder folder-git-2 folder-open folder-plus
  folder-tree git-branch git-branch-plus git-commit-horizontal git-compare git-fork
  git-graph git-merge git-pull-request globe history inbox info keyboard layers list
  list-filter list-tree loader-circle maximize-2 message-square minimize-2 minus
  package panel-bottom panel-left panel-right pencil pin pin-off play plug plus
  refresh-cw rotate-ccw rows-2 search settings sliders-horizontal square-terminal tag
  terminal trash-2 triangle-alert undo-2 upload user x zap
  space list-collapse wrap-text message-square-plus square-check square menu
  shield-alert shield-check flag palette repeat-2 split
)

WORK_DIR=$(mktemp -d)
trap 'rm -rf "$WORK_DIR"' EXIT

curl -fsSL "https://registry.npmjs.org/lucide-static/-/lucide-static-${VERSION}.tgz" \
  -o "${WORK_DIR}/lucide.tgz"
echo "${SHA256}  ${WORK_DIR}/lucide.tgz" | shasum -a 256 -c - >/dev/null || {
  echo "ERROR: lucide-static download checksum verification failed!" >&2
  exit 1
}
tar -xzf "${WORK_DIR}/lucide.tgz" -C "${WORK_DIR}"

mkdir -p "${OUT_DIR}/icons"
cp "${WORK_DIR}/package/LICENSE" "${OUT_DIR}/LICENSE"
echo "${VERSION}" > "${OUT_DIR}/VERSION"

for name in "${ICONS[@]}"; do
  cp "${WORK_DIR}/package/icons/${name}.svg" "${OUT_DIR}/icons/${name}.svg" \
    || { echo "missing icon: ${name}" >&2; exit 1; }
done

echo "Vendored ${#ICONS[@]} Lucide icons (v${VERSION}) -> ${OUT_DIR}"
