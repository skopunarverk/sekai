#!/usr/bin/env bash
# Packages cross-compiled Sekai binaries from CI into self-contained AGPL-3.0 release archives
# (.zip for Windows, .tar.gz for Linux/macOS) with populated SOURCE-OFFER.txt, complete licenses/,
# and SHA256SUMS.txt. Shared SSOT used by both Nightly and Formal GitHub Release workflows.
#
# Usage:
#   ./packaging/steam/package-release-archives.sh <artifacts_dir> <output_dir> <git_sha> <git_ref>

set -euo pipefail

ARTIFACTS_DIR_RAW="${1:?missing artifacts_dir}"
OUT_DIR_RAW="${2:?missing output_dir}"
GIT_SHA="${3:?missing git_sha}"
GIT_REF="${4:?missing git_ref}"
BINARY_NAME="${BINARY_NAME:-sekai}"

CALLER_PWD="$(pwd -P)"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd -P)"

resolve_path() {
  local raw="$1"
  if [[ "${raw}" == /* ]]; then
    printf '%s\n' "${raw}"
  else
    printf '%s/%s\n' "${CALLER_PWD}" "${raw}"
  fi
}

if [[ ! -d "${ARTIFACTS_DIR_RAW}" ]]; then
  echo "ERROR: artifacts directory does not exist: ${ARTIFACTS_DIR_RAW}" >&2
  exit 1
fi
ARTIFACTS_DIR="$(cd "${ARTIFACTS_DIR_RAW}" && pwd -P)"

OUT_DIR_RESOLVED="$(resolve_path "${OUT_DIR_RAW}")"
OUT_PARENT_RAW="$(dirname "${OUT_DIR_RESOLVED}")"
OUT_BASE="$(basename "${OUT_DIR_RESOLVED}")"
if [[ -z "${OUT_BASE}" || "${OUT_BASE}" == "." || "${OUT_BASE}" == ".." || "${OUT_DIR_RESOLVED}" == "/" ]]; then
  echo "ERROR: refusing unsafe output directory: ${OUT_DIR_RAW}" >&2
  exit 1
fi
if [[ "${OUT_DIR_RESOLVED}" == "${ARTIFACTS_DIR}" || "${OUT_DIR_RESOLVED}" == "${ARTIFACTS_DIR}/"* || "${ARTIFACTS_DIR}" == "${OUT_DIR_RESOLVED}/"* ]]; then
  echo "ERROR: refusing output directory overlapping artifacts dir: ${OUT_DIR_RESOLVED}" >&2
  exit 1
fi
mkdir -p "${OUT_PARENT_RAW}"
OUT_PARENT="$(cd "${OUT_PARENT_RAW}" && pwd -P)"
ABS_OUT_DIR="${OUT_PARENT}/${OUT_BASE}"

if [[ "${ABS_OUT_DIR}" == "${REPO_ROOT}" || "${ABS_OUT_DIR}" == "${ARTIFACTS_DIR}" || "${ABS_OUT_DIR}" == "${ARTIFACTS_DIR}/"* || "${ARTIFACTS_DIR}" == "${ABS_OUT_DIR}/"* ]]; then
  echo "ERROR: refusing output directory overlapping repo root or artifacts dir: ${ABS_OUT_DIR}" >&2
  exit 1
fi
if [[ -L "${ABS_OUT_DIR}" ]]; then
  echo "ERROR: refusing symlink output directory: ${ABS_OUT_DIR}" >&2
  exit 1
fi
if [[ -e "${ABS_OUT_DIR}" ]]; then
  if [[ ! -d "${ABS_OUT_DIR}" ]]; then
    echo "ERROR: output path exists and is not a directory: ${ABS_OUT_DIR}" >&2
    exit 1
  fi
  if [[ -n "$(ls -A "${ABS_OUT_DIR}")" ]]; then
    echo "ERROR: refusing to overwrite non-empty output directory: ${ABS_OUT_DIR}" >&2
    exit 1
  fi
fi

shopt -s nullglob
BINS=("${ARTIFACTS_DIR}/${BINARY_NAME}-"*)
if [[ "${#BINS[@]}" -eq 0 ]]; then
  echo "ERROR: no binaries matching '${ARTIFACTS_DIR}/${BINARY_NAME}-*'" >&2
  exit 1
fi

cd "${REPO_ROOT}"
PKG_VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ -z "${PKG_VERSION}" ]]; then
  echo "ERROR: could not parse package version from Cargo.toml" >&2
  exit 1
fi

BUNDLE_WORK="$(mktemp -d "${OUT_PARENT}/.sekai-release-work.XXXXXX")"
STAGE_OUT="${BUNDLE_WORK}/out"
mkdir -p "${STAGE_OUT}"
trap 'rm -rf "${BUNDLE_WORK}"' EXIT

sed \
  -e "s|@SEKAI_VERSION@|${PKG_VERSION}|g" \
  -e "s|@SEKAI_GIT_SHA@|${GIT_SHA}|g" \
  -e "s|@SEKAI_TREE_STATUS@|clean|g" \
  -e "s|@SEKAI_GIT_REF@|${GIT_REF}|g" \
  packaging/steam/SOURCE-OFFER.txt > "${STAGE_OUT}/SOURCE-OFFER.txt"

if grep -q '@SEKAI_' "${STAGE_OUT}/SOURCE-OFFER.txt"; then
  echo "ERROR: unresolved placeholder left in rendered SOURCE-OFFER.txt" >&2
  exit 1
fi

cp LICENSE-AGPL-3.0 "${STAGE_OUT}/LICENSE-AGPL-3.0"
cp NOTICE-ATLAS.md "${STAGE_OUT}/NOTICE-ATLAS.md"

stage_common() {
  local dir="$1"
  mkdir -p \
    "${dir}/licenses/civ-atlas-terrain" \
    "${dir}/licenses/fonts" \
    "${dir}/licenses/epaint-default-fonts"
  cp "${STAGE_OUT}/SOURCE-OFFER.txt" "${dir}/SOURCE-OFFER.txt"
  cp README.md "${dir}/README.md"
  cp LICENSE-AGPL-3.0 "${dir}/licenses/LICENSE-AGPL-3.0"
  cp LICENSE-MIT "${dir}/licenses/LICENSE-MIT"
  cp LICENSE-APACHE "${dir}/licenses/LICENSE-APACHE"
  cp NOTICE-ATLAS.md "${dir}/licenses/NOTICE-ATLAS.md"
  cp src/world/natural/biome/LICENSE-plotbiomes "${dir}/licenses/LICENSE-plotbiomes"
  cp assets/fonts/OFL.txt "${dir}/licenses/fonts/OFL.txt"
  cp assets/fonts/README.md "${dir}/licenses/fonts/README.md"
  cp packaging/steam/third-party-licenses/epaint-default-fonts/* "${dir}/licenses/epaint-default-fonts/"
  cp crates/civ-atlas-terrain/LICENSE "${dir}/licenses/civ-atlas-terrain/LICENSE"
  cp crates/civ-atlas-terrain/NOTICE.md "${dir}/licenses/civ-atlas-terrain/NOTICE.md"
  if [[ -d crates/civ-atlas-terrain/licenses ]]; then
    cp -R crates/civ-atlas-terrain/licenses "${dir}/licenses/civ-atlas-terrain/licenses"
  fi
}

for bin in "${BINS[@]}"; do
  base="$(basename "${bin}")"
  if [[ "${base}" == *.apk ]]; then
    # Self-contained Android tablet APK already embeds `assets/licenses/`; publish directly.
    cp "${bin}" "${STAGE_OUT}/${base}"
    continue
  fi
  stem="${base%.exe}"
  bundle_dir="${BUNDLE_WORK}/bundle/${stem}"
  mkdir -p "${bundle_dir}"
  stage_common "${bundle_dir}"
  if [[ "${base}" == *.exe ]]; then
    cp "${bin}" "${bundle_dir}/${BINARY_NAME}.exe"
    (cd "${BUNDLE_WORK}/bundle" && zip -rq "${STAGE_OUT}/${stem}.zip" "${stem}")
  else
    cp "${bin}" "${bundle_dir}/${BINARY_NAME}"
    chmod +x "${bundle_dir}/${BINARY_NAME}"
    tar -czf "${STAGE_OUT}/${stem}.tar.gz" -C "${BUNDLE_WORK}/bundle" "${stem}"
  fi
done

(cd "${STAGE_OUT}" && sha256sum * > SHA256SUMS.txt)
if [[ -d "${ABS_OUT_DIR}" ]]; then
  rmdir "${ABS_OUT_DIR}"
fi
mv "${STAGE_OUT}" "${ABS_OUT_DIR}"
echo "[Sekai] Packaged ${#BINS[@]} release archives in ${ABS_OUT_DIR} (v${PKG_VERSION} @ ${GIT_SHA})"
