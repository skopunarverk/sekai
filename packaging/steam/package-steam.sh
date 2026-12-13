#!/usr/bin/env bash
# Assembles a DRM-free, AGPL-3.0 SteamPipe depot directory for Sekai on Linux or macOS.
#
# Formal public releases MUST be built cleanly without --allow-dirty or a prebuilt binary path
# so SOURCE-OFFER.txt and the compiled binary match the exact committed, publicly pushed commit.
#
# Usage:
#   ./packaging/steam/package-steam.sh linux
#   ./packaging/steam/package-steam.sh macos
#   ./packaging/steam/package-steam.sh --allow-dirty linux [/path/to/prebuilt/sekai]

set -euo pipefail

ALLOW_DIRTY=0
POSITIONAL=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --allow-dirty)
      ALLOW_DIRTY=1
      shift
      ;;
    -h|--help)
      echo "Usage: $0 [--allow-dirty] <linux|macos> [prebuilt_binary_path]"
      exit 0
      ;;
    *)
      POSITIONAL+=("$1")
      shift
      ;;
  esac
done

PLATFORM="${POSITIONAL[0]:-linux}"
BINARY_PATH="${POSITIONAL[1]:-}"

case "${PLATFORM}" in
  linux|macos) ;;
  *)
    echo "ERROR: unsupported platform '${PLATFORM}' (expected 'linux' or 'macos')" >&2
    exit 1
    ;;
esac

if [[ -n "${BINARY_PATH}" && "${ALLOW_DIRTY}" -ne 1 ]]; then
  echo "ERROR: passing a prebuilt binary path requires --allow-dirty. Formal AGPL-3.0 releases must perform a fresh locked build from a clean committed tree so the binary matches SOURCE-OFFER.txt." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
cd "${REPO_ROOT}"

# Reject symlinks anywhere along the staging path.
for ancestor in "${REPO_ROOT}/dist" "${REPO_ROOT}/dist/steam" "${REPO_ROOT}/dist/steam/content" "${REPO_ROOT}/dist/steam/content/${PLATFORM}"; do
  if [[ -L "${ancestor}" ]]; then
    echo "ERROR: refusing to stage through symlink: ${ancestor}" >&2
    exit 1
  fi
done

PKG_VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n 1)"
if [[ -z "${PKG_VERSION}" ]]; then
  echo "ERROR: could not parse package version from Cargo.toml" >&2
  exit 1
fi

GIT_SHA="$(git rev-parse HEAD)"
if [[ -z "${GIT_SHA}" ]]; then
  echo "ERROR: git rev-parse HEAD failed" >&2
  exit 1
fi

GIT_STATUS="$(git status --porcelain --untracked-files=all)"
IS_DIRTY=0
if [[ -n "${GIT_STATUS}" ]]; then
  IS_DIRTY=1
  if [[ "${ALLOW_DIRTY}" -ne 1 ]]; then
    echo "ERROR: working tree has uncommitted or untracked files. Formal AGPL-3.0 releases must be staged from a clean, committed, pushed commit (pass --allow-dirty for local preview only)." >&2
    exit 1
  fi
fi

IS_PREVIEW=0
if [[ "${IS_DIRTY}" -eq 1 || "${ALLOW_DIRTY}" -eq 1 || -n "${BINARY_PATH}" ]]; then
  IS_PREVIEW=1
fi

EXACT_TAG="$(git tag --points-at HEAD | grep -Fx "v${PKG_VERSION}" || true)"
if [[ "${IS_PREVIEW}" -eq 1 ]]; then
  TREE_STATUS="dirty-local-preview (LOCAL TESTING ONLY - DO NOT DISTRIBUTE PUBLICLY)"
  GIT_REF="${GIT_SHA}"
else
  TREE_STATUS="clean"
  if [[ -n "${EXACT_TAG}" ]]; then
    GIT_REF="${EXACT_TAG}"
  else
    GIT_REF="${GIT_SHA}"
  fi
fi

if [[ -z "${BINARY_PATH}" ]]; then
  echo "[Sekai] Building release binary (cargo build --release --locked --bin sekai --message-format=json)..."
  CARGO_JSON="$(SEKAI_BUILD_GIT_SHA="${GIT_SHA}" SEKAI_BUILD_GIT_DIRTY="${IS_PREVIEW}" \
    cargo build --release --locked --bin sekai --message-format=json)"
  if command -v python3 >/dev/null 2>&1; then
    BINARY_PATH="$(printf '%s\n' "${CARGO_JSON}" | python3 -c '
import json, sys
exe = ""
for line in sys.stdin:
    line = line.strip()
    if not line.startswith("{"):
        continue
    msg = json.loads(line)
    if (msg.get("reason") == "compiler-artifact"
            and msg.get("target", {}).get("name") == "sekai"
            and "bin" in msg.get("target", {}).get("kind", [])
            and msg.get("executable")):
        exe = msg["executable"]
