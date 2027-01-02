#!/usr/bin/env bash
# Builds and signs the Sekai Android tablet APK directly from Cargo + Android SDK/NDK.
set -euo pipefail
: "${SEKAI_ANDROID_KEYSTORE_PASS:?Set SEKAI_ANDROID_KEYSTORE_PASS for the selected signing key}"

ABIS="arm64-v8a"
PROFILE="release"
API_LEVEL="29"
OUT_PATH=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --abis)
            ABIS="$2"
            shift 2
            ;;
        --profile)
            PROFILE="$2"
            shift 2
            ;;
        --api-level)
            API_LEVEL="$2"
            shift 2
            ;;
        --out)
            OUT_PATH="$2"
            shift 2
            ;;
        *)
            echo "Unknown argument: $1" >&2
            exit 1
            ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO_ROOT"

VERSION_NAME="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([0-9]+\.[0-9]+\.[0-9]+)".*/\1/p' Cargo.toml | head -n1)"
if [[ -z "$VERSION_NAME" ]]; then
    echo "Failed to parse version from Cargo.toml" >&2
    exit 1
fi
IFS='.' read -r VER_MAJOR VER_MINOR VER_PATCH <<<"$VERSION_NAME"
VERSION_CODE=$((VER_MAJOR * 10000 + VER_MINOR * 100 + VER_PATCH))

SDK_ROOT="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$SDK_ROOT" || ! -d "$SDK_ROOT" ]]; then
    for candidate in "$HOME/Android/Sdk" "$HOME/Library/Android/sdk" "/usr/local/lib/android/sdk"; do
        if [[ -d "$candidate" ]]; then
            SDK_ROOT="$candidate"
            break
        fi
    done
fi
if [[ -z "$SDK_ROOT" || ! -d "$SDK_ROOT" ]]; then
    echo "Android SDK not found; set ANDROID_SDK_ROOT." >&2
    exit 1
fi

NDK_ROOT="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_NDK_LATEST_HOME:-}}}"
if [[ -z "$NDK_ROOT" || ! -d "$NDK_ROOT" ]]; then
    if [[ -d "$SDK_ROOT/ndk" ]]; then
        NDK_ROOT="$(find "$SDK_ROOT/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n1)"
    fi
fi
if [[ -z "$NDK_ROOT" || ! -d "$NDK_ROOT" ]]; then
    echo "Android NDK not found under $SDK_ROOT/ndk; set ANDROID_NDK_HOME." >&2
    exit 1
fi

BUILD_TOOLS_DIR="$SDK_ROOT/build-tools/36.0.0"
PLATFORM_DIR="$SDK_ROOT/platforms/android-35"
if [[ ! -x "$BUILD_TOOLS_DIR/aapt2" ]]; then
    BUILD_TOOLS_DIR="$(find "$SDK_ROOT/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n1)"
fi
if [[ ! -f "$PLATFORM_DIR/android.jar" ]]; then
    PLATFORM_DIR="$(find "$SDK_ROOT/platforms" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n1)"
fi
ANDROID_JAR="$PLATFORM_DIR/android.jar"

case "$(uname -s)" in
    Linux*)  HOST_TAG="linux-x86_64" ;;
    Darwin*) HOST_TAG="darwin-x86_64" ;;
    *)       echo "Unsupported host OS for build-apk.sh (use build-apk.ps1 on Windows)" >&2; exit 1 ;;
esac
NDK_BIN="$NDK_ROOT/toolchains/llvm/prebuilt/$HOST_TAG/bin"

WORK_DIR="$REPO_ROOT/target/android-apk"
STAGE_DIR="$WORK_DIR/stage"
rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR"

CARGO_DIR_NAME="release"
CARGO_PROFILE_FLAG="--release"
if [[ "$PROFILE" == "dev" ]]; then
    CARGO_DIR_NAME="debug"
    CARGO_PROFILE_FLAG=""
fi

IFS=',' read -ra ABI_LIST <<<"$ABIS"
for abi in "${ABI_LIST[@]}"; do
    abi="$(echo "$abi" | xargs)"
    case "$abi" in
        arm64-v8a)
            RUST_TARGET="aarch64-linux-android"
            CLANG_PREFIX="aarch64-linux-android"
            CARGO_ENV="AARCH64_LINUX_ANDROID"
            CC_ENV="aarch64_linux_android"
            ;;
        x86_64)
            RUST_TARGET="x86_64-linux-android"
            CLANG_PREFIX="x86_64-linux-android"
            CARGO_ENV="X86_64_LINUX_ANDROID"
            CC_ENV="x86_64_linux_android"
            ;;
        *)
            echo "Unsupported Android ABI: $abi" >&2
            exit 1
            ;;
    esac

    CLANG_BIN="$NDK_BIN/${CLANG_PREFIX}${API_LEVEL}-clang"
    CLANGXX_BIN="$NDK_BIN/${CLANG_PREFIX}${API_LEVEL}-clang++"
    export "CARGO_TARGET_${CARGO_ENV}_LINKER=$CLANG_BIN"
    export "CC_${CC_ENV}=$CLANG_BIN"
    export "CXX_${CC_ENV}=$CLANGXX_BIN"
    export "AR_${CC_ENV}=$NDK_BIN/llvm-ar"

    echo "==> Compiling sekai-android ($PROFILE) for $abi ($RUST_TARGET)..."
    # shellcheck disable=SC2086
    cargo build --locked -p sekai-android --target "$RUST_TARGET" $CARGO_PROFILE_FLAG

    mkdir -p "$STAGE_DIR/lib/$abi"
    cp "target/$RUST_TARGET/$CARGO_DIR_NAME/libsekai_android.so" "$STAGE_DIR/lib/$abi/libsekai_android.so"
    if [[ "$PROFILE" == "release" && -x "$NDK_BIN/llvm-strip" ]]; then
        "$NDK_BIN/llvm-strip" --strip-unneeded "$STAGE_DIR/lib/$abi/libsekai_android.so"
    fi
