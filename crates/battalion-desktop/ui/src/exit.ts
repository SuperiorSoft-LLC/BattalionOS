// SPDX-License-Identifier: MPL-2.0
// BOS-EXIT-TASKBAR-2 / PHONE-CLOSE-X-1: Exit, the one way an app is closed (its X, End on its taskbar button, a swipe-away in
// Android's Recents). With a main window (the desktop's window manager) closing that window is the exit: the host stops the app
// itself. Without one (a phone, or no window manager) the view closes here, which ends its slot, and the app is stopped here
// (`os_stop_app`; a no-op for an app with no process), so it leaves the taskbar. Minimize is not Exit: it keeps the app running.

export interface ExitDeps {
  /** Close the app's main window; false when it has none (the host then does not stop the app by itself). */
  closeMain: (id: string) => boolean;
  /** Close the app's view (on a phone this ends its slot). */
  closeView: (id: string) => void;
  /** Stop the app (`os_stop_app`). */
  stop: (id: string) => Promise<unknown>;
  /** The app was stopped: read the host's list again. */
  stopped: () => void;
  /** The stop failed: tell the person. */
  failed: (id: string, e: unknown) => void;
}

export function exitApp(id: string, d: ExitDeps): void {
  if (d.closeMain(id)) return d.closeView(id);
  d.closeView(id);
  void d.stop(id).then(() => d.stopped(), (e) => d.failed(id, e));
}
