package org.battalionos.os

import android.graphics.Color
import android.os.Bundle
import android.view.View
import android.webkit.WebView
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import org.json.JSONObject
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  companion object {
    /** PCREPO-5: the longest pairing link taken (a real one is well under 2 KB); the shell's MAX_PAIR_TEXT. */
    const val MAX_PAIR_TEXT = 4096
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    // The shell is dark: light status and navigation bar icons.
    enableEdgeToEdge(SystemBarStyle.dark(Color.TRANSPARENT), SystemBarStyle.dark(Color.TRANSPARENT))
    super.onCreate(savedInstanceState)
    // AND-UI-1: nothing of the shell is drawn under the status bar, the gesture or navigation bar, or a display cutout. The content
    // view is padded by those insets; the bars show over the OS's own background colour.
    val root = findViewById<View>(android.R.id.content)
    root.setBackgroundColor(Color.parseColor("#0e0f12"))
    ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime())
      v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      WindowInsetsCompat.CONSUMED
    }
    statusOf(intent)
    // PUSH-1: the background job for the paired PC's notices (kept when already scheduled), and "Check every minute" when on.
    // BOS-AND-SAFE-1: WorkManager starts here on demand (BosApp); a broken one costs the PC's notices, never the start.
    val ctx = applicationContext
    Thread { try { PcNotices.schedule(ctx) } catch (e: Throwable) { CrashGuard.line(ctx, "PcNotices.schedule failed (WorkManager): $e") } }.start()
    // BOS-AND-SAFE-1: the person chose safe mode on the recovery screen: say so (the Rust side starts no app on its own).
    CrashGuard.started?.takeIf { it.safeMode }?.let { s ->
      CrashGuard.notifySafeMode(ctx, s.failedBefore)
      if (!PcNotices.permitted(ctx)) android.widget.Toast.makeText(this, "BattalionOS started in safe mode after a problem: no app was started on its own.", android.widget.Toast.LENGTH_LONG).show()
    }
    CrashGuard.crashTest("kotlin")
  }

  // BOS-AND-SAFE-1: the person left the OS before it counted as healthy: not a failed start.
  override fun onStop() {
    super.onStop()
    if (!isChangingConfigurations) CrashGuard.left(applicationContext)
  }

  // PHONE-CLOSE-X-1: the shell's own task was swiped away in Recents (the activity finishes; a rotation does not): its apps go too,
  // their slots ended and their workers stopped (ShellTask.kt). Android may kill the process first: the next start cleans up then.
  override fun onDestroy() {
    if (isFinishing && !isChangingConfigurations) ShellTask.closed(applicationContext)
    super.onDestroy()
  }

  // BOS-AND-SELFUPDATE-1: Android's installer answers here (OsUpdate.kt): its confirm, a failure, or, after the update, success,
  // which is also what opens BattalionOS again.
  override fun onNewIntent(intent: android.content.Intent) {
    super.onNewIntent(intent)
    statusOf(intent)
  }

  private fun statusOf(i: android.content.Intent?) {
    if (i?.action == OsUpdate.ACTION_STATUS) OsUpdate.status(this, i)
    // PUSH-1: a tapped notice from the PC: its route goes to the shell (now, or when it says hello on `bosNotices`).
    if (i?.action == PcNotices.ACTION_OPEN) {
      val route = i.getStringExtra(PcNotices.EXTRA_ROUTE)?.takeIf { it.length <= 512 } ?: ""
      val send = noticesToShell
      if (send != null) send(JSONObject().put("ev", "open").put("route", route)) else pendingRoute = route
    }
    pairLinkOf(i)?.let { link ->
      // PCREPO-5: kept until the shell takes it (op "hello"), or handed over now when the shell is already listening.
      val send = pairToShell
      if (send != null) send(JSONObject().put("ev", "pairLink").put("text", link)) else pendingPair = link
    }
    // DEV-INSTALL-1: a `.bosapp` opened with BattalionOS or shared to it: copied in, and the path goes to the shell (now, or on
    // its "hello" on `bosPackage`). The shell has the host check it and the person confirm; nothing installs here.
    if (pairLinkOf(i) == null && i?.action != PcNotices.ACTION_OPEN && i?.action != OsUpdate.ACTION_STATUS) {
      PackageIn.uriOf(i)?.let { uri ->
        val ctx = applicationContext
        Thread {
          val ev = PackageIn.take(ctx, uri)
          val send = packageToShell
          if (send != null) send(ev) else pendingPackage = ev
        }.start()
      }
    }
  }

  // DEV-INSTALL-1: the shell's channel for app packages (`bosPackage`): op "hello" takes the package that opened BattalionOS,
  // op "pick" opens Android's file picker (Armory > Install from file); each answers `{ev: "package", path, name}` or `{error}`.
  @Volatile private var pendingPackage: JSONObject? = null
  @Volatile private var packageToShell: ((JSONObject) -> Unit)? = null
  private val pickPackage = registerForActivityResult(androidx.activity.result.contract.ActivityResultContracts.OpenDocument()) { uri ->
    val send = packageToShell ?: return@registerForActivityResult
    if (uri == null) { send(JSONObject().put("ev", "package").put("cancelled", true)); return@registerForActivityResult }
    val ctx = applicationContext
    Thread { send(PackageIn.take(ctx, uri)) }.start()
  }

  // PCREPO-5: a `battalion://pair` link (the PC's QR read by the camera app). Only the text goes on: it is untrusted, so the shell
  // has the host check it (os_pc_pair_check) and the person confirm before anything pairs. Nothing here acts on it.
  @Volatile private var pendingPair: String? = null
  @Volatile private var pairToShell: ((JSONObject) -> Unit)? = null

  private fun pairLinkOf(i: android.content.Intent?): String? {
    if (i?.action != android.content.Intent.ACTION_VIEW) return null
    val d = i.data ?: return null
    if (d.scheme != "battalion" || d.host != "pair") return null
    val text = i.dataString ?: return null
    return if (text.length <= MAX_PAIR_TEXT) text else null
  }

  // PUSH-1: the shell's channel for the PC's notices on this phone (`bosNotices`): op "hello" (the state, and the route of a
  // tapped notice that opened BattalionOS), op "fast" {on} ("Check every minute"), op "permission" (Android 13+ asks once).
  @Volatile private var pendingRoute: String? = null
  @Volatile private var noticesToShell: ((JSONObject) -> Unit)? = null
  private val askNotices = registerForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) {
    noticesToShell?.invoke(PcNotices.state(this))
  }

  private fun askNoticesPermission() {
    if (android.os.Build.VERSION.SDK_INT >= 33 && !PcNotices.permitted(this)) askNotices.launch(android.Manifest.permission.POST_NOTIFICATIONS)
  }

  // AND-6 (f4f965ad): taps before the shell has drawn (the native splash, the still blank WebView) are recorded here in CSS px of
  // the WebView, and handed to the shell once over `bosBoot` (op "taps"), which replays the newest on the desktop.
  private val earlyTaps = org.json.JSONArray()
  @Volatile private var shellReady = false
  private var shellView: WebView? = null

  override fun dispatchTouchEvent(ev: android.view.MotionEvent): Boolean {
    if (!shellReady && ev.actionMasked == android.view.MotionEvent.ACTION_UP) {
      val at = IntArray(2)
      shellView?.getLocationOnScreen(at) ?: findViewById<View>(android.R.id.content).let { c ->
        c.getLocationOnScreen(at); at[0] += c.paddingLeft; at[1] += c.paddingTop
      }
      val d = resources.displayMetrics.density
      synchronized(earlyTaps) {
        earlyTaps.put(JSONObject().put("x", (ev.rawX - at[0]) / d).put("y", (ev.rawY - at[1]) / d).put("t", System.currentTimeMillis()))
      }
    }
    return super.dispatchTouchEvent(ev)
  }

  /** PHONE-PICKER-BUG-1: one event `o` to the shell page's channel `channel`, delivered even while the shell is hidden or frozen. */
  private fun toShellPage(channel: String, o: JSONObject) {
    val script = ShellPage.deliverScript(channel, o.toString())
    runOnUiThread { try { shellView?.evaluateJavascript(script, null) } catch (_: Exception) {} }
  }

  // AND-3: the shell's channel to the app slots. Only the shell page (its own origin, the main frame) gets `bosSlots`; app pages
  // never load in this WebView on a phone (each runs in its own slot process).
  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    shellView = webView
    // AND-6: the page area is the shell's dark colour from the start, not a blank white page before the HTML paints.
    webView.setBackgroundColor(Color.parseColor("#0e0f12"))
    if (!WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) return
    WebViewCompat.addWebMessageListener(webView, "bosBoot", setOf("http://tauri.localhost", "https://tauri.localhost")) { _, message, _, isMainFrame, reply ->
      if (!isMainFrame || message.data?.contains("\"taps\"") != true) return@addWebMessageListener
      if (!shellReady) CrashGuard.shellDrew(applicationContext)
      shellReady = true
      val taps = synchronized(earlyTaps) { earlyTaps.toString().also { while (earlyTaps.length() > 0) earlyTaps.remove(0) } }
      reply.postMessage("{\"taps\":$taps}")
    }
    // BOS-AND-SELFUPDATE-1: the shell's channel to the OS's own update (OsUpdate.kt): op "osInstall" {apk, sha256}.
    WebViewCompat.addWebMessageListener(webView, "bosUpdate", setOf("http://tauri.localhost", "https://tauri.localhost")) { _, message, _, isMainFrame, reply ->
      if (!isMainFrame) return@addWebMessageListener
      OsUpdate.toShell = { o -> runOnUiThread { try { reply.postMessage(o.toString()) } catch (_: Exception) {} } }
      val m = try { JSONObject(message.data ?: return@addWebMessageListener) } catch (_: Exception) { return@addWebMessageListener }
      if (m.optString("op") == "osInstall") {
        val ctx = applicationContext
        Thread { OsUpdate.install(ctx, m.optString("apk"), m.optString("sha256")) }.start()
      }
    }
    // PCREPO-5: the shell's channel for pairing with a PC: op "hello" takes the link that opened BattalionOS (later links are
    // sent as they come), op "scan" opens Google's code scanner (QR only, no camera permission for BattalionOS; as os_scan_code).
    WebViewCompat.addWebMessageListener(webView, "bosPair", setOf("http://tauri.localhost", "https://tauri.localhost")) { _, message, _, isMainFrame, reply ->
      if (!isMainFrame) return@addWebMessageListener
      val send: (JSONObject) -> Unit = { o -> runOnUiThread { try { reply.postMessage(o.toString()) } catch (_: Exception) {} } }
      pairToShell = send
      val m = try { JSONObject(message.data ?: return@addWebMessageListener) } catch (_: Exception) { return@addWebMessageListener }
      when (m.optString("op")) {
        "hello" -> {
          val link = pendingPair
          pendingPair = null
          if (link != null) send(JSONObject().put("ev", "pairLink").put("text", link))
        }
        "scan" -> NativeCalls.scan(this) { ok, v ->
          send(JSONObject().put("ev", "scan").put("ok", ok).apply { if (ok) put("text", v ?: JSONObject.NULL) else put("error", v) })
        }
      }
    }
    WebViewCompat.addWebMessageListener(webView, "bosPackage", setOf("http://tauri.localhost", "https://tauri.localhost")) { _, message, _, isMainFrame, reply ->
      if (!isMainFrame) return@addWebMessageListener
      val send: (JSONObject) -> Unit = { o -> runOnUiThread { try { reply.postMessage(o.toString()) } catch (_: Exception) {} } }
      packageToShell = send
      val m = try { JSONObject(message.data ?: return@addWebMessageListener) } catch (_: Exception) { return@addWebMessageListener }
      when (m.optString("op")) {
        "hello" -> {
          val ev = pendingPackage
          pendingPackage = null
          if (ev != null) send(ev)
        }
        "pick" -> runOnUiThread { pickPackage.launch(arrayOf("application/octet-stream", "application/zip", "application/x-bosapp")) }
      }
    }
    WebViewCompat.addWebMessageListener(webView, "bosNotices", setOf("http://tauri.localhost", "https://tauri.localhost")) { _, message, _, isMainFrame, reply ->
      if (!isMainFrame) return@addWebMessageListener
      val send: (JSONObject) -> Unit = { o -> runOnUiThread { try { reply.postMessage(o.toString()) } catch (_: Exception) {} } }
      noticesToShell = send
      val m = try { JSONObject(message.data ?: return@addWebMessageListener) } catch (_: Exception) { return@addWebMessageListener }
      val ctx = applicationContext
      when (m.optString("op")) {
        "hello" -> {
          send(PcNotices.state(ctx))
          val route = pendingRoute
          pendingRoute = null
          if (route != null) send(JSONObject().put("ev", "open").put("route", route))
        }
        "fast" -> {
          val on = m.optBoolean("on")
          if (on) askNoticesPermission()
          PcNotices.setFast(ctx, on)
          send(PcNotices.state(ctx))
        }
        "permission" -> {
          askNoticesPermission()
          send(PcNotices.state(ctx))
        }
      }
    }
    WebViewCompat.addWebMessageListener(webView, "bosSlots", setOf("http://tauri.localhost", "https://tauri.localhost")) { _, message, _, isMainFrame, _ ->
      if (!isMainFrame) return@addWebMessageListener
      // PHONE-PICKER-BUG-1: what the slots say reaches the shell even while it is hidden and frozen (an app, a picker, a share
      // sheet in front): through evaluateJavascript, not the listener's reply, which a frozen page does not take (ShellPage.kt).
      SlotHub.toShell = { o -> toShellPage("bosSlots", o) }
      val m = try { JSONObject(message.data ?: return@addWebMessageListener) } catch (_: Exception) { return@addWebMessageListener }
      val id = m.optString("id")
      when (m.optString("op")) {
        "hello" -> toShellPage("bosSlots", SlotHub.state(this))
        // AND-6: Settings, "Apps open at once".
        "config" -> {
          SlotHub.setSlotsInUse(this, m.optInt("inUse", SlotHub.SLOT_CLASSES.size))
          toShellPage("bosSlots", SlotHub.state(this))
        }
        "open" -> SlotHub.open(this, id, m.optString("url"), m.optString("origin"), m.optString("name", id), m.optJSONObject("files"))
        "close" -> SlotHub.close(id)
        // PHONE-SYNC-LIVE-1: the shell comes in front of the app's slot to ask the person (the sync sheet); the app's task stays.
        "front" -> runOnUiThread {
          try { startActivity(android.content.Intent(this, MainActivity::class.java).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK or android.content.Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)) } catch (_: Exception) {}
        }
        "reply" -> SlotHub.reply(id, m.optJSONObject("message")?.toString() ?: return@addWebMessageListener)
        // AND-4: a native call the host already checked against the app's manifest; the app's own slot runs it.
        "native" -> SlotHub.native(id, m.optString("req"), m.optString("call"), m.optJSONObject("args") ?: JSONObject(), applicationContext)
      }
    }
  }
}