done

mkdir -p "$STAGE_DIR/res/values" "$STAGE_DIR/res/mipmap-xhdpi"
cp packaging/android/res/values/strings.xml "$STAGE_DIR/res/values/strings.xml"
cp assets/icon-256.png "$STAGE_DIR/res/mipmap-xhdpi/ic_launcher.png"

LIC_DIR="$STAGE_DIR/assets/licenses"
mkdir -p "$LIC_DIR/civ-atlas-terrain" "$LIC_DIR/fonts" "$LIC_DIR/epaint-default-fonts"
cp LICENSE-AGPL-3.0 "$LIC_DIR/LICENSE-AGPL-3.0"
cp LICENSE-MIT "$LIC_DIR/LICENSE-MIT"
cp LICENSE-APACHE "$LIC_DIR/LICENSE-APACHE"
cp NOTICE-ATLAS.md "$LIC_DIR/NOTICE-ATLAS.md"
cp src/world/natural/biome/LICENSE-plotbiomes "$LIC_DIR/LICENSE-plotbiomes"
cp assets/fonts/OFL.txt "$LIC_DIR/fonts/OFL.txt"
cp assets/fonts/README.md "$LIC_DIR/fonts/README.md"
cp packaging/steam/third-party-licenses/epaint-default-fonts/* "$LIC_DIR/epaint-default-fonts/"
cp crates/civ-atlas-terrain/LICENSE "$LIC_DIR/civ-atlas-terrain/LICENSE"
cp crates/civ-atlas-terrain/NOTICE.md "$LIC_DIR/civ-atlas-terrain/NOTICE.md"
cp -R crates/civ-atlas-terrain/licenses "$LIC_DIR/civ-atlas-terrain/"

"$BUILD_TOOLS_DIR/aapt2" compile --dir "$STAGE_DIR/res" -o "$STAGE_DIR/compiled_res.zip"
"$BUILD_TOOLS_DIR/aapt2" link \
    -o "$STAGE_DIR/sekai-unaligned.apk" \
    -I "$ANDROID_JAR" \
    --manifest packaging/android/AndroidManifest.xml \
    -A "$STAGE_DIR/assets" \
    --version-code "$VERSION_CODE" \
    --version-name "$VERSION_NAME" \
    --min-sdk-version "$API_LEVEL" \
    --target-sdk-version 35 \
    "$STAGE_DIR/compiled_res.zip"

(
    cd "$STAGE_DIR"
    zip -0 -r sekai-unaligned.apk lib/
)

"$BUILD_TOOLS_DIR/zipalign" -P 16 -f 4 "$STAGE_DIR/sekai-unaligned.apk" "$STAGE_DIR/sekai-aligned.apk"

if [[ -z "$OUT_PATH" ]]; then
    SUFFIX=""
    if [[ "$PROFILE" == "dev" ]]; then SUFFIX="-debug"; fi
    mkdir -p "$REPO_ROOT/dist/android"
    OUT_PATH="$REPO_ROOT/dist/android/sekai-${VERSION_NAME}-android-tablet${SUFFIX}.apk"
else
    mkdir -p "$(dirname "$OUT_PATH")"
fi

if [[ -n "${SEKAI_ANDROID_KEYSTORE:-}" ]]; then
    KEYSTORE="$SEKAI_ANDROID_KEYSTORE"
    KEY_ALIAS="${SEKAI_ANDROID_KEY_ALIAS:?SEKAI_ANDROID_KEYSTORE requires SEKAI_ANDROID_KEY_ALIAS}"
else
    KEYSTORE="$WORK_DIR/debug.keystore"
    KEY_ALIAS=androiddebugkey
    if [[ ! -f "$KEYSTORE" ]]; then
        "${JAVA_HOME:+$JAVA_HOME/bin/}keytool" -genkeypair -v \
            -keystore "$KEYSTORE" \
            -storepass:env SEKAI_ANDROID_KEYSTORE_PASS \
            -alias "$KEY_ALIAS" \
            -keypass:env SEKAI_ANDROID_KEYSTORE_PASS \
            -keyalg RSA \
            -keysize 2048 \
            -validity 10000 \
            -dname "CN=Android Debug,O=Android,C=US" >/dev/null
    fi
fi
"$BUILD_TOOLS_DIR/apksigner" sign \
    --ks "$KEYSTORE" \
    --ks-key-alias "$KEY_ALIAS" \
    --ks-pass "env:SEKAI_ANDROID_KEYSTORE_PASS" \
    --v4-signing-enabled false \
    --out "$OUT_PATH" \
    "$STAGE_DIR/sekai-aligned.apk"

"$BUILD_TOOLS_DIR/apksigner" verify --verbose "$OUT_PATH" >/dev/null
"$BUILD_TOOLS_DIR/zipalign" -c -P 16 4 "$OUT_PATH"
echo "==> Signed Android tablet APK ready: $OUT_PATH"
