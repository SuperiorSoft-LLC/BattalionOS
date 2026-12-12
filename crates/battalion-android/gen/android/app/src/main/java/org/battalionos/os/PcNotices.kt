package org.battalionos.os

// PUSH-1: notices from the paired PC reach this phone while BattalionOS is closed (design: push-1 DESIGN.md).
// The PC holds a queue per phone (`GET /v1/notices`, `POST /v1/notices/ack`). This side fetches it in the background:
//   - by default a WorkManager job every `pcRepo.noticeMinutes` (15, Android's floor) while there is a network: it survives the
//     app being closed or swiped away and the phone restarting, and costs one request per PC each time;
//   - opt-in ("Check every minute", Armory > Your PC): a foreground service that does the same every `pcRepo.fastNoticeSeconds`
//     (60) and keeps one quiet notice in the status bar.
// The fetch and the ack go through the OS's own Rust over JNI (battalion-android notices_jni.rs -> pcsource.rs): the same pinned
// TLS 1.3, endpoints and device secret as the Armory, nothing kept in Kotlin. Each notice is shown, THEN acked, so a crash in
// between shows it again (its tag replaces the shown one) rather than losing it. A tap opens MainActivity with the notice's route
// (`pc:<appId>`: Armory > Your PC; `app:<id>`: that app; REMOTE-APPROVE-1 `approve:<rid>`: the approval sheet), which hands it to
// the shell over `bosNotices`. A `pc.approvalClosed` notice dismisses the shown approval notice with the same tag.
// OS-APPROVE-REMOTE-1 (PM decision 12-08): while any approval from the PC is pending (a `pc.approval` notice shown, not yet
// closed, not past `pcRepo.approvalRequestTtlMs`), the phone checks every `fastNoticeSeconds` with the same foreground service,
// then drops back to the WorkManager period by itself. The PC sends `pc.approvalClosed` to every phone, the answering one too,
// when a request is answered or expires.

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.TimeUnit

object PcNotices {
  const val TAG = "BosPcNotices"
  const val CHANNEL = "bos-pc-notices"
  const val WATCH_CHANNEL = "bos-pc-watch"
  const val WORK = "bos-pc-notices"
  const val ACTION_OPEN = "org.battalionos.os.PC_NOTICE_OPEN"
  const val EXTRA_ROUTE = "route"
  private const val PREFS = "bos-pc-notices"
  private const val FAST = "fast"
  /** OS-APPROVE-REMOTE-1: the pending approval tags, `{tag: expiresAt}` (ms). */
  private const val PENDING = "approvalsPending"
  private const val WATCH_ID = 7101

  private val loaded: Boolean by lazy {
    try { System.loadLibrary("battalion_android_lib"); true } catch (e: Throwable) { Log.w(TAG, "native library: ${e.message}"); false }
  }

  /** `<home>`: the JSON array of notices every paired PC holds for this phone (`[]` when none is reachable). */
  @JvmStatic private external fun nativeFetch(home: String): String
  /** Acks `ids` (a JSON array) on PC `pc`; how many it removed. */
  @JvmStatic private external fun nativeAck(home: String, pc: String, ids: String): Int
  /** COLL-SYNC-6: runs the collection rounds the fetched notices (`notices`, a JSON array) ask for; `{"outcomes":[...],"ack":[{"pc","id"}]}`. */
  @JvmStatic private external fun nativeSync(home: String, notices: String): String

  /** The OS home: Tauri's app data dir (`Context.dataDir`) + `/os`, as battalion-android lib.rs sets it. */
  fun home(ctx: Context): File = File(ctx.dataDir, "os")

  private fun pcRepo(ctx: Context): JSONObject? = try {
    JSONObject(File(home(ctx), "os.json").readText())
  } catch (_: Exception) { null }

  /** No paired PC: nothing to ask (the job then costs one file read). */
  fun paired(ctx: Context): Boolean = pcRepo(ctx)?.optJSONObject("armory")?.optJSONArray("pcSources")?.length()?.let { it > 0 } ?: false

