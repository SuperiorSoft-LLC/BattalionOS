#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# PHONE-DEV-1: a LOCAL Android build of BattalionOS for the owner's own phone, "BattalionOS Dev".
#
#   app id org.battalionos.os.dev, label "BattalionOS Dev", versionName <version>-dev: it installs NEXT TO the released
#   app (org.battalionos.os) and has its own data and pairing. Signed with the Android DEBUG key (~/.android/debug.keystore,
#   made by the Android Gradle plugin); the release keystore is never read. arm64 only (every current phone).
#
# Usage: scripts/android-dev-build.sh [--build-dir <dir>] [--keep-build] [--no-install] [--wasm] [--devtools]
#                                     [--bundled <dir>] [--os-key <file>]
#   --build-dir   put the cargo target dir (<dir>/cargo) and the app's Gradle build dir (<dir>/gradle) there, e.g. on
#                 another disk; also $BOS_DEV_BUILD_DIR. Removed after the build unless --keep-build.
#   --keep-build  keep the Gradle and cargo aarch64 outputs (faster rebuilds); by default only the APK is kept
#   --no-install  do not adb-install even when a phone is connected
#   --wasm        build the wasm module runtime in (OS-MODULES-1)
#   --devtools    QA only (CONSIST-1): tauri/devtools, so the WebView answers over adb (packaging/consistency/check.mjs); with
#                 ORG_GRADLE_PROJECT_bosDebuggable=true. Never for a phone build handed to anyone.
#   --bundled     PHONE-PARITY-1: carry the OS's core apps (packaging/bundled-apps.json: the Armory, Files) from a package
#                 cache, as a release APK does (android-release.yml, BOS_BUNDLED_DIR). <dir> holds <id>/<id>-<ver>-<platform>.bosapp
#                 (+ .minisig), e.g. .qa-build/win-apps-cache. Only a page-only package is taken (no native process or tool):
#                 its content is the same on every platform (templates/page-app/scripts/package.mjs), so it is carried as
#                 <id>-<ver>-android-aarch64.bosapp with the same bytes and signature; nothing is repackaged.
#   --os-key      QA only (PHONE-PARITY-1): compile <file> (a minisign .pub, or its key line) in as the OS publisher key
#                 (BOS_QA_OS_PUBKEY, battalion-desktop osupdate.rs), so --bundled packages signed with the dev key install
#                 as the OS's own, as on the dev bos-server image. The APK then also checks OS updates against that key.
# Output: <out>/BattalionOS-Dev-<shortsha>.apk and its sha256 (out: $BOS_DEV_APK_DIR, default
#         "$USERPROFILE/BattalionOS Files/Dev/builds/android").
# Needs: Rust target aarch64-linux-android, cargo-tauri 2, pnpm, a JDK 17+, the Android SDK with an NDK
#        ($ANDROID_HOME / $NDK_HOME, default %LOCALAPPDATA%/Android/Sdk and its newest ndk/).
set -euo pipefail

keep=0; install=1; feat=(); wasm=0; devtools=0; build_dir="${BOS_DEV_BUILD_DIR:-}"; bundled=""; os_key=""
while [ $# -gt 0 ]; do
  case "$1" in
    --build-dir) [ $# -ge 2 ] || { echo "android-dev-build: --build-dir needs a folder" >&2; exit 2; }; build_dir="$2"; shift ;;
    --keep-build) keep=1 ;;
    --no-install) install=0 ;;
    --wasm) wasm=1 ;;  # OS-MODULES-1: build the wasm module runtime in
    --devtools) devtools=1 ;;  # CONSIST-1: QA only. The WebView answers over adb's devtools socket (tauri/devtools)
    --bundled) [ $# -ge 2 ] || { echo "android-dev-build: --bundled needs a folder" >&2; exit 2; }; bundled="$2"; shift ;;
    --os-key) [ $# -ge 2 ] || { echo "android-dev-build: --os-key needs a file" >&2; exit 2; }; os_key="$2"; shift ;;
    *) echo "android-dev-build: unknown option $1" >&2; exit 2 ;;
  esac
  shift
done

