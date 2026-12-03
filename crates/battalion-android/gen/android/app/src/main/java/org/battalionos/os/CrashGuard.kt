package org.battalionos.os

// BOS-AND-SAFE-1: the startup crash guard of BattalionOS on Android, so a build that crashes on every start has a way out without a
// reinstall (BOS-P0-3: 0.1.13 and 0.1.14 died in androidx.startup's InitializationProvider, before any of our code ran).
//
// Layers (the decision record is in docs/android-crash-guard.md):
//   1. Rust (lib.rs): the OS log with a panic hook; safe mode read from the record this file writes (no app autostart, no first run).
//   2. Kotlin: this guard counts every start of the OS in `<data>/os/boot.json` (desktop BOS-P0-1's file and fields) BEFORE the
//      Rust library loads: BosComponentFactory calls `begin` when Android builds MainActivity. A start counts as failed until the
//      shell drew and the OS ran on for `launch.healthyAfterMs`, or the person left it (onStop). An uncaught Java exception is
//      written to the OS log, and counted when it came before any start was counted (a crash in Application or a provider).
//   3. Library init: WorkManager no longer starts from a provider at process start (manifest), but on demand inside a try.
// After `launch.safeModeAfter` failed starts in a row (os.json, default 2) the next start opens RecoveryActivity instead of the OS:
// Update now (the APK feed, through Android's installer), Send log, Start in safe mode, Start normally. RecoveryActivity runs in
// its own process (`:recovery`), where no provider of the main process and no Rust code runs; the launcher icon's long-press
// shortcut and a notice open it even when the main process cannot start at all.

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.SystemClock
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.io.PrintWriter
import java.io.RandomAccessFile
import java.io.StringWriter
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

object CrashGuard {
  const val TAG = "BosCrashGuard"
  const val RECOVERY_CHANNEL = "bos-recovery"
  const val NOTICE_ID = 7101
  /** os.json `launch` defaults (battalion-host boot.rs LaunchSettings). */
  const val DEFAULT_SAFE_MODE_AFTER = 2
  const val DEFAULT_HEALTHY_AFTER_MS = 10_000L
  /** The most of the OS log the recovery screen reads, shows and sends (an Intent's extras must stay well under 1 MB). */
  const val LOG_TAIL_BYTES = 64 * 1024

  sealed class Decision {
    /** Too many failed starts in a row: open the recovery screen, not the OS. */
    data class Recover(val failedBefore: Int) : Decision()
    data class Start(val safeMode: Boolean, val failedBefore: Int) : Decision()
  }

  @Volatile private var app: Context? = null
  /** This process counted its start (only one count per process, however often MainActivity is built again). */
  @Volatile private var counted = false
  @Volatile private var healthy = false
  /** The plan of this process's start, for MainActivity (the safe-mode notice). */
  @Volatile var started: Decision.Start? = null
    private set

  fun context(): Context? = app

  fun home(ctx: Context): File = PcNotices.home(ctx)
  fun bootJson(ctx: Context): File = File(home(ctx), "boot.json")
  fun osLog(ctx: Context): File = File(File(home(ctx), "logs"), "os.log")

  private fun launch(ctx: Context): JSONObject? =
    try { JSONObject(File(home(ctx), "os.json").readText()).optJSONObject("launch") } catch (_: Throwable) { null }

  fun safeModeAfter(ctx: Context): Int = launch(ctx)?.optInt("safeModeAfter", DEFAULT_SAFE_MODE_AFTER)?.coerceAtLeast(0) ?: DEFAULT_SAFE_MODE_AFTER
  fun healthyAfterMs(ctx: Context): Long = launch(ctx)?.optLong("healthyAfterMs", DEFAULT_HEALTHY_AFTER_MS)?.coerceAtLeast(0) ?: DEFAULT_HEALTHY_AFTER_MS

  /** The record as it is now; a missing or torn file reads as empty (it must never stop a start). */
  fun read(ctx: Context): JSONObject = try { JSONObject(bootJson(ctx).readText()) } catch (_: Throwable) { JSONObject() }

  private fun write(ctx: Context, rec: JSONObject) {
    val f = bootJson(ctx)
    f.parentFile?.mkdirs()
    val tmp = File(f.path + ".tmp")
    tmp.writeText(rec.toString())
    if (!tmp.renameTo(f)) { f.delete(); tmp.renameTo(f) }
  }