  private fun setting(ctx: Context, key: String, def: Long, min: Long): Long =
    maxOf(min, pcRepo(ctx)?.optJSONObject("pcRepo")?.optLong(key, def) ?: def)

  fun noticeMinutes(ctx: Context): Long = setting(ctx, "noticeMinutes", 15, 15)
  fun fastSeconds(ctx: Context): Long = setting(ctx, "fastNoticeSeconds", 60, 15)

  fun permitted(ctx: Context): Boolean =
    (Build.VERSION.SDK_INT < 33 || ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) &&
      NotificationManagerCompat.from(ctx).areNotificationsEnabled()

  fun fast(ctx: Context): Boolean = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(FAST, false)

  fun approvalTtlMs(ctx: Context): Long = setting(ctx, "approvalRequestTtlMs", 12 * 60 * 60_000L, 60_000L)

  /** OS-APPROVE-REMOTE-1: the pending approval tags, expired ones dropped. */
  private fun pending(ctx: Context): JSONObject {
    val raw = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(PENDING, null)
    val o = try { if (raw == null) JSONObject() else JSONObject(raw) } catch (_: Exception) { JSONObject() }
    val now = System.currentTimeMillis()
    val out = JSONObject()
    for (k in o.keys()) if (o.optLong(k, 0) > now) out.put(k, o.optLong(k))
    return out
  }

  private fun savePending(ctx: Context, o: JSONObject) {
    ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(PENDING, o.toString()).apply()
  }

  /** OS-APPROVE-REMOTE-1: an approval from the PC waits for an answer: check every minute. */
  fun approvalsPending(ctx: Context): Boolean = pending(ctx).length() > 0

  /** The foreground check runs: opted in, or an approval is pending. */
  fun watching(ctx: Context): Boolean = fast(ctx) || approvalsPending(ctx)

  /** The background job (kept when already scheduled with the same period; a changed noticeMinutes replaces it). */
  fun schedule(ctx: Context) {
    val minutes = noticeMinutes(ctx)
    val req = PeriodicWorkRequestBuilder<PcNoticeWorker>(minutes, TimeUnit.MINUTES)
      .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
      .addTag("every-$minutes")
      .build()
    val wm = WorkManager.getInstance(ctx)
    val same = try { wm.getWorkInfosForUniqueWork(WORK).get().any { it.tags.contains("every-$minutes") && !it.state.isFinished } } catch (_: Exception) { false }
    wm.enqueueUniquePeriodicWork(WORK, if (same) ExistingPeriodicWorkPolicy.KEEP else ExistingPeriodicWorkPolicy.UPDATE, req)
    if (watching(ctx)) startWatch(ctx)
  }

  /** "Check every minute" on or off. */
  fun setFast(ctx: Context, on: Boolean) {
    ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(FAST, on).apply()
    if (on || approvalsPending(ctx)) startWatch(ctx) else ctx.stopService(Intent(ctx, PcWatchService::class.java))
  }

  private fun startWatch(ctx: Context) {
    try { ContextCompat.startForegroundService(ctx, Intent(ctx, PcWatchService::class.java)) } catch (e: Exception) { Log.w(TAG, "watch: ${e.message}") }
  }

  fun state(ctx: Context): JSONObject =
    JSONObject().put("ev", "state").put("fast", fast(ctx)).put("approvalsPending", approvalsPending(ctx)).put("permitted", permitted(ctx)).put("minutes", noticeMinutes(ctx)).put("fastSeconds", fastSeconds(ctx))

  private fun channels(ctx: Context) {
    if (Build.VERSION.SDK_INT < 26) return
    val nm = ctx.getSystemService(NotificationManager::class.java)
    if (nm.getNotificationChannel(CHANNEL) == null) nm.createNotificationChannel(NotificationChannel(CHANNEL, "From your PC", NotificationManager.IMPORTANCE_DEFAULT))
    if (nm.getNotificationChannel(WATCH_CHANNEL) == null) nm.createNotificationChannel(NotificationChannel(WATCH_CHANNEL, "Checking your PC", NotificationManager.IMPORTANCE_MIN))
  }

