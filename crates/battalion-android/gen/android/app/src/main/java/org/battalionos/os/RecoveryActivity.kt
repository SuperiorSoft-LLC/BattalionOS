package org.battalionos.os

// BOS-AND-SAFE-1: the recovery screen. It runs in its own process (`:recovery` in the manifest): no provider of the OS's process,
// no Tauri and no Rust code, only the Android framework, so it opens even when the OS crashes on every start. Reached by:
//   - a start after `launch.safeModeAfter` failed starts in a row (BosComponentFactory builds RecoveryTrampoline instead of MainActivity);
//   - the notice the crash guard posts when the OS dies before any activity (CrashGuard.notifyRecovery);
//   - the launcher icon's long-press shortcut "Recovery" (res/xml/shortcuts.xml), which needs nothing of the OS's process;
//   - the safe-mode notice ("BattalionOS restarted after a problem"), in MODE_NOTICE.
// Update now reads the same APK feed as the OS (os-feed.json, BuildConfig.OS_FEED_URL), downloads the APK into the OS's own storage,
// checks its sha256, and hands it to OsUpdate.install: the same checks (same package, newer, same signing certificate) and Android's
// own installer confirm.

import android.app.Activity
import android.app.ActivityManager
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.os.Build
import android.os.Bundle
import android.os.Process
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

class RecoveryActivity : Activity() {
  companion object {
    const val EXTRA_MODE = "org.battalionos.os.RECOVERY_MODE"
    const val MODE_RECOVER = "recover"
    const val MODE_NOTICE = "notice"
    /** Bounds of the recovery update (the feed is a few hundred bytes; the APK tens of MB). */
    const val FEED_MAX_BYTES = 64 * 1024
    const val APK_MAX_BYTES = 512L * 1024 * 1024
    const val NET_TIMEOUT_MS = 20_000
  }

  private lateinit var status: TextView
  private lateinit var updateButton: Button
  @Volatile private var updating = false

  private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

  private fun text(s: String, size: Float, bold: Boolean = false, color: Int = Color.WHITE) = TextView(this).apply {
    this.text = s
    textSize = size
    setTextColor(color)
    if (bold) setTypeface(typeface, Typeface.BOLD)
    setPadding(0, dp(6), 0, dp(6))
  }

