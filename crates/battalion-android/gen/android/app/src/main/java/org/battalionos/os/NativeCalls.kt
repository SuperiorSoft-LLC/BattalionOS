package org.battalionos.os

// AND-4: the native calls of an app's page on a phone, run in the app's own slot (its activity is on screen when the page asks).
// The host already checked each call against the app's installed app.json (`os_frame_phone_call`) and cleaned its arguments; this
// file only does the Android part: the document picker (Storage Access Framework), a link intent, a notification on the app's own
// channel, and Google's code scanner (QR only; the page gets the text, never the camera). One call at a time per slot.
// PHONE-1: a phone call (`phone_call`): the OS's OWN confirm sheet names the app (from the hub's record, never the page), the
// person taps Call or Cancel, and only Call places it: ACTION_CALL with CALL_PHONE (asked once), or, without that permission,
// the phone's dialer with the number filled in. The page never dials by itself.

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.google.mlkit.common.sdkinternal.MlKitContext
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import org.json.JSONObject

class NativeCalls(private val act: ComponentActivity, private val answer: (JSONObject) -> Unit) {
  private var req: String? = null
  private var notice: JSONObject? = null

  private fun done(result: Any?) {
    val r = req ?: return
    req = null
    answer(JSONObject().put("req", r).put("ok", true).put("result", result ?: JSONObject.NULL))
  }

  private fun fail(text: String) {
    val r = req ?: return
    req = null
    answer(JSONObject().put("req", r).put("ok", false).put("error", text))
  }

