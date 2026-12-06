// SPDX-License-Identifier: MPL-2.0
package org.battalionos.os

import android.content.Context

/**
 * PHONE-CLOSE-X-1: the BattalionOS task itself was swiped away in Android's Recents (or the shell's activity finished otherwise).
 * With no shell left to show or end an app, every app goes, as on the OS's Exit:
 * - its slot is ended (the page's process ends; a slot also ends by itself when the hub's process dies, AppSlot.endSelf);
 * - its worker is stopped (`nativeShellClosed`: the Rust side's `commands::shell_closed`, the supervisor's stop_all).
 * Where Android kills the OS process before this runs, the workers die with it and the next start stops any leftover by its
 * recorded pid (recover_all). A rotation is not a close (MainActivity checks isChangingConfigurations).
 */
object ShellTask {
  @JvmStatic private external fun nativeShellClosed(): Int

  fun closed(ctx: Context) {
    SlotHub.closeAll()
    // The stop takes each app's stop timeout: never on the main thread.
    Thread {
      try {
        val failed = nativeShellClosed()
        CrashGuard.line(ctx, if (failed > 0) "shell closed: $failed app(s) could not be stopped" else "shell closed: apps stopped")
      } catch (e: Throwable) {
        CrashGuard.line(ctx, "shell closed: could not stop the apps: $e")
      }
    }.start()
  }
}