  private fun button(label: String, onClick: () -> Unit) = Button(this).apply {
    text = label
    isAllCaps = false
    setOnClickListener { onClick() }
    layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { topMargin = dp(8) }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val mode = intent?.getStringExtra(EXTRA_MODE) ?: MODE_RECOVER
    val rec = CrashGuard.read(this)
    val failures = rec.optInt("failures", 0)
    val log = CrashGuard.logTail(this)
    val lastFailure = log.lines().lastOrNull { it.contains("CRASH") || it.contains("PANIC") }?.substringAfter("] ")?.take(400)
    val col = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      setPadding(dp(24), dp(32), dp(24), dp(24))
    }
    val notice = mode == MODE_NOTICE
    col.addView(text(if (notice) "BattalionOS restarted after a problem" else "BattalionOS could not start", 24f, bold = true))
    col.addView(text(
      if (notice) "It did not start properly ${maxOf(failures - 1, 1)} times in a row, so it started in safe mode: no app was started on its own. Open BattalionOS again later for a normal start."
      else if (failures > 0) "It stopped $failures times in a row while starting. You can update it, send the log to the developers, or start it again."
      else "You can update BattalionOS, send its log to the developers, or start it again.",
      16f))
    if (lastFailure != null) col.addView(text("Last problem: $lastFailure", 13f, color = Color.parseColor("#b0b4bc")))
    status = text("", 15f, color = Color.parseColor("#8ab4f8"))
    updateButton = button("Update now") { update() }
    col.addView(updateButton)
    col.addView(button("Send log") { sendLog() })
    if (!notice) {
      col.addView(button("Start in safe mode (no app starts on its own)") { start(true) })
      col.addView(button("Start normally") { start(false) })
    } else {
      col.addView(button("Close") { finish() })
    }
    col.addView(status)
    setContentView(ScrollView(this).apply { setBackgroundColor(Color.parseColor("#0e0f12")); addView(col) })
    statusOf(intent)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    statusOf(intent)
  }

  /** Android's installer answers here while recovering (OsUpdate.install was given this activity). */
  private fun statusOf(i: Intent?) {
    if (i?.action == OsUpdate.ACTION_STATUS) {
      bindInstaller()
      OsUpdate.status(this, i)
    }
  }

  private fun say(s: String) = runOnUiThread { status.text = s }

  private fun bindInstaller() {
    OsUpdate.toShell = { o ->
      val msg = when {
        o.optBoolean("ok") -> "BattalionOS is updated."
        o.optBoolean("pending") -> "Android is installing the update; confirm it in Android's window."
        else -> o.optString("error", "The update did not install.")
      }
      if (!o.optBoolean("pending")) updating = false
      say(msg)
    }
  }

  private fun update() {
    if (updating) return
    updating = true
    bindInstaller()
    say("Reading the update feed…")
    val ctx = applicationContext
    Thread {
      try {
        val why = updateFromFeed()
        if (why != null) { updating = false; say(why) }
      } catch (e: Exception) {
        updating = false
        say("The update could not be downloaded: ${e.message ?: e.javaClass.simpleName}. Check the network and try again.")
      }
    }.start()
  }

  /** Feed, download, hand-off to the installer; a plain reason when it stops before the installer. */
  private fun updateFromFeed(): String? {
    val feedUrl = BuildConfig.OS_FEED_URL
    if (!feedUrl.startsWith("https://")) return "This build has no update feed."
    val feed = JSONObject(String(fetch(feedUrl, FEED_MAX_BYTES.toLong(), null), Charsets.UTF_8))
    val version = feed.optString("version")
    val code = feed.optLong("versionCode", 0)
    val apkUrl = feed.optString("url")
    val sha = feed.optString("sha256").trim().lowercase()
    if (!apkUrl.startsWith("https://") || !Regex("[0-9a-f]{64}").matches(sha)) return "The update feed is not readable right now; try again later."
    val mine = packageManager.getPackageInfo(packageName, 0)
    @Suppress("DEPRECATION")
    val myCode = if (Build.VERSION.SDK_INT >= 28) mine.longVersionCode else mine.versionCode.toLong()
    CrashGuard.line(this, "recovery: feed $feedUrl offers $version ($code); this is ${mine.versionName} ($myCode)")
    if (code <= myCode) return "BattalionOS ${mine.versionName} is the newest on the update feed (it offers $version). Send the log so the developers can fix it."
    say("Downloading BattalionOS $version…")
    val dir = File(CrashGuard.home(this), "staging").apply { mkdirs() }
    val apk = File(dir, "BattalionOS-recovery.apk")
    val md = MessageDigest.getInstance("SHA-256")
    fetch(apkUrl, APK_MAX_BYTES, apk) { b, n -> md.update(b, 0, n) }
    val got = md.digest().joinToString("") { "%02x".format(it) }
    if (got != sha) { apk.delete(); return "The downloaded update does not match the update feed, so it was not installed." }
    CrashGuard.line(this, "recovery: downloaded $version (sha256 ok); handing it to Android's installer")
    say("Installing BattalionOS $version…")
    OsUpdate.install(this, apk.path, sha, RecoveryActivity::class.java)
    return null
  }

  /** GET `url` (redirects followed, https only), at most `max` bytes: into `dest` when given (with `chunk` per block), else returned. */
  private fun fetch(url: String, max: Long, dest: File?, chunk: ((ByteArray, Int) -> Unit)? = null): ByteArray {
    var u = URL(url)
    repeat(5) {
      val c = u.openConnection() as HttpURLConnection
      c.connectTimeout = NET_TIMEOUT_MS
      c.readTimeout = NET_TIMEOUT_MS
      c.instanceFollowRedirects = false
      c.setRequestProperty("User-Agent", "BattalionOS-recovery")
      try {
        val code = c.responseCode
        if (code in 300..399) {
          val next = URL(u, c.getHeaderField("Location") ?: throw IllegalStateException("redirect without a location"))
          if (next.protocol != "https") throw IllegalStateException("the update moved to a non-https address")
          u = next
          return@repeat
        }
        if (code != 200) throw IllegalStateException("HTTP $code from ${u.host}")
        val out = java.io.ByteArrayOutputStream()
        val sink = dest?.outputStream()
        try {
          c.inputStream.use { s ->
            val buf = ByteArray(64 * 1024)
            var total = 0L
            while (true) {
              val n = s.read(buf)
              if (n <= 0) break
              total += n
              if (total > max) throw IllegalStateException("the download is larger than expected")
              if (sink != null) { sink.write(buf, 0, n); chunk?.invoke(buf, n) } else out.write(buf, 0, n)
            }
          }
        } finally { sink?.close() }
        return out.toByteArray()
      } finally { c.disconnect() }
    }
    throw IllegalStateException("too many redirects")
  }

  private fun sendLog() {
    val v = try { packageManager.getPackageInfo(packageName, 0).versionName } catch (_: PackageManager.NameNotFoundException) { "?" }
    val body = buildString {
      append("BattalionOS $v on Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT}), ${Build.MANUFACTURER} ${Build.MODEL}\n")
      append("boot.json: ${CrashGuard.read(this@RecoveryActivity)}\n\n")
      append(CrashGuard.logTail(this@RecoveryActivity).ifEmpty { "(the OS log is empty)" })
    }
    val send = Intent(Intent.ACTION_SEND).setType("text/plain")
      .putExtra(Intent.EXTRA_SUBJECT, "BattalionOS $v log")
      .putExtra(Intent.EXTRA_TEXT, body)
    try { startActivity(Intent.createChooser(send, "Send the BattalionOS log")) } catch (e: Exception) { say("No app on this phone can send the log: ${e.message}") }
  }

  /** Start the OS again: the choice goes to its crash guard, any running OS process of ours ends, and MainActivity opens fresh. */
  private fun start(safe: Boolean) {
    CrashGuard.choose(this, safe)
    val am = getSystemService(ActivityManager::class.java)
    for (p in am.runningAppProcesses.orEmpty()) {
      if (p.uid == Process.myUid() && p.pid != Process.myPid()) Process.killProcess(p.pid)
    }
    startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK))
    finish()
  }
}