  @Synchronized
  fun runOnce(ctx: Context): Int {
    if (!paired(ctx) || !loaded) return 0
    val list = try { JSONArray(nativeFetch(home(ctx).path)) } catch (e: Throwable) { Log.w(TAG, "fetch: ${e.message}"); return 0 }
    if (list.length() == 0) return 0
    channels(ctx)
    // COLL-SYNC-6: a `pc.collection` notice runs one sync round (same job, both the WorkManager and the 60 s mode; no new
    // service). It is then acked without a notification; when the PC was unreachable it stays on the PC for the next run.
    val synced = HashSet<String>()
    if ((0 until list.length()).any { list.optJSONObject(it)?.optString("kind") == "pc.collection" }) {
      try {
        val ack = JSONObject(nativeSync(home(ctx).path, list.toString())).optJSONArray("ack") ?: JSONArray()
        for (i in 0 until ack.length()) ack.optJSONObject(i)?.let { synced.add(it.optString("pc") + "|" + it.optString("id")) }
      } catch (e: Throwable) { Log.w(TAG, "collection sync: ${e.message}") }
    }
    val shown = HashMap<String, JSONArray>()
    for (i in 0 until list.length()) {
      val n = list.optJSONObject(i) ?: continue
      if (n.optString("kind") == "pc.collection") {
        if (synced.contains(n.optString("pc") + "|" + n.optString("id"))) shown.getOrPut(n.optString("pc")) { JSONArray() }.put(n.optString("id"))
        continue
      }
      // Notices off for BattalionOS: nothing is acked, so they show once the person allows them (until the PC's TTL).
      if (!show(ctx, n)) continue
      shown.getOrPut(n.optString("pc")) { JSONArray() }.put(n.optString("id"))
    }
    for ((pc, ids) in shown) {
      try { nativeAck(home(ctx).path, pc, ids.toString()) } catch (e: Throwable) { Log.w(TAG, "ack: ${e.message}") }
    }
    Log.i(TAG, "shown ${shown.values.sumOf { it.length() }} of ${list.length()}")
    // OS-APPROVE-REMOTE-1: an approval came in: check every minute until it is closed.
    if (approvalsPending(ctx)) startWatch(ctx)
    return shown.values.sumOf { it.length() }
  }

  private fun opt(o: JSONObject, k: String): String? = if (o.has(k) && !o.isNull(k)) o.optString(k).takeIf { it.isNotEmpty() } else null