  private fun failedBefore(rec: JSONObject): Int = if (rec.optBoolean("healthy")) 0 else rec.optInt("failures", 0)

  private fun version(ctx: Context): String = try { ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName ?: "" } catch (_: Throwable) { "" }

  /** BosApp.attachBaseContext, the earliest our code runs (before any provider): the handler, in the OS's own process only. */
  fun install(application: Application, base: Context) {
    app = base
    if (Application.getProcessName() != base.packageName) return
    val prev = Thread.getDefaultUncaughtExceptionHandler()
    Thread.setDefaultUncaughtExceptionHandler { t, e ->
      try { onCrash(base, t, e) } catch (_: Throwable) {}
      prev?.uncaughtException(t, e) ?: run { Process.killProcess(Process.myPid()); System.exit(10) }
    }
  }

  private fun onCrash(ctx: Context, t: Thread, e: Throwable) {
    val sw = StringWriter()
    e.printStackTrace(PrintWriter(sw))
    line(ctx, "CRASH (Java) in thread '${t.name}': $sw")
    if (counted || healthy) return
    // Not counted yet: the crash came before MainActivity was built (Application, a provider, a background start). Count it while the
    // process is still starting, so a build that dies before any of our activities still reaches the recovery path.
    val sinceStart = SystemClock.elapsedRealtime() - Process.getStartElapsedRealtime()
    if (sinceStart > healthyAfterMs(ctx)) return
    val rec = read(ctx)
    val failures = failedBefore(rec) + 1
    write(ctx, record(ctx, failures, safeMode = false))
    counted = true
    val after = safeModeAfter(ctx)
    if (after > 0 && failures >= after) {
      notifyRecovery(ctx, failures)
      // The person usually just tapped the icon: Android lets a just-launched app open an activity, so the recovery screen
      // (another process, which this crash does not take down) opens at once. Where Android refuses, the notice and the
      // icon's long-press shortcut remain.
      try {
        ctx.startActivity(Intent(ctx, RecoveryActivity::class.java).putExtra(RecoveryActivity.EXTRA_MODE, RecoveryActivity.MODE_RECOVER).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
      } catch (e: Throwable) {
        Log.w(TAG, "recovery screen not opened: ${e.message}")
      }
    }
  }

  private fun record(ctx: Context, failures: Int, safeMode: Boolean): JSONObject =
    JSONObject().put("failures", failures).put("pid", Process.myPid()).put("start", Process.getStartElapsedRealtime().toString())
      .put("version", version(ctx)).put("healthy", false).put("safeMode", safeMode).put("held", JSONObject.NULL)

  /**
   * A start of the OS begins (BosComponentFactory, when Android builds MainActivity). Counts it as failed until it proves otherwise,
   * or answers Recover without counting. The recovery screen's choice ("choice": "safe" or "normal") is used once here.
   */
  @Synchronized fun begin(ctx: Context): Decision {
    started?.let { return it }
    val rec = read(ctx)
    val before = failedBefore(rec)
    val choice = rec.optString("choice", "")
    val after = safeModeAfter(ctx)
    if (choice.isEmpty() && after > 0 && before >= after) {
      line(ctx, "start: $before failed starts in a row; opening the recovery screen")
      return Decision.Recover(before)
    }
    val safe = choice == "safe"
    // "Start normally" is a fresh try; safe mode keeps counting, so a safe start that fails too opens the recovery screen again.
    val base = if (choice == "normal") 0 else before
    write(ctx, record(ctx, base + 1, safe))
    counted = true
    line(ctx, "start: counted (failed before: $before${if (safe) ", SAFE MODE chosen on the recovery screen" else ""})")
    return Decision.Start(safe, before).also { started = it }
  }

  /** The recovery screen's choice for the next start. */
  fun choose(ctx: Context, safe: Boolean) {
    val rec = read(ctx)
    write(ctx, rec.put("choice", if (safe) "safe" else "normal"))
    line(ctx, "recovery: the person chose to start ${if (safe) "in safe mode" else "normally"}")
  }

  /** The shell drew: healthy once the OS ran on for `launch.healthyAfterMs`. */
  fun shellDrew(ctx: Context) {
    if (healthy) return
    Handler(Looper.getMainLooper()).postDelayed({ settle(ctx, true) }, healthyAfterMs(ctx))
  }

  /** The person left the OS (MainActivity stopped): not a failed start. */
  fun left(ctx: Context) = settle(ctx, false)

  @Synchronized private fun settle(ctx: Context, isHealthy: Boolean) {
    if (!counted || healthy) return
    val rec = read(ctx)
    if (rec.optInt("pid") != Process.myPid()) return
    if (rec.optInt("failures") == 0 && rec.optBoolean("healthy") == isHealthy) return
    rec.put("failures", 0)
    if (isHealthy) rec.put("healthy", true)
    write(ctx, rec)
    if (isHealthy) healthy = true
    line(ctx, if (isHealthy) "start: healthy" else "start: left by the person before healthy (not a failed start)")
  }

  /** One timestamped line in the OS log (the same file as the Rust side's oslog.rs), and logcat. */
  fun line(ctx: Context, msg: String) {
    Log.i(TAG, msg)
    try {
      val f = osLog(ctx)
      f.parentFile?.mkdirs()
      val fmt = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.ROOT).apply { timeZone = TimeZone.getTimeZone("UTC") }
      f.appendText("${fmt.format(Date())} [${Process.myPid()}] $msg\n")
    } catch (_: Throwable) {}
  }

