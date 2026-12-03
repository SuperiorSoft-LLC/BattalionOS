#!/usr/bin/env bash
# BOS-SCAN-CRASH-1 guard (and BOS-P0-3, BOS-AND-SAFE-1 below): every class a release APK's manifest names for reflection by Firebase ComponentDiscovery
# ("com.google.firebase.components:<class>" meta-data, e.g. ML Kit's registrars behind os_scan_code) must survive R8
# with its no-argument constructor and the ComponentRegistrar interface. Usage: check-release-apk.sh <apk> [build-tools dir]
set -euo pipefail
apk="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"   # absolute: the unzip below runs from a temp dir
bt="${2:-${ANDROID_HOME:?set ANDROID_HOME or pass the build-tools dir}/build-tools/$(ls "$ANDROID_HOME/build-tools" | sort -V | tail -1)}"
ext=""; [ -x "$bt/aapt2.exe" ] && ext=".exe"
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
# The manifest is dumped once (REF-SH-2) and read by both guards.
# BOS-CLEARTEXT-1 guard: apps reach the PC over ws://<LAN or Tailscale ip>; a release APK must permit cleartext.
man="$("$bt/aapt2$ext" dump xmltree --file AndroidManifest.xml "$(cygpath -w "$apk" 2>/dev/null || echo "$apk")")"
grep -q 'usesCleartextTraffic.*=true' <<<"$man" || { echo "check-release-apk: usesCleartextTraffic is not true in $apk (BOS-CLEARTEXT-1)"; exit 1; }
grep -q 'networkSecurityConfig' <<<"$man" || { echo "check-release-apk: no networkSecurityConfig in $apk (BOS-CLEARTEXT-1)"; exit 1; }
echo "ok       cleartext permitted (usesCleartextTraffic=true, networkSecurityConfig set)"
regs="$(grep -o '"com.google.firebase.components:[^"]*"' <<<"$man" | sed 's/"com.google.firebase.components://; s/"$//' | sort -u)"
[ -n "$regs" ] || { echo "check-release-apk: no component registrars in the manifest of $apk (is ML Kit still linked?)"; exit 1; }
(cd "$tmp" && unzip -q -o "$apk" 'classes*.dex')
for d in "$tmp"/classes*.dex; do "$bt/dexdump$ext" "$(cygpath -w "$d" 2>/dev/null || echo "$d")"; done > "$tmp/dump.txt"
bad=0
for c in $regs; do
  desc="L$(echo "$c" | tr . /);"
  block="$(awk -v d="  Class descriptor  : '$desc'" '$0==d{on=1;print;next} on&&/^  Class descriptor/{exit} on{print}' "$tmp/dump.txt")"
  if [ -z "$block" ]; then echo "MISSING  $c (removed by R8)"; bad=1; continue; fi
  if ! grep -A3 "^  Interfaces" <<<"$block" | grep -q "Lcom/google/firebase/components/ComponentRegistrar;"; then echo "BROKEN   $c no longer implements ComponentRegistrar"; bad=1; fi
  if ! awk '/name *: .<init>./{getline; if ($0 ~ /\(\)V/) f=1} END{exit !f}' <<<"$block"; then echo "BROKEN   $c lost its no-argument constructor"; bad=1; fi
  [ $bad = 0 ] && echo "ok       $c"
done
[ $bad = 0 ] || { echo "check-release-apk: R8 stripped what ComponentDiscovery needs; see proguard-rules.pro (BOS-SCAN-CRASH-1)"; exit 1; }
# BOS-P0-3 guard: WorkManager builds these by reflection, the database at every process start (androidx.startup). A class
# here without the constructor crashes the OS on launch (NoSuchMethodException), on a release build only.
# Each line: <class> <constructor signature as dexdump prints it>.
reflected='androidx.work.impl.WorkDatabase_Impl ()V
androidx.work.OverwritingInputMerger ()V
org.battalionos.os.PcNoticeWorker (Landroid/content/Context;Landroidx/work/WorkerParameters;)V'
while read -r c sig; do
  desc="L$(echo "$c" | tr . /);"
  block="$(awk -v d="  Class descriptor  : '$desc'" '$0==d{on=1;print;next} on&&/^  Class descriptor/{exit} on{print}' "$tmp/dump.txt")"
  if [ -z "$block" ]; then echo "MISSING  $c (removed by R8)"; bad=1; continue; fi
  if awk -v s="'$sig'" '/name *: .<init>./{getline; if (index($0, s)) f=1} END{exit !f}' <<<"$block"; then echo "ok       $c $sig"; else echo "BROKEN   $c lost its constructor $sig"; bad=1; fi
done <<<"$reflected"
[ $bad = 0 ] || { echo "check-release-apk: R8 stripped a constructor WorkManager builds by reflection; see proguard-rules.pro (BOS-P0-3)"; exit 1; }
# BOS-AND-SAFE-1 guard: the crash guard and recovery screen. Android builds the Application, the component factory and the recovery
# screen by reflection (no-argument constructor); WorkManager must not start from androidx.startup at process start (a broken
# WorkManager killed every start in BOS-P0-3), and the recovery screen runs in its own process.
grep -q 'android:name.*org.battalionos.os.BosApp' <<<"$man" || { echo "check-release-apk: the Application is not BosApp in $apk (BOS-AND-SAFE-1)"; exit 1; }
grep -q 'appComponentFactory.*org.battalionos.os.BosComponentFactory' <<<"$man" || { echo "check-release-apk: appComponentFactory is not BosComponentFactory in $apk (BOS-AND-SAFE-1)"; exit 1; }
if grep -q 'androidx.work.WorkManagerInitializer' <<<"$man"; then echo "check-release-apk: WorkManager starts from androidx.startup again in $apk (BOS-AND-SAFE-1)"; exit 1; fi
grep -A3 'org.battalionos.os.RecoveryActivity' <<<"$man" | grep -q ':recovery' || { echo "check-release-apk: RecoveryActivity is not in its own process (:recovery) in $apk (BOS-AND-SAFE-1)"; exit 1; }
echo "ok       crash guard in the manifest (BosApp, BosComponentFactory, WorkManager on demand, RecoveryActivity in :recovery)"
guard='org.battalionos.os.BosApp ()V
org.battalionos.os.BosComponentFactory ()V
org.battalionos.os.RecoveryActivity ()V
org.battalionos.os.RecoveryTrampoline ()V'
while read -r c sig; do
  desc="L$(echo "$c" | tr . /);"
  block="$(awk -v d="  Class descriptor  : '$desc'" '$0==d{on=1;print;next} on&&/^  Class descriptor/{exit} on{print}' "$tmp/dump.txt")"
  if [ -z "$block" ]; then echo "MISSING  $c (removed by R8)"; bad=1; continue; fi
  if awk -v s="'$sig'" '/name *: .<init>./{getline; if (index($0, s)) f=1} END{exit !f}' <<<"$block"; then echo "ok       $c $sig"; else echo "BROKEN   $c lost its constructor $sig"; bad=1; fi
done <<<"$guard"
[ $bad = 0 ] || { echo "check-release-apk: R8 stripped a class of the crash guard; see proguard-rules.pro (BOS-AND-SAFE-1)"; exit 1; }