  private val openDoc = act.registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> done(keep(uri, false)) }
  private val openTree = act.registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri -> done(keep(uri, true)) }
  /** PHONE-1: the number the person confirmed, while Android asks for CALL_PHONE (once). */
  private var confirmed: String? = null
  private val askCall = act.registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
    val n = confirmed ?: return@registerForActivityResult
    confirmed = null
    if (granted) placeCall(n) else openDialer(n)
  }

  private val askNotify = act.registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
    val n = notice
    notice = null
    if (granted && n != null) post(n) else fail("Notifications are turned off for BattalionOS; turn them on in Android's settings to get notices from this app.")
  }

  /** A picked document keeps its read access after this slot ends (a folder: read and write). */
  private fun keep(uri: Uri?, tree: Boolean): String? {
    if (uri == null) return null
    val flags = Intent.FLAG_GRANT_READ_URI_PERMISSION or (if (tree) Intent.FLAG_GRANT_WRITE_URI_PERMISSION else 0)
    try { act.contentResolver.takePersistableUriPermission(uri, flags) } catch (_: Exception) {}
    return uri.toString()
  }

  fun run(j: JSONObject) {
    val r = j.optString("req")
    if (req != null) {
      answer(JSONObject().put("req", r).put("ok", false).put("error", "another request of this app is still open"))
      return
    }
    req = r
    val args = j.optJSONObject("args") ?: JSONObject()
    try {
      when (j.optString("call")) {
        "pick_file" -> openDoc.launch(arrayOf("*/*"))
        "pick_folder" -> openTree.launch(null)
        "open_external" -> openLink(args.optString("url"))
        "notify" -> notify(args)
        "phone_call" -> confirmCall(args)
        // scan_code is run by the hub in the OS process (its result comes back there).
        else -> fail("'${j.optString("call")}' is not available on this device")
      }
    } catch (e: Exception) {
      fail(e.message ?: "the call failed")
    }
  }

  private fun openLink(url: String) {
    // The host allowed http, https and mailto only; checked again here, so no other scheme ever leaves the slot.
    val u = Uri.parse(url)
    val it = when (u.scheme?.lowercase()) {
      "http", "https" -> Intent(Intent.ACTION_VIEW, u).addCategory(Intent.CATEGORY_BROWSABLE)
      "mailto" -> Intent(Intent.ACTION_SENDTO, u)
      else -> return fail("only http, https and mailto links open")
    }
    try {
      act.startActivity(it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
      done(null)
    } catch (_: ActivityNotFoundException) {
      fail("No app on this phone opens that link.")
    }
  }

  /** PHONE-1: the sheet's words. `name` is the app as the hub opened it; `label` and `onBehalfOf` were checked by the host. */
  private fun sheetText(name: String, number: String, label: String?, onBehalfOf: String?): Pair<String, String> {
    val who = if (onBehalfOf != null) "$name (for $onBehalfOf)" else name
    // Shown the way the phone writes numbers in its region ((555) 010-0100); dialled as the plain digits.
    val shown = android.telephony.PhoneNumberUtils.formatNumber(number, java.util.Locale.getDefault().country) ?: number
    val target = if (label != null) "$label ($shown)" else shown
    return "Place a call?" to "$who wants to call $target."
  }

  private fun opt(args: JSONObject, key: String): String? =
    args.optString(key).takeIf { args.has(key) && !args.isNull(key) && it.isNotBlank() }

  /** PHONE-1: every phone_call comes here first. Only the sheet's Call button goes on; Cancel (or Back) ends the call with
   *  `{placed: false, how: "cancelled"}` and nothing else happens. */
  private fun confirmCall(args: JSONObject) {
    // The host already normalised it; checked again so nothing but a plain number ever leaves the slot.
    val number = args.optString("number")
    if (!Regex("^\\+?[0-9]{3,15}$").matches(number)) return fail("that is not a phone number")
    val name = act.intent.getStringExtra("name") ?: act.intent.getStringExtra("app") ?: "An app"
    val (title, text) = sheetText(name, number, opt(args, "label"), opt(args, "onBehalfOf"))
    var answered = false
    val cancel = {
      if (!answered) {
        answered = true
        done(JSONObject().put("placed", false).put("how", "cancelled"))
      }
    }
    MaterialAlertDialogBuilder(act)
      .setIcon(android.R.drawable.sym_action_call)
      .setTitle(title)
      .setMessage(text)
      .setNegativeButton("Cancel") { _, _ -> cancel() }
      .setPositiveButton("Call") { _, _ ->
        if (answered) return@setPositiveButton
        answered = true
        when {
          ContextCompat.checkSelfPermission(act, Manifest.permission.CALL_PHONE) == PackageManager.PERMISSION_GRANTED -> placeCall(number)
          // Asked once: after that the person's no stands, and the dialer opens with the number filled in.
          askedForCalls() -> openDialer(number)
          else -> {
            act.getSharedPreferences(PHONE_PREFS, android.content.Context.MODE_PRIVATE).edit().putBoolean(PHONE_ASKED, true).apply()
            confirmed = number
            askCall.launch(Manifest.permission.CALL_PHONE)
          }
        }
      }
      .setOnCancelListener { cancel() }
      .show()
  }

  private fun askedForCalls() = act.getSharedPreferences(PHONE_PREFS, android.content.Context.MODE_PRIVATE).getBoolean(PHONE_ASKED, false)

  /** PHONE-1: the call itself (the person confirmed it on the sheet, and BattalionOS holds CALL_PHONE). */
  private fun placeCall(number: String) {
    try {
      act.startActivity(Intent(Intent.ACTION_CALL, Uri.fromParts("tel", number, null)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
      done(JSONObject().put("placed", true).put("how", "call"))
    } catch (_: SecurityException) {
      openDialer(number)
    } catch (_: ActivityNotFoundException) {
      fail("This device cannot place phone calls.")
    }
  }

  /** PHONE-1: no CALL_PHONE: the phone's own dialer, number filled in; the person presses its call button. */
  private fun openDialer(number: String) {
    try {
      act.startActivity(Intent(Intent.ACTION_DIAL, Uri.fromParts("tel", number, null)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
      done(JSONObject().put("placed", false).put("how", "dialer"))
    } catch (_: ActivityNotFoundException) {
      fail("This device has no phone dialer.")
    }
  }

  private fun notify(args: JSONObject) {
    if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(act, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
      notice = args
      askNotify.launch(Manifest.permission.POST_NOTIFICATIONS)
      return
    }
    post(args)
  }

  private fun post(args: JSONObject) {
    val app = act.intent.getStringExtra("app") ?: return fail("the app is not open")
    val name = act.intent.getStringExtra("name") ?: app
    val channel = "bos-app-$app"
    val nm = act.getSystemService(NotificationManager::class.java)
    if (Build.VERSION.SDK_INT >= 26 && nm.getNotificationChannel(channel) == null) {
      nm.createNotificationChannel(NotificationChannel(channel, name, NotificationManager.IMPORTANCE_DEFAULT))
    }
    if (!NotificationManagerCompat.from(act).areNotificationsEnabled()) {
      return fail("Notifications are turned off for BattalionOS; turn them on in Android's settings to get notices from this app.")
    }
    // REF-NOTE-3: as on the desktop, a repeat with the same `tag` replaces the shown notice, and a click opens this slot and hands
    // `{tag, route}` back to the app's page (`os_notify_click`, AppSlot.onNewIntent). The host already checked both.
    val tag = args.optString("tag").takeIf { args.has("tag") && !args.isNull("tag") && it.isNotEmpty() }
    val route = args.optString("route").takeIf { args.has("route") && !args.isNull("route") && it.isNotEmpty() }
    val id = if (tag != null) 1 else (System.currentTimeMillis() and 0x7fffffff).toInt()
    val click = Intent(act, act.javaClass)
      .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
      .putExtra(NOTIFY_CLICK, app)
      .putExtra(NOTIFY_TAG, tag)
      .putExtra(NOTIFY_ROUTE, route)
    val open = PendingIntent.getActivity(act, (tag ?: id.toString()).hashCode(), click, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    val n = NotificationCompat.Builder(act, channel)
      .setSmallIcon(act.applicationInfo.icon)
      .setContentTitle(args.optString("title"))
      .setContentText(args.optString("text"))
      .setSubText(name)
      .setContentIntent(open)
      .setAutoCancel(true)
      .build()
    try {
      NotificationManagerCompat.from(act).notify(if (tag != null) "$channel:$tag" else channel, id, n)
      done(null)
    } catch (_: SecurityException) {
      fail("Notifications are turned off for BattalionOS; turn them on in Android's settings to get notices from this app.")
    }
  }

  companion object {
    /** REF-NOTE-3: the extras of a notice's click intent: the app it belongs to, its tag and its route. */
    const val NOTIFY_CLICK = "bosNotifyClick"
    const val NOTIFY_TAG = "bosNotifyTag"
    const val NOTIFY_ROUTE = "bosNotifyRoute"

    /** PHONE-1: whether BattalionOS already asked for CALL_PHONE (it asks once). */
    const val PHONE_PREFS = "bos_phone"
    const val PHONE_ASKED = "askedCallPhone"

    /** Google's code scanner, QR only, run in the OS's own process (see SlotHub.native); `done(ok, text-or-error)`. */
    fun scan(ctx: android.content.Context, done: (Boolean, String?) -> Unit) {
      MlKitContext.initializeIfNeeded(ctx.applicationContext)
      val opts = GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
      GmsBarcodeScanning.getClient(ctx, opts).startScan()
        .addOnSuccessListener { b -> done(true, b.rawValue) }
        .addOnCanceledListener { done(true, null) }
        // QA-NIGHT-4 (af8518bd): Back on the open scanner can end as a failure; that is a cancel (OK null, as os_pick_file's).
        // Only a scanner that could not start (module unavailable) says "not available".
        .addOnFailureListener { e ->
          val code = (e as? com.google.mlkit.common.MlKitException)?.errorCode
          when (code) {
            com.google.mlkit.common.MlKitException.UNAVAILABLE -> done(false, "The code scanner is not available on this phone (${e.message ?: "Google Play services"}).")
            else -> done(true, null)
          }
        }
    }
  }

}