fl=(); [ "$wasm" = 1 ] && fl+=(wasm); [ "$devtools" = 1 ] && fl+=(tauri/devtools)
[ ${#fl[@]} -gt 0 ] && feat=(--features "${fl[*]}")
root="$(cd "$(dirname "$0")/.." && pwd)"
crate="$root/crates/battalion-android"
android="$crate/gen/android"
sha="$(git -C "$root" rev-parse --short HEAD)"
dirty="$(git -C "$root" status --porcelain -- crates | head -1)"
[ -n "$dirty" ] && echo "android-dev-build: note: crates/ has uncommitted changes; the APK is named after $sha but includes them"

# CONSIST-1: a CARGO_TARGET_DIR already set (a shared QA target) is where cargo writes; the fallback below reads the .so there.
target_dir="${CARGO_TARGET_DIR:-$root/target}"; app_build="$android/app/build"
if [ -n "$build_dir" ]; then
  case "$build_dir" in /|[A-Za-z]:|[A-Za-z]:/|[A-Za-z]:\\|/[A-Za-z]|/[A-Za-z]/) echo "android-dev-build: --build-dir must be a folder, not a drive root" >&2; exit 2 ;; esac
  mkdir -p "$build_dir"
  build_dir="$(cd "$build_dir" && pwd)"
  target_dir="$build_dir/cargo"; app_build="$build_dir/gradle"
  export CARGO_TARGET_DIR="$target_dir"
  export ORG_GRADLE_PROJECT_bosBuildDir="$(cygpath -w "$app_build" 2>/dev/null || echo "$app_build")"
  echo "android-dev-build: build outputs in $build_dir"
fi

# PHONE-PARITY-1: the core apps, carried like a release APK's (crates/battalion-android/build.rs reads BOS_BUNDLED_DIR).
carry_dir=""
if [ -n "$bundled" ]; then
  [ -d "$bundled" ] || { echo "android-dev-build: --bundled $bundled is not a folder" >&2; exit 2; }
  carry_dir="$(mktemp -d "${TMPDIR:-/tmp}/bos-carried.XXXXXX")"
  ids="$(sed -n 's/.*"id": *"\([a-z0-9-]*\)".*/\1/p' "$root/packaging/bundled-apps.json")"
  for id in $ids; do
    pkg="$(ls "$bundled/$id"/"$id"-*.bosapp "$bundled"/"$id"-*.bosapp 2>/dev/null | sort -V | tail -1 || true)"
    [ -n "$pkg" ] || { echo "android-dev-build: --bundled $bundled has no package of $id" >&2; exit 1; }
    [ -f "$pkg.minisig" ] || { echo "android-dev-build: $pkg has no .minisig (a package is never carried unsigned)" >&2; exit 1; }
    manifest="$(unzip -p "$pkg" app.json)" || { echo "android-dev-build: $pkg has no app.json" >&2; exit 1; }
    if grep -q '"process"\|"cli"' <<<"$manifest"; then
      echo "android-dev-build: $id has a native part; carry its android-aarch64 package (packaging/fetch-bundled.ps1 -Platform android-aarch64)" >&2; exit 1
    fi
    ver="$(sed -n 's/^ *"version": *"\([^"]*\)".*/\1/p' <<<"$manifest" | head -1)"
    [ -n "$ver" ] || { echo "android-dev-build: $pkg names no version" >&2; exit 1; }
    cp -f "$pkg" "$carry_dir/$id-$ver-android-aarch64.bosapp"
    cp -f "$pkg.minisig" "$carry_dir/$id-$ver-android-aarch64.bosapp.minisig"
    echo "android-dev-build: carries $id $ver ($(basename "$pkg"))"
  done
  export BOS_BUNDLED_DIR="$(cygpath -m "$carry_dir" 2>/dev/null || echo "$carry_dir")"
fi
if [ -n "$os_key" ]; then
  [ -f "$os_key" ] || { echo "android-dev-build: --os-key $os_key is not a file" >&2; exit 2; }
  key_line="$(grep -v '^untrusted comment' "$os_key" | tr -d '\r' | grep -m1 '^RW')"
  [ -n "$key_line" ] || { echo "android-dev-build: --os-key $os_key holds no minisign public key line" >&2; exit 2; }
  export BOS_QA_OS_PUBKEY="$key_line"
  echo "android-dev-build: QA build, OS publisher key $key_line"
fi

# The SDK and NDK: the env when set, else the usual Windows (Android Studio) location.
if [ -z "${ANDROID_HOME:-}" ]; then
  for d in "${LOCALAPPDATA:-}/Android/Sdk" "$HOME/Android/Sdk" "$HOME/Library/Android/sdk"; do
    [ -d "$d" ] && { ANDROID_HOME="$d"; break; }
  done
fi
: "${ANDROID_HOME:?no Android SDK found; set ANDROID_HOME}"
export ANDROID_HOME
if [ -z "${NDK_HOME:-}" ]; then
  ndk="$(ls "$ANDROID_HOME/ndk" 2>/dev/null | sort -V | tail -1)"
  [ -n "$ndk" ] || { echo "android-dev-build: no NDK under $ANDROID_HOME/ndk; install one with the SDK manager" >&2; exit 1; }
  NDK_HOME="$ANDROID_HOME/ndk/$ndk"
fi
export NDK_HOME
bt="$ANDROID_HOME/build-tools/$(ls "$ANDROID_HOME/build-tools" | sort -V | tail -1)"
ext=""; [ -e "$bt/aapt2.exe" ] && ext=".exe"
bat=""; [ -e "$bt/apksigner.bat" ] && bat=".bat"

# Gradle and the NDK are heavy: refuse to start with less than the floor free (default 4 GB).
min_mb="${BOS_DEV_MIN_FREE_MB:-4096}"
free_mb=""
if command -v powershell >/dev/null 2>&1; then
  free_mb="$(powershell -NoProfile -Command '[int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1024)' | tr -d '\r')"
elif [ -r /proc/meminfo ]; then
  free_mb="$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo)"
fi
if [ -n "$free_mb" ] && [ "$free_mb" -lt "$min_mb" ]; then
  echo "android-dev-build: only ${free_mb} MB RAM free, need ${min_mb} MB (BOS_DEV_MIN_FREE_MB); close something and retry" >&2
  exit 1
fi
echo "android-dev-build: $sha, SDK $ANDROID_HOME, NDK $(basename "$NDK_HOME"), ${free_mb:-?} MB free"

# -PbosDev=true through Gradle's env form: app/build.gradle.kts turns on the dev id, label and debug signing.
export ORG_GRADLE_PROJECT_bosDev=true
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
win() { cygpath -w "$1" 2>/dev/null || echo "$1"; }
log="$(mktemp)"
if ! (cd "$crate" && cargo tauri android build --apk --target aarch64 ${feat[@]+"${feat[@]}"}) 2>&1 | tee "$log"; then
  # PHONE-DEV-2: without Windows Developer Mode, Tauri cannot symlink the .so into jniLibs. The Rust library is already
  # built by then, so copy it there and run Gradle ourselves (what Tauri does next), skipping its Rust build step.
  if grep -qi "symbolic link" "$log"; then
    so="$target_dir/aarch64-linux-android/release/libbattalion_android_lib.so"
    [ -f "$so" ] || { echo "android-dev-build: symlink refused and $so is missing; the Rust build failed" >&2; rm -f "$log"; exit 1; }
    echo "android-dev-build: symlinks are not allowed here (Developer Mode off); copying the library and running Gradle directly"
    jni="$android/app/src/main/jniLibs/arm64-v8a"
    mkdir -p "$jni"; rm -f "$jni/libbattalion_android_lib.so"; cp -f "$so" "$jni/"
    # tauri.properties is written by the Tauri step that was skipped: versionCode = major*1000000 + minor*1000 + patch.
    tv="$(sed -n 's/^ *"version": *"\([0-9.]*\)".*/\1/p' "$crate/tauri.conf.json" | head -1)"
    IFS=. read -r vma vmi vpa <<<"$tv"
    printf 'tauri.android.versionName=%s\ntauri.android.versionCode=%s\n' "$tv" "$((vma * 1000000 + vmi * 1000 + vpa))" > "$android/app/tauri.properties"
    gargs="assembleArm64Release -x rustBuildArm64Release -PabiList=arm64-v8a -ParchList=arm64 -PtargetList=aarch64"
    # cd there and use a relative launcher: the checkout path may hold spaces, which cmd.exe cannot take from bash.
    if command -v cmd.exe >/dev/null 2>&1; then (cd "$android" && cmd.exe //c ".\gradlew.bat $gargs"); else (cd "$android" && ./gradlew $gargs); fi
  else
    rm -f "$log"; exit 1
  fi
fi
rm -f "$log"
[ -n "$carry_dir" ] && rm -rf "$carry_dir"
# tauri-build rewrites its generated schemas and permission files (line endings); put them back when they were clean.
[ -z "$dirty" ] && git -C "$root" checkout -q -- crates/battalion-android/gen crates/battalion-android/permissions

apk="$app_build/outputs/apk/arm64/release/app-arm64-release.apk"
[ -f "$apk" ] || { echo "android-dev-build: the build finished but $apk is missing" >&2; exit 1; }

# Prove what was built: the dev app id, and a debug (never the release) signature.
badging="$("$bt/aapt2$ext" dump badging "$(win "$apk")")"
pkg="$(sed -n "s/^package: name='\([^']*\)'.*/\1/p" <<<"$badging")"
ver="$(sed -n "s/.*versionName='\([^']*\)'.*/\1/p" <<<"$badging" | head -1)"
[ "$pkg" = "org.battalionos.os.dev" ] || { echo "android-dev-build: built app id is '$pkg', not org.battalionos.os.dev; not kept" >&2; exit 1; }
certs="$("$bt/apksigner$bat" verify --print-certs "$(win "$apk")")"
grep -q "CN=Android Debug" <<<"$certs" || { echo "android-dev-build: the APK is not signed with the Android debug key; not kept" >&2; exit 1; }
echo "ok       app id $pkg, versionName $ver, signed with the Android debug key"

