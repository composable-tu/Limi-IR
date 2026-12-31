#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION=""
OUT_DIR="${ROOT_DIR}/dist/maven"
ANDROID_ARM64=""
ANDROID_ARMV7=""
ANDROID_X86_64=""
LINUX_X86_64=""
LINUX_AARCH64=""
DARWIN_AARCH64=""
DARWIN_X86_64=""
INSTALL_LOCAL=0
RUN_SMOKE_TEST=0

usage() {
  cat <<'EOF'
Usage: scripts/package_maven.sh --version <ver> [options]

Options:
  --version <ver>            Maven artifact version (required, e.g. 0.1.0)
  --out-dir <dir>            Output directory (default: dist/maven)
  --android-arm64 <path>     Path to arm64-v8a liblimi_ir_jni.so
  --android-armv7 <path>     Path to armeabi-v7a liblimi_ir_jni.so
  --android-x86-64 <path>    Path to x86_64 liblimi_ir_jni.so
  --linux-x86-64 <path>      Path to Linux x86_64 liblimi_ir_jni.so
  --linux-aarch64 <path>     Path to Linux aarch64 liblimi_ir_jni.so
  --darwin-aarch64 <path>    Path to macOS arm64 liblimi_ir_jni.dylib
  --darwin-x86-64 <path>     Path to macOS x86_64 liblimi_ir_jni.dylib
  --install-local            Install built artifacts into ~/.m2/repository
  --smoke-test               Compile and run LimiIrJniSmokeTest against host jar
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) VERSION="$2"; shift 2 ;;
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    --android-arm64) ANDROID_ARM64="$2"; shift 2 ;;
    --android-armv7) ANDROID_ARMV7="$2"; shift 2 ;;
    --android-x86-64) ANDROID_X86_64="$2"; shift 2 ;;
    --linux-x86-64) LINUX_X86_64="$2"; shift 2 ;;
    --linux-aarch64) LINUX_AARCH64="$2"; shift 2 ;;
    --darwin-aarch64) DARWIN_AARCH64="$2"; shift 2 ;;
    --darwin-x86-64) DARWIN_X86_64="$2"; shift 2 ;;
    --install-local) INSTALL_LOCAL=1; shift ;;
    --smoke-test) RUN_SMOKE_TEST=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage; exit 1 ;;
  esac
done

if [[ -z "${VERSION}" ]]; then
  echo "Error: --version is required" >&2
  usage
  exit 1
fi

GROUP_ID="personal.limi"
GROUP_PATH="personal/limi"
ANDROID_ARTIFACT="limi-ir-android"
HOST_ARTIFACT="limi-ir-host"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

mkdir -p "${OUT_DIR}"
OUT_DIR="$(cd "${OUT_DIR}" && pwd)"

# 1. Compile Java JNI bridge classes targeting Java 11 bytecode
JAVA_CLASSES_DIR="${WORK_DIR}/java-classes"
mkdir -p "${JAVA_CLASSES_DIR}"
javac --release 11 -d "${JAVA_CLASSES_DIR}" \
  "${ROOT_DIR}/bindings/android/src/personal/limi/ir/LimiIrNativeNetworkCallback.java" \
  "${ROOT_DIR}/bindings/android/src/personal/limi/ir/LimiIrNativeBridge.java"

CLASSES_JAR="${WORK_DIR}/classes.jar"
jar cf "${CLASSES_JAR}" -C "${JAVA_CLASSES_DIR}" .

# 2. Assemble Android AAR (personal.limi:limi-ir-android)
AAR_STAGE="${WORK_DIR}/aar-stage"
mkdir -p "${AAR_STAGE}"
cp "${ROOT_DIR}/bindings/android/AndroidManifest.xml" "${AAR_STAGE}/AndroidManifest.xml"
cp "${ROOT_DIR}/bindings/android/proguard.txt" "${AAR_STAGE}/proguard.txt"
cp "${CLASSES_JAR}" "${AAR_STAGE}/classes.jar"
: > "${AAR_STAGE}/R.txt"

copy_if_set() {
  local src="$1"
  local dst="$2"
  if [[ -n "${src}" ]]; then
    if [[ ! -f "${src}" ]]; then
      echo "Error: native binary not found: ${src}" >&2
      exit 1
    fi
    mkdir -p "$(dirname "${dst}")"
    cp "${src}" "${dst}"
  fi
}

copy_if_set "${ANDROID_ARM64}" "${AAR_STAGE}/jni/arm64-v8a/liblimi_ir_jni.so"
copy_if_set "${ANDROID_ARMV7}" "${AAR_STAGE}/jni/armeabi-v7a/liblimi_ir_jni.so"
copy_if_set "${ANDROID_X86_64}" "${AAR_STAGE}/jni/x86_64/liblimi_ir_jni.so"

AAR_FILE="${OUT_DIR}/${ANDROID_ARTIFACT}-${VERSION}.aar"
rm -f "${AAR_FILE}"
(cd "${AAR_STAGE}" && jar cfM "${AAR_FILE}" .)