  /** The last `LOG_TAIL_BYTES` of the OS log. */
  fun logTail(ctx: Context): String = try {
    RandomAccessFile(osLog(ctx), "r").use { f ->
      val n = minOf(f.length(), LOG_TAIL_BYTES.toLong())
      f.seek(f.length() - n)
      val b = ByteArray(n.toInt())
      f.readFully(b)
      String(b, Charsets.UTF_8)
    }
  } catch (_: Throwable) { "" }

  private fun channel(ctx: Context): NotificationManager {
    val nm = ctx.getSystemService(NotificationManager::class.java)
    if (nm.getNotificationChannel(RECOVERY_CHANNEL) == null) {
      nm.createNotificationChannel(NotificationChannel(RECOVERY_CHANNEL, "BattalionOS recovery", NotificationManager.IMPORTANCE_HIGH))
    }
    return nm
  }

  private fun notice(ctx: Context, title: String, text: String, mode: String) {
    try {
      val nm = channel(ctx)
      val open = Intent(ctx, RecoveryActivity::class.java).putExtra(RecoveryActivity.EXTRA_MODE, mode).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
      val pi = PendingIntent.getActivity(ctx, mode.hashCode(), open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
      @Suppress("DEPRECATION")
      val b = if (Build.VERSION.SDK_INT >= 26) android.app.Notification.Builder(ctx, RECOVERY_CHANNEL) else android.app.Notification.Builder(ctx)
      val n = b.setSmallIcon(ctx.applicationInfo.icon).setContentTitle(title).setContentText(text)
        .setStyle(android.app.Notification.BigTextStyle().bigText(text)).setContentIntent(pi).setAutoCancel(true).build()
      nm.notify(NOTICE_ID, n)
    } catch (e: Throwable) {
      Log.w(TAG, "notice not shown: ${e.message}")
    }
  }

  /** A crash before any activity reached the threshold: the next tap on the icon may die the same way, so a notice opens recovery. */
  private fun notifyRecovery(ctx: Context, failures: Int) =
    notice(ctx, "BattalionOS could not start", "It stopped $failures times in a row while starting. Tap to update it, send the log or start it again.", RecoveryActivity.MODE_RECOVER)

  /** Safe mode began (the person's choice on the recovery screen). */
  fun notifySafeMode(ctx: Context, failedBefore: Int) =
    notice(ctx, "BattalionOS restarted after a problem", "It did not start properly $failedBefore times in a row, so it started in safe mode: no app was started on its own. Tap to see what happened.", RecoveryActivity.MODE_NOTICE)

  /** BOS-AND-SAFE-1 proof builds only (gradle property bosCrashTest; empty in every release build). */
  fun crashTest(layer: String) {
    if (BuildConfig.CRASH_TEST == layer) throw IllegalStateException("BOS-AND-SAFE-1 crash test: a forced failure in the $layer layer")
  }
}