  private fun show(ctx: Context, n: JSONObject): Boolean {
    val id = n.optString("id")
    val tag = "pc:" + (opt(n, "tag") ?: id)
    // REMOTE-APPROVE-1 / OS-APPROVE-REMOTE-1: the request (any kind) was answered, or expired: its shown notice goes, nothing is shown.
    if (n.optString("kind") == "pc.approvalClosed") {
      NotificationManagerCompat.from(ctx).cancel(tag, 0)
      savePending(ctx, pending(ctx).also { it.remove(tag) })
      return true
    }
    // OS-APPROVE-REMOTE-1: remember the pending approval (fast checks until it is closed or expires), even when notices are off.
    if (n.optString("kind") == "pc.approval") {
      savePending(ctx, pending(ctx).put(tag, System.currentTimeMillis() + approvalTtlMs(ctx)))
    }
    if (!permitted(ctx)) return false
    val open = Intent(ctx, MainActivity::class.java).setAction(ACTION_OPEN).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    opt(n, "route")?.let { open.putExtra(EXTRA_ROUTE, it) }
    val pi = PendingIntent.getActivity(ctx, tag.hashCode(), open, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    val text = n.optString("text")
    val b = NotificationCompat.Builder(ctx, CHANNEL)
      .setSmallIcon(ctx.applicationInfo.icon)
      .setContentTitle(n.optString("title"))
      .setContentText(text)
      .setStyle(NotificationCompat.BigTextStyle().bigText(text))
      .setSubText(opt(n, "pcName") ?: "Your PC")
      .setWhen(n.optLong("at", System.currentTimeMillis()))
      .setShowWhen(true)
      .setContentIntent(pi)
      .setAutoCancel(true)
    return try { NotificationManagerCompat.from(ctx).notify(tag, 0, b.build()); true } catch (_: SecurityException) { false }
  }

  /** The foreground service's own notice (minimum importance: no sound, no icon in the status bar on most phones). */
  fun watchNotice(ctx: Context): android.app.Notification {
    channels(ctx)
    val open = PendingIntent.getActivity(ctx, WATCH_ID, Intent(ctx, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
    val approval = !fast(ctx)
    return NotificationCompat.Builder(ctx, WATCH_CHANNEL)
      .setSmallIcon(ctx.applicationInfo.icon)
      .setContentTitle(if (approval) "An approval from your PC is waiting" else "Checking your PC for notices")
      .setContentText(if (approval) "Checking every ${fastSeconds(ctx)} seconds until it is answered." else "Every ${fastSeconds(ctx)} seconds. Turn it off in Armory > Your PC.")
      .setContentIntent(open)
      .setOngoing(true)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .build()
  }

  const val WATCH_NOTICE_ID = WATCH_ID
}

/** The default path: WorkManager runs this every `pcRepo.noticeMinutes` while there is a network. */
class PcNoticeWorker(ctx: Context, params: WorkerParameters) : Worker(ctx, params) {
  override fun doWork(): Result {
    PcNotices.runOnce(applicationContext)
    return Result.success()
  }
}

/** "Check every minute": the same fetch every `pcRepo.fastNoticeSeconds`, as a foreground service with one quiet notice. */
class PcWatchService : Service() {
  private var thread: HandlerThread? = null
  private var handler: Handler? = null
  private val tick = object : Runnable {
    override fun run() {
      PcNotices.runOnce(applicationContext)
      // OS-APPROVE-REMOTE-1: not opted in and no approval pending any more: back to the WorkManager period.
      if (!PcNotices.watching(applicationContext)) { stopSelf(); return }
      handler?.postDelayed(this, PcNotices.fastSeconds(applicationContext) * 1000)
    }
  }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (!PcNotices.watching(this)) { stopSelf(); return START_NOT_STICKY }
    val n = PcNotices.watchNotice(this)
    try {
      if (Build.VERSION.SDK_INT >= 34) startForeground(PcNotices.WATCH_NOTICE_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
      else startForeground(PcNotices.WATCH_NOTICE_ID, n)
    } catch (e: Exception) {
      Log.w(PcNotices.TAG, "foreground: ${e.message}")
      stopSelf()
      return START_NOT_STICKY
    }
    if (thread == null) {
      thread = HandlerThread("bos-pc-watch").also { it.start() }
      handler = Handler(thread!!.looper).also { it.post(tick) }
    }
    return START_STICKY
  }

  override fun onDestroy() {
    handler?.removeCallbacksAndMessages(null)
    thread?.quitSafely()
    thread = null
    handler = null
    super.onDestroy()
  }
}

/** After a restart: WorkManager keeps its own job; the opt-in service is started again when it was on. */
class PcNoticesBootReceiver : BroadcastReceiver() {
  override fun onReceive(ctx: Context, i: Intent) {
    if (i.action != Intent.ACTION_BOOT_COMPLETED && i.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
    // BOS-AND-SAFE-1: WorkManager starts on demand; a broken one must not crash the process at boot.
    try { PcNotices.schedule(ctx) } catch (e: Throwable) { Log.w(PcNotices.TAG, "schedule after ${i.action}: $e") }
  }
}
