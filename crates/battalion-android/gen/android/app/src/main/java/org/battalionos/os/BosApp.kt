package org.battalionos.os

import android.app.Activity
import android.app.Application
import android.content.Context
import android.content.Intent
import android.os.Bundle
import androidx.core.app.CoreComponentFactory
import androidx.work.Configuration

// BOS-AND-SAFE-1: BattalionOS's Application. attachBaseContext is the earliest code of ours in a process (before any provider), so
// the crash guard's handler goes in there (CrashGuard.kt).
//
// WorkManager (PUSH-1) starts on demand: its androidx.startup initializer is removed in the manifest and this class is its
// Configuration.Provider, so WorkManager.getInstance builds it the first time it is used (PcNotices.schedule, inside a try, or
// WorkManager's own job service). A broken WorkManager (BOS-P0-3: R8 stripped WorkDatabase_Impl's constructor) can then no longer
// kill every start: the OS opens and only the background notices from the PC are missing. Trade-off: WorkManager's
// process-start bookkeeping (rescheduling after a force stop) waits until something first asks for it, which MainActivity does at
// every start.
class BosApp : Application(), Configuration.Provider {
  override fun attachBaseContext(base: Context) {
    super.attachBaseContext(base)
    CrashGuard.install(this, base)
  }

  override fun onCreate() {
    super.onCreate()
    // A forced failure before any activity, where a broken provider would also fail (proof builds only).
    if (getProcessName() == packageName) CrashGuard.crashTest("app")
  }

  override val workManagerConfiguration: Configuration
    get() {
      CrashGuard.crashTest("workmanager")
      return Configuration.Builder().build()
    }
}

/**
 * BOS-AND-SAFE-1: Android asks this factory to build each activity. When it is MainActivity (the OS: Tauri, the Rust library) and the
 * crash guard says too many starts failed, a small trampoline is built instead, so no Rust code loads; it opens the recovery screen
 * in its own process. Extends androidx's CoreComponentFactory, which the manifest named before.
 */
class BosComponentFactory : CoreComponentFactory() {
  override fun instantiateActivity(cl: ClassLoader, className: String, intent: Intent?): Activity {
    if (className == MainActivity::class.java.name) {
      val ctx = CrashGuard.context()
      val d = if (ctx == null) null else try { CrashGuard.begin(ctx) } catch (_: Throwable) { null }
      if (d is CrashGuard.Decision.Recover) return super.instantiateActivity(cl, RecoveryTrampoline::class.java.name, intent)
    }
    return super.instantiateActivity(cl, className, intent)
  }
}

/** Built in MainActivity's place when the OS must not start: opens RecoveryActivity (process `:recovery`) and ends. */
class RecoveryTrampoline : Activity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val i = Intent(this, RecoveryActivity::class.java).putExtra(RecoveryActivity.EXTRA_MODE, RecoveryActivity.MODE_RECOVER)
    // An installer answer meant for MainActivity goes on to the recovery screen, which runs the install in this state.
    if (intent?.action == OsUpdate.ACTION_STATUS) i.action = OsUpdate.ACTION_STATUS
    intent?.extras?.let { i.putExtras(it) }
    startActivity(i)
    finish()
  }
}
