package org.battalionos.os

// PHONE-PICKER-BUG-1: how the OS's native side hands an event to the shell page while the shell is NOT on screen.
//
// On a phone the shell page (MainActivity's WebView) answers every app page's calls (frames.ts), but it is hidden whenever an app
// slot, a system picker, a share sheet, the camera or a permission prompt is in front. Android WebView throttles a hidden page's
// timers within a minute and freezes the page after about five minutes (Blink "stop in background"); a frozen page runs none of
// its posted-message tasks, so an event sent with a WebMessageListener reply (`JavaScriptReplyProxy.postMessage`) waits until the
// shell is shown again: app calls get "no answer from the OS", a store write is held, a reminder's notice is late. A page cannot
// opt out of being frozen. `WebView.evaluateJavascript` still runs on a frozen page (Tauri's own IPC answers come back that way),
// so events to the shell go through it. Pure Kotlin here (no Android types) so it is unit tested on the JVM.

object ShellPage {
  private val CHANNEL = Regex("[A-Za-z_][A-Za-z0-9_]*")

  /** The script that gives `json` to the shell's channel `channel` (`window.<channel>.onmessage({data})`), the same shape a
   *  WebMessageListener message has, so the page's handler does not change. Nothing runs when the page has no such channel or
   *  no handler (another page, or the shell not listening yet). */
  fun deliverScript(channel: String, json: String): String {
    require(CHANNEL.matches(channel)) { "not a channel name: $channel" }
    return "(function(c){if(c&&typeof c.onmessage==='function')c.onmessage({data:${jsString(json)}});})(window.$channel);"
  }

  /** `s` as a JavaScript string literal: quotes, backslashes and control characters escaped, and `<`, U+2028, U+2029 as \u escapes
   *  so the text can never end the literal or the script it sits in. */
  fun jsString(s: String): String {
    val b = StringBuilder(s.length + 16).append('"')
    for (ch in s) {
      when (ch) {
        '"' -> b.append("\\\"")
        '\\' -> b.append("\\\\")
        '\n' -> b.append("\\n")
        '\r' -> b.append("\\r")
        '\t' -> b.append("\\t")
        else -> if (ch < ' ' || ch == '<' || ch == ' ' || ch == ' ') b.append(String.format("\\u%04x", ch.code)) else b.append(ch)
      }
    }
    return b.append('"').toString()
  }
}
