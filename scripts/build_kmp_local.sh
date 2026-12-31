#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KMP_DIR="${ROOT_DIR}/bindings/kmp"
VERSION=""
ANDROID_SO_DIR=""
ENABLE_IOS="auto"

usage() {
  cat <<'EOF'
Usage: scripts/build_kmp_local.sh [options]

Builds the current host's Rust JNI library, runs KMP SDK tests, and installs
personal.limi:limi-ir + personal.limi:limi-ir-host into ~/.m2/repository.

Options:
  --version <ver>         Maven version (default: Cargo.toml version)
  --android-so-dir <dir>  Optional directory containing <abi>/liblimi_ir_jni.so
  --enable-ios <bool>     true | false | auto (default: auto)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) VERSION="$2"; shift 2 ;;
    --android-so-dir) ANDROID_SO_DIR="$2"; shift 2 ;;
    --enable-ios) ENABLE_IOS="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage; exit 1 ;;
  esac
done

OS_RAW="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH_RAW="$(uname -m)"
case "${ARCH_RAW}" in
  arm64|aarch64) ARCH="aarch64" ;;
  x86_64|amd64) ARCH="x86_64" ;;
  *) echo "Unsupported host arch: ${ARCH_RAW}" >&2; exit 1 ;;
esac

cd "${ROOT_DIR}"
cargo build --release -p limi-ir-jni

HOST_DIR="${KMP_DIR}/prebuilt/host"
case "${OS_RAW}" in
  darwin)
    mkdir -p "${HOST_DIR}/darwin-${ARCH}"
    cp target/release/liblimi_ir_jni.dylib "${HOST_DIR}/darwin-${ARCH}/liblimi_ir_jni.dylib"
    ;;
  linux)
    mkdir -p "${HOST_DIR}/linux-${ARCH}"
    cp target/release/liblimi_ir_jni.so "${HOST_DIR}/linux-${ARCH}/liblimi_ir_jni.so"
    ;;
  *)
    echo "Unsupported host OS for this helper script: ${OS_RAW}" >&2
    exit 1
    ;;
esac

if [[ -n "${ANDROID_SO_DIR}" ]]; then
  mkdir -p "${KMP_DIR}/prebuilt/android"
  cp -R "${ANDROID_SO_DIR}/"* "${KMP_DIR}/prebuilt/android/"
fi

GRADLE_ARGS=(check publishToMavenLocal)
if [[ -n "${VERSION}" ]]; then
  GRADLE_ARGS+=("-Plimi.ir.version=${VERSION}")
fi
if [[ "${ENABLE_IOS}" != "auto" ]]; then
  GRADLE_ARGS+=("-Plimi.ir.enableIos=${ENABLE_IOS}")
fi

cd "${KMP_DIR}"
./gradlew "${GRADLE_ARGS[@]}"