# 3. Assemble JVM Host Native JAR (personal.limi:limi-ir-host)
HOST_STAGE="${WORK_DIR}/host-stage"
mkdir -p "${HOST_STAGE}"
copy_if_set "${LINUX_X86_64}" "${HOST_STAGE}/native/linux-x86_64/liblimi_ir_jni.so"
copy_if_set "${LINUX_AARCH64}" "${HOST_STAGE}/native/linux-aarch64/liblimi_ir_jni.so"
copy_if_set "${DARWIN_AARCH64}" "${HOST_STAGE}/native/darwin-aarch64/liblimi_ir_jni.dylib"
copy_if_set "${DARWIN_X86_64}" "${HOST_STAGE}/native/darwin-x86_64/liblimi_ir_jni.dylib"

HOST_JAR="${OUT_DIR}/${HOST_ARTIFACT}-${VERSION}.jar"
rm -f "${HOST_JAR}"
if [[ -d "${HOST_STAGE}/native" ]]; then
  jar cf "${HOST_JAR}" -C "${HOST_STAGE}" native
else
  jar cf "${HOST_JAR}" -C "${HOST_STAGE}" .
fi

# 4. Generate Maven POM files
write_pom() {
  local artifact_id="$1"
  local packaging="$2"
  local description="$3"
  local pom_path="$4"
  cat > "${pom_path}" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0"
         xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 http://maven.apache.org/xsd/maven-4.0.0.xsd">
  <modelVersion>4.0.0</modelVersion>
  <groupId>${GROUP_ID}</groupId>
  <artifactId>${artifact_id}</artifactId>
  <version>${VERSION}</version>
  <packaging>${packaging}</packaging>
  <name>${artifact_id}</name>
  <description>${description}</description>
  <url>https://github.com/limi-app/Limi-IR</url>
  <licenses>
    <license>
      <name>Apache-2.0</name>
      <url>https://www.apache.org/licenses/LICENSE-2.0.txt</url>
    </license>
  </licenses>
  <scm>
    <url>https://github.com/limi-app/Limi-IR</url>
    <connection>scm:git:https://github.com/limi-app/Limi-IR.git</connection>
    <developerConnection>scm:git:ssh://git@github.com/limi-app/Limi-IR.git</developerConnection>
  </scm>
</project>
EOF
}

ANDROID_POM="${OUT_DIR}/${ANDROID_ARTIFACT}-${VERSION}.pom"
HOST_POM="${OUT_DIR}/${HOST_ARTIFACT}-${VERSION}.pom"

write_pom \
  "${ANDROID_ARTIFACT}" \
  "aar" \
  "Cross-platform Rust Limi-IR engine and JNI bridge for Android (arm64-v8a, armeabi-v7a, x86_64)." \
  "${ANDROID_POM}"

write_pom \
  "${HOST_ARTIFACT}" \
  "jar" \
  "Host JVM native libraries (macOS and Linux) for running Limi-IR JNI tests without Android NDK." \
  "${HOST_POM}"

# Validate generated POM XML files
if command -v python3 >/dev/null 2>&1; then
  python3 -c "import sys, xml.etree.ElementTree as ET; [ET.parse(p) for p in sys.argv[1:]]" \
    "${ANDROID_POM}" "${HOST_POM}"
fi

# 5. Optional end-to-end JVM JNI smoke test
if [[ "${RUN_SMOKE_TEST}" -eq 1 ]]; then
  SMOKE_DIR="${WORK_DIR}/smoke-classes"
  mkdir -p "${SMOKE_DIR}"
  javac --release 11 -cp "${CLASSES_JAR}" -d "${SMOKE_DIR}" \
    "${ROOT_DIR}/bindings/android/smoke/LimiIrJniSmokeTest.java"
  java -cp "${SMOKE_DIR}:${CLASSES_JAR}:${HOST_JAR}" LimiIrJniSmokeTest
fi

# 6. Optional mavenLocal installation (~/.m2/repository) without requiring mvn
if [[ "${INSTALL_LOCAL}" -eq 1 ]]; then
  M2_ANDROID="${HOME}/.m2/repository/${GROUP_PATH}/${ANDROID_ARTIFACT}/${VERSION}"
  M2_HOST="${HOME}/.m2/repository/${GROUP_PATH}/${HOST_ARTIFACT}/${VERSION}"
  mkdir -p "${M2_ANDROID}" "${M2_HOST}"
  cp "${AAR_FILE}" "${M2_ANDROID}/"
  cp "${ANDROID_POM}" "${M2_ANDROID}/"
  cp "${HOST_JAR}" "${M2_HOST}/"
  cp "${HOST_POM}" "${M2_HOST}/"
  echo "Installed to mavenLocal:"
  echo "  - ${GROUP_ID}:${ANDROID_ARTIFACT}:${VERSION} -> ${M2_ANDROID}"
  echo "  - ${GROUP_ID}:${HOST_ARTIFACT}:${VERSION} -> ${M2_HOST}"
fi

echo "Packaged artifacts in ${OUT_DIR}:"
ls -lh "${AAR_FILE}" "${ANDROID_POM}" "${HOST_JAR}" "${HOST_POM}"