print(exe)
')"
  else
    BINARY_PATH="$(printf '%s\n' "${CARGO_JSON}" \
      | grep '"reason":"compiler-artifact"' \
      | grep '"name":"sekai"' \
      | grep '"kind":\["bin"\]' \
      | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' \
      | tail -n 1)"
  fi
  if [[ -z "${BINARY_PATH}" ]]; then
    echo "ERROR: cargo build did not report an executable artifact for bin 'sekai'." >&2
    exit 1
  fi

  POST_SHA="$(git rev-parse HEAD)"
  if [[ "${POST_SHA}" != "${GIT_SHA}" ]]; then
    echo "ERROR: HEAD changed during build (${GIT_SHA} -> ${POST_SHA}); aborting staging." >&2
    exit 1
  fi
  if [[ "${IS_PREVIEW}" -ne 1 ]]; then
    POST_STATUS="$(git status --porcelain --untracked-files=all)"
    if [[ -n "${POST_STATUS}" ]]; then
      echo "ERROR: working tree became dirty during build; aborting formal staging." >&2
      exit 1
    fi
  fi
fi

if [[ ! -f "${BINARY_PATH}" ]]; then
  echo "ERROR: release binary not found at ${BINARY_PATH}" >&2
  exit 1
fi

mkdir -p "${REPO_ROOT}/dist/steam/content"
STAGE_DIR="$(mktemp -d "${REPO_ROOT}/dist/steam/.staging-${PLATFORM}.XXXXXX")"
DEST="${REPO_ROOT}/dist/steam/content/${PLATFORM}"
BACKUP_DIR=""

cleanup() {
  if [[ -n "${BACKUP_DIR}" && -d "${BACKUP_DIR}" && ! -e "${DEST}" ]]; then
    mv "${BACKUP_DIR}" "${DEST}" || true
  fi
  if [[ -n "${STAGE_DIR}" && -d "${STAGE_DIR}" ]]; then
    rm -rf "${STAGE_DIR}" || true
  fi
}
trap cleanup EXIT

mkdir -p \
  "${STAGE_DIR}/licenses/civ-atlas-terrain" \
  "${STAGE_DIR}/licenses/fonts" \
  "${STAGE_DIR}/licenses/epaint-default-fonts"

cp "${BINARY_PATH}" "${STAGE_DIR}/sekai"
chmod +x "${STAGE_DIR}/sekai"
cp README.md "${STAGE_DIR}/README.md"

sed \
  -e "s|@SEKAI_VERSION@|${PKG_VERSION}|g" \
  -e "s|@SEKAI_GIT_SHA@|${GIT_SHA}|g" \
  -e "s|@SEKAI_TREE_STATUS@|${TREE_STATUS}|g" \
  -e "s|@SEKAI_GIT_REF@|${GIT_REF}|g" \
  packaging/steam/SOURCE-OFFER.txt > "${STAGE_DIR}/SOURCE-OFFER.txt"

if grep -q '@SEKAI_' "${STAGE_DIR}/SOURCE-OFFER.txt"; then
  echo "ERROR: unresolved placeholder left in rendered SOURCE-OFFER.txt" >&2
  exit 1
fi

cp LICENSE-AGPL-3.0 "${STAGE_DIR}/licenses/LICENSE-AGPL-3.0"
cp LICENSE-MIT "${STAGE_DIR}/licenses/LICENSE-MIT"
cp LICENSE-APACHE "${STAGE_DIR}/licenses/LICENSE-APACHE"
cp NOTICE-ATLAS.md "${STAGE_DIR}/licenses/NOTICE-ATLAS.md"
cp src/world/natural/biome/LICENSE-plotbiomes "${STAGE_DIR}/licenses/LICENSE-plotbiomes"
cp assets/fonts/OFL.txt "${STAGE_DIR}/licenses/fonts/OFL.txt"
cp assets/fonts/README.md "${STAGE_DIR}/licenses/fonts/README.md"

for font_license in UFL.txt Hack-Regular.txt NotoEmoji-OFL.txt emoji-icon-font-mit-license.txt; do
  cp "packaging/steam/third-party-licenses/epaint-default-fonts/${font_license}" \
    "${STAGE_DIR}/licenses/epaint-default-fonts/${font_license}"
done

cp crates/civ-atlas-terrain/LICENSE "${STAGE_DIR}/licenses/civ-atlas-terrain/LICENSE"
cp crates/civ-atlas-terrain/NOTICE.md "${STAGE_DIR}/licenses/civ-atlas-terrain/NOTICE.md"
if [[ -d crates/civ-atlas-terrain/licenses ]]; then
  cp -R crates/civ-atlas-terrain/licenses "${STAGE_DIR}/licenses/civ-atlas-terrain/licenses"
fi

if [[ -e "${DEST}" ]]; then
  BACKUP_DIR="$(mktemp -d "${REPO_ROOT}/dist/steam/.backup-${PLATFORM}.XXXXXX")"
  rmdir "${BACKUP_DIR}"
  mv "${DEST}" "${BACKUP_DIR}"
fi
mv "${STAGE_DIR}" "${DEST}"
STAGE_DIR=""
if [[ -n "${BACKUP_DIR}" && -d "${BACKUP_DIR}" ]]; then
  rm -rf "${BACKUP_DIR}"
  BACKUP_DIR=""
fi

echo "[Sekai] Steam depot staged at: ${DEST} (v${PKG_VERSION} @ ${GIT_SHA} [${TREE_STATUS}])"
ls -la "${DEST}"
