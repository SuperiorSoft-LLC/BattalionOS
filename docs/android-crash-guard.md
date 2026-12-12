# Android crash guard and recovery screen (BOS-AND-SAFE-1)

Why: 0.1.13 and 0.1.14 crashed on every start (BOS-P0-3: R8 stripped WorkManager's `WorkDatabase_Impl.<init>`, and
androidx.startup's `InitializationProvider` threw before any of our code ran). The in-app updater never got a chance; the
only way out was a reinstall by hand. The desktop got its guard in BOS-P0-1 (`boot.json`, `os.log`, safe mode). This is the
phone's.

## What covers which crash

| Crash | Where it happens | What catches it |
|---|---|---|
| Rust panic (setup, a command) | after the library loaded, in MainActivity | `oslog` panic hook writes it to `<data>/os/logs/os.log`; the start was already counted in `boot.json` (below), so the next start knows |
| Java/Kotlin exception in MainActivity | after the count | `CrashGuard`'s default uncaught-exception handler writes the stack to `os.log`; the count stands |
| Exception in `Application` or a content provider | before any activity | the handler (installed in `BosApp.attachBaseContext`, before every provider) writes it and counts it when the process is still starting; at the threshold it posts a notice that opens the recovery screen |
| WorkManager failing to initialise (the BOS-P0-3 class) | used to be a provider at process start | contained: WorkManager starts on demand (below); a failure costs the PC's background notices, not the start |

## The count

`<data>/os/boot.json` is the desktop's file and fields (`failures`, `pid`, `version`, `healthy`, `safeMode`, `held`), written
by Kotlin, not Rust: Android asks `BosComponentFactory` to build MainActivity, which calls `CrashGuard.begin` **before the Rust
library loads**. A start counts as failed until the shell drew (`bosBoot`) and the OS ran on for `launch.healthyAfterMs`
(os.json, default 10 s), or the person left it (MainActivity stopped). The Rust side only reads the plan (`boot::adopt`) and
never counts again.

After `launch.safeModeAfter` failed starts in a row (os.json, default 2; 0 = never) the next start builds `RecoveryTrampoline`
instead of MainActivity, so no Rust code loads, and it opens the recovery screen.

## The recovery screen

`RecoveryActivity` runs in its own process (`:recovery`): no provider of the OS's process, no Tauri, no Rust. Buttons:

- **Update now**: reads the same APK feed as the OS (`crates/battalion-android/os-feed.json`, carried as
  `BuildConfig.OS_FEED_URL`), downloads the APK into the OS's own storage, checks the feed's sha256, and hands it to
  `OsUpdate.install`: same package, newer versionCode, same signing certificate, then Android's own installer confirm.
- **Send log**: Android's share sheet with the device line, `boot.json` and the last 64 KB of `os.log`.
- **Start in safe mode**: the Rust side starts no app on its own (the resume list is dropped), runs no first-run install, and
  holds the app changed last; a notice says "BattalionOS restarted after a problem" and opens the log. Safe mode keeps
  counting: a safe start that fails too opens the recovery screen again.
- **Start normally**: a fresh count.

It is also reachable when the OS's process cannot start at all: long-press the BattalionOS icon > **Recovery** (a static
launcher shortcut), or the notice the handler posts at the threshold.

## Trade-offs recorded

- **WorkManager on demand** (`tools:node="remove"` on `androidx.work.WorkManagerInitializer`, `BosApp` is its
  `Configuration.Provider`): WorkManager's process-start bookkeeping (rescheduling after a force stop) waits until something
  asks for it. MainActivity does at every start, and WorkManager's own services and receivers initialise it themselves.
  The other androidx.startup initializers stay (Tauri's WryActivity needs `ProcessLifecycleOwner`).
- **Kotlin owns the count, not Rust**: only Kotlin runs early enough to see every layer. A native crash that is not a Rust
  panic (a SIGSEGV in a library) leaves no log line, but it is still counted because the count comes first.
- **Leaving early is not a failure**: a start the person leaves before it is healthy is settled, so swiping BattalionOS away
  twice never opens the recovery screen. A start that hangs on a blank screen and is left that way is not caught.
- **The recovery screen uses no library**: plain `android.app.Activity`, framework views and `HttpURLConnection`, so a broken
  dependency cannot take it down too.

## Proof builds

A build can force each layer to fail on every start; a release build has neither door:

- Rust: cargo feature `crash-test` with `BOS_CRASH_TEST=rust` at build time (panics in the setup).
- Kotlin: gradle property `bosCrashTest` = `kotlin` (MainActivity.onCreate), `app` (Application.onCreate, before any
  activity, where a provider crash would be) or `workmanager` (WorkManager's configuration throws; contained).

`scripts/check-release-apk.sh` checks a release APK keeps the guard: `BosApp` and `BosComponentFactory` in the manifest with
their constructors, no WorkManager initializer in androidx.startup, and `RecoveryActivity` in `:recovery`.
