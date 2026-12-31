#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OHOS_NATIVE_DIR="${OHOS_NATIVE_DIR:-/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony/native}"
LLVM_BIN="${OHOS_NATIVE_DIR}/llvm/bin"
OUT_LIBS_DIR="${ROOT_DIR}/dist/ohos/libs"
TARGETS="all"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out-libs-dir) OUT_LIBS_DIR="$2"; shift 2 ;;
    --targets) TARGETS="$2"; shift 2 ;;
    *) echo "Usage: $0 [--out-libs-dir <dir>] [--targets all|arm64|x86_64]" >&2; exit 1 ;;
  esac
done

if [[ ! -x "${LLVM_BIN}/aarch64-unknown-linux-ohos-clang" ]]; then
  echo "Error: OpenHarmony NDK clang not found under ${LLVM_BIN}" >&2
  echo "Set OHOS_NATIVE_DIR to your DevEco Studio openharmony/native path." >&2
  exit 1
fi

build_target() {
  local rust_target="$1"
  local ohos_abi="$2"
  local clang_bin="$3"
  local linker_env="$4"
  local ar_bin="${LLVM_BIN}/llvm-ar"

  echo "Building limi-ir-ohos for ${rust_target} (${ohos_abi})..."
  (
    cd "${ROOT_DIR}"
    env \
      "${linker_env}=${clang_bin}" \
      "CC_${rust_target//-/_}=${clang_bin}" \
      "AR_${rust_target//-/_}=${ar_bin}" \
      cargo build --release -p limi-ir-ohos --target "${rust_target}"
  )

  local src_so="${ROOT_DIR}/target/${rust_target}/release/liblimi_ir_ohos.so"
  local dst_dir="${OUT_LIBS_DIR}/${ohos_abi}"
  mkdir -p "${dst_dir}"
  cp "${src_so}" "${dst_dir}/liblimi_ir_ohos.so"
  ls -lh "${dst_dir}/liblimi_ir_ohos.so"
}

case "${TARGETS}" in
  arm64|aarch64)
    build_target "aarch64-unknown-linux-ohos" "arm64-v8a" \
      "${LLVM_BIN}/aarch64-unknown-linux-ohos-clang" \
      "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER"
    ;;
  x86_64)
    build_target "x86_64-unknown-linux-ohos" "x86_64" \
      "${LLVM_BIN}/x86_64-unknown-linux-ohos-clang" \
      "CARGO_TARGET_X86_64_UNKNOWN_LINUX_OHOS_LINKER"
    ;;
  all)
    build_target "aarch64-unknown-linux-ohos" "arm64-v8a" \
      "${LLVM_BIN}/aarch64-unknown-linux-ohos-clang" \
      "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER"
    build_target "x86_64-unknown-linux-ohos" "x86_64" \
      "${LLVM_BIN}/x86_64-unknown-linux-ohos-clang" \
      "CARGO_TARGET_X86_64_UNKNOWN_LINUX_OHOS_LINKER"
    ;;
  *)
    echo "Unknown --targets value: ${TARGETS}" >&2
    exit 1
    ;;
esac