out="${BOS_DEV_APK_DIR:-${USERPROFILE:-$HOME}/BattalionOS Files/Dev/builds/android}"
mkdir -p "$out"
dest="$out/BattalionOS-Dev-$sha.apk"
cp -f "$apk" "$dest"
sum="$(sha256sum "$dest" | cut -d' ' -f1)"

if [ "$keep" = 0 ]; then
  rm -rf "$app_build" "$android/build" "$target_dir/aarch64-linux-android"
  [ -n "$build_dir" ] && rm -rf "$build_dir"
fi

echo "APK      $(win "$dest")"
echo "sha256   $sum"

# Install on a connected phone (USB debugging on), else print the owner's steps.
devices=""
if [ "$install" = 1 ] && command -v adb >/dev/null 2>&1; then
  devices="$(adb devices | tr -d '\r' | awk 'NR>1 && $2=="device"{print $1}')"
fi
if [ -n "$devices" ]; then
  for d in $devices; do
    echo "install  on $d"
    adb -s "$d" install -r "$(win "$dest")"
  done
  exit 0
fi
cat <<EOF

No phone is connected over adb, so nothing was installed. Two ways to put it on the phone:

  A. USB (installs and updates in one step):
     1. On the phone: Settings > About phone > tap "Build number" 7 times (Developer options are now on).
     2. Settings > System > Developer options > turn on "USB debugging".
     3. Plug the phone into this PC, unlock it and accept "Allow USB debugging?" (tick "Always allow").
     4. Run this script again, or:  adb install -r "$(win "$dest")"

  B. Copy the file:
     1. Copy $(basename "$dest") to the phone (USB file transfer, or any cloud drive).
     2. Open it in the phone's Files app; when Android asks, allow "Install unknown apps" for that app.
     3. Tap Install.

"BattalionOS Dev" installs next to the released BattalionOS; it does not replace it or touch its data. To use your PC's
apps, pair it like the released app: on the PC press "Pair a phone", then scan the QR in the dev app's Armory. It pairs
as a separate device; name it e.g. "Phone (Dev)" so the two are told apart under "Paired phones" on the PC.
EOF
