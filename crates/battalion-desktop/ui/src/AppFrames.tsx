// SPDX-License-Identifier: MPL-2.0
// The app area: one frame per open app, drawn from the app's own page origin. A frame is hidden (never reloaded) on minimize or switch
// and removed only by Close. The page talks to the OS by messages (frames.ts); the app is the frame that sent it. While the app is not
// running the area says so, with Retry, and the frame loads again once it runs; an update loads the new version.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ExternalLink } from "lucide-react";
import { ChromeButton, WindowFrame } from "../kit/blocks/window-frame";
import { Button } from "../kit";
import { winTokens } from "../kit/lib/win-tokens";
import { answer, postTarget, appActionEventFor, armoryBackend, armoryEventsFor, ARMORY_HOLDERS, closedFrames, eventFor, fsEventFor, keystoreEvents, networkEvents, openFileEventFor, sessionEvents, sourcesEvents, themeEvents, wakeEventsFor, winEventFor, slotReplies, type FrameBackend, type FrameEntry } from "./frames";
import type { AppPage, OpenWithCandidate, Os } from "./os";
import { errText } from "./os";
import { activeFill, areaOf, labelOf, mainOf, topDrawn, type Model } from "./store";
import { NativeCalls, openOp, parseSlotEvent, send, slotChannel, slotEndIsExit, slotLimit, SlotWindows, type SlotChannel } from "./slots";

/** The query the shell adds to a page's url so the page knows it is shown inside the OS window (the frame is what the OS trusts, not this). */
export const FRAME_FLAG = "bos-app";

function Frame({ id, page, reload, active, onWindow }: { id: string; page: AppPage; reload: number; active: boolean; onWindow: (id: string, w: Window | null) => void }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const url = `${page.url}${page.url.includes("?") ? "&" : "?"}${FRAME_FLAG}=${encodeURIComponent(id)}`;
  useEffect(() => {
    onWindow(id, ref.current?.contentWindow ?? null);
    return () => onWindow(id, null);
  }, [id, onWindow, url, reload]);
  return (
    <iframe
      ref={ref}
      key={`${page.version}:${reload}`}
      title={id}
      src={url}
      data-app={id}
      className={`absolute inset-0 size-full border-0 bg-background ${active ? "" : "hidden"}`}
      allow="clipboard-read; clipboard-write"
      // WEB-5: a sandbox page (bos-server without per-app origins) runs with an opaque origin: scripts and forms, nothing else.
      sandbox={page.sandbox}
      onLoad={() => onWindow(id, ref.current?.contentWindow ?? null)}
    />
  );
}

/** OPEN-WITH-1: the shell's chooser: the app the person picked and whether to always use it, or null when cancelled. */
export type ChooseOpenWith = (req: { path: string; ext: string; choose: OpenWithCandidate[] }) => Promise<{ appId: string; always: boolean } | null>;

export function AppFrames({ armoryShell, armoryRouteN = 0, armoryNotices, m, os, close, ended, exited, onSlotLimit, minimize, retry, notify, slots: given, winChanged, chooseOpenWith, mainSlots, onCallFailed }: { /** ARMORY-PC-1: the Armory calls the shell answers itself (routes, Scan QR, PC notices, the package picker). */ armoryShell?: (id: string, cmd: string, args: Record<string, unknown>) => Promise<unknown>; /** ARMORY-PC-1: grows each time a route waits for the Armory app: its page hears `os_armory_route`. */ armoryRouteN?: number; /** ARMORY-PC-1: the PC notices state (PUSH-1); each change is told to the Armory app as `os_armory_pc_notices`. */ armoryNotices?: unknown; /** PHONE-UPDATE-SAFE-1: a page's call was answered with an error (the shell watches the Armory app's). */ onCallFailed?: (id: string, cmd: string, error: string) => void; /** WINDOW-MODEL-1: the slot of each windowed main window (by wid), given by the float layer. */ mainSlots?: Record<string, HTMLElement | null>; chooseOpenWith?: ChooseOpenWith; winChanged?: (id: string) => void; m: Model; os: Os; close: (id: string) => void; ended?: (id: string) => void; /** PHONE-TASKS-1: the app's slot was swiped away in Recents: close it and stop the app. */ exited?: (id: string) => void; onSlotLimit?: (l: { inUse: number; max: number }) => void; minimize: (id: string) => void; retry: (id: string) => void; notify?: (text: string) => void; slots?: SlotChannel | null }) {
  // AND-3: on Android every app's page runs in its own process slot (the host's channel); everywhere else in a frame here.
  const slots = useMemo(() => (given === undefined ? slotChannel() : given), [given]);
  const slotWin = useRef(new SlotWindows());
  const native = useRef(new NativeCalls());
  const [pages, setPages] = useState<Record<string, AppPage>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [tick, setTick] = useState(0);
  const [reloads, setReloads] = useState<Record<string, number>>({});
  const windows = useRef<Record<string, Window | null>>({});
  const was = useRef<Record<string, boolean>>({});
  // WM-4: the OS theme tokens follow the .dark class on <html>; every frame gets them when it loads and on a change.
  const osDark = () => typeof document === "undefined" || document.documentElement.classList.contains("dark");
  const onWindow = useCallback((id: string, w: Window | null) => {
    windows.current[id] = w;
    const origin = pagesRef.current[id]?.origin;
    if (w && origin) for (const r of themeEvents([{ id, origin, window: w }], winTokens(osDark()))) (r.to as Window).postMessage(r.message, postTarget(r.origin));
  }, []);

  // The page of every view: fetched when the view opens, and again when the app's version changes (an update).
  const versions = m.views.map((id) => `${id}@${m.installed.find((a) => a.id === id)?.version ?? ""}`).join(",");
  useEffect(() => {
    let live = true;
    for (const id of m.views) {
      const v = m.installed.find((a) => a.id === id)?.version;
      if (!v || pages[id]?.version === v) continue;
      os.appPage(id).then(
        (p) => {
          if (!live) return;
          setPages((s) => ({ ...s, [id]: p }));
          setErrors(({ [id]: _e, ...rest }) => rest);
        },
        (e) => live && setErrors((s) => ({ ...s, [id]: errText(e) })),
      );
    }
    return () => void (live = false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [versions, os, tick]);

  // UPDATE-LIVE-1: an update applied (from the Armory, "Update now" or a pending "Later"): the app's view is closed and opened again
  // on the new version by itself: its page is read again and its frame is made anew.
  useEffect(
    () =>
      os.onAppUpdated((id) => {
        setPages(({ [id]: _old, ...rest }) => rest);
        setReloads((r) => ({ ...r, [id]: (r[id] ?? 0) + 1 }));
        setTick((t) => t + 1);
      }),
    [os],
  );

  // A view whose app stopped or crashed loads its page again when the app runs again.
  useEffect(() => {
    for (const id of m.views) {
      const running = areaOf(m, id).kind === "frame";
      if (running && was.current[id] === false) setReloads((s) => ({ ...s, [id]: (s[id] ?? 0) + 1 }));
      was.current[id] = running;
    }
    for (const id of Object.keys(was.current)) if (!m.views.includes(id)) delete was.current[id];
  }, [m]);

  // A killed app that the OS restarts at once never shows a stopped state: its process is what changed. While a view is open the shell
  // reads the app's status every 2 seconds and loads the page again when the process behind it is another one.
  const proc = useRef<Record<string, string>>({});
  useEffect(() => {
    if (m.views.length === 0) return;
    let live = true;
    const look = () =>
      m.views.forEach((id) =>
        os.appStatus(id).then(
          (s) => {
            const st = s as { state?: string; pid?: number | null; url?: string | null };
            if (!live || st.state !== "running") return;
            const key = `${st.pid ?? ""}@${st.url ?? ""}`;
            const before = proc.current[id];
            proc.current[id] = key;
            if (before && before !== key) setReloads((r) => ({ ...r, [id]: (r[id] ?? 0) + 1 }));
          },
          () => {},
        ),
      );
    look();
    const t = setInterval(look, 2000);
    return () => {
      live = false;
      clearInterval(t);
    };
  }, [m.views.join(","), os]);

  // A view that was closed leaves no page behind.
  useEffect(() => {
    setPages((s) => Object.fromEntries(Object.entries(s).filter(([id]) => m.views.includes(id))));
    for (const id of Object.keys(proc.current)) if (!m.views.includes(id)) delete proc.current[id];
  }, [m.views]);

  // AND-4: on a phone the native calls run in the app's own slot, after the host checked them against the app's manifest.
  const phone = slots ? async (id: string, cmd: string, args: Record<string, unknown>) => native.current.call(slots, id, await os.framePhoneCall(id, cmd, args)) : null;
  const notOnDesktop = async () => Promise.reject(new Error("not available on this device yet"));
  const backend: FrameBackend = {
    appStatus: (id) => os.appStatus(id),
    appHealth: (id) => os.appHealth(id),
    badge: (id, count, text) => os.frameBadge(id, count, text),
    close,
    minimize,
    pickFolder: (id, title) => (phone ? (phone(id, "os_pick_folder", { title }) as Promise<string | null>) : os.framePickFolder(id, title)),
    pickFile: (id, title) => (phone ? (phone(id, "os_pick_file", { title }) as Promise<string | null>) : os.framePickFile(id, title)),
    openExternal: (id, url) => (phone ? phone(id, "os_open_external", { url }).then(() => undefined) : os.frameOpenExternal(id, url)),
    // AND-6: on a phone the sign-in window is a sign-in view over the app's own slot (same permission, same events).
    loginOpen: (id, url) => (phone ? phone(id, "os_login_window_open", { url }).then(() => undefined) : os.frameLoginOpen(id, url)),
    loginClose: (id) => (phone ? phone(id, "os_login_window_close", {}).then(() => undefined) : os.frameLoginClose(id)),
    // BOS-NOTIFY-1: on the desktop the host shows a Windows toast for the app.
    notify: (id, title, text, extra) => (phone ? phone(id, "os_notify", { title, text }).then(() => undefined) : os.frameNotify(id, { title, ...(text !== undefined ? { text } : {}), ...extra })),
    scanCode: (id) => (phone ? (phone(id, "os_scan_code", {}) as Promise<string | null>) : notOnDesktop()),
    // PHONE-1: a call is placed by the phone after its own confirm sheet; the desktop has no phoneCall ("calls are only on the phone").
    phoneCall: phone ? (id, args) => phone(id, "os_phone_call", args) : undefined,
    // WM-2: the window calls are served by the desktop host's window manager (not on a phone yet).
    // WM-3: after a page's window call (open and set send no event) the shell reads that app's windows again for the taskbar.
    win: (id, cmd, args) => (phone ? notOnDesktop() : os.frameWin(id, cmd, args).then((r) => { if (cmd !== "os_win_list") winChanged?.(id); return r; })),
    // FS-API-1: the file calls under the OS root. COLL-SYNC-6: on a phone the host serves only the app's declared Collections/<slug>/ (and
    // answers "not available" to an app that declares none), so the same call is routed there.
    fs: (id, cmd, args) => os.frameFs(id, cmd, args),
    store: os.frameStore ? (id, cmd, args) => os.frameStore!(id, cmd, args) : undefined,
    // OS-GAP-NET-1: keystore.*, net.*, schedule.* for the page; on a phone too (PHONE-PICKER-BUG-1 add-on: the phone OS answers os_frame_cap).
    cap: os.frameCap ? (id, cmd, args) => os.frameCap!(id, cmd, args) : undefined,
    // OPEN-WITH-1: the host picks the app (named, or the remembered default); otherwise the person chooses here.
    openWith:
      phone || !os.frameOpenWith
        ? undefined
        : async (id, args) => {
            const r = await os.frameOpenWith!(id, args);
            if (!("choose" in r)) return r;
            const pick = chooseOpenWith ? await chooseOpenWith(r) : null;
            return pick ? os.openWithPick!(r.path, pick.appId, pick.always) : { opened: null, path: r.path };
          },
    openFileTake: os.frameOpenFileTake ? (id) => os.frameOpenFileTake!(id) : undefined,
    actionTake: os.frameActionTake ? (id) => os.frameActionTake!(id) : undefined,
    actionDone: os.frameActionDone ? (id, args) => os.frameActionDone!(id, args) : undefined,
    // BOS-ARMORY-APP-1: the Armory app's calls. PHONE-ARMORY-2: on the phone too (its host serves os_frame_armory since
    // PHONE-ARMORY-1); without them the Armory app's catalog call failed and the app showed "Offline".
    armory: armoryBackend(os),
    armoryShell,
    // On a phone the host words the refusal of a call a page may not make (process.spawn: never on a phone).
    refusal: slots ? (id, cmd) => os.framePhoneCall(id, cmd).then(() => undefined) : undefined,
    failed: onCallFailed,
  };
  const backendRef = useRef(backend);
  backendRef.current = backend;
  const pagesRef = useRef(pages);
  // FS-API-2: a frame that closed loses its file watches on the host.
  const openIds = useRef<string[]>([]);
  useEffect(() => {
    const ids = Object.keys(pages);
    for (const id of closedFrames(openIds.current, ids)) void os.frameFsClose?.(id).catch(() => undefined);
    openIds.current = ids;
  }, [pages, os]);
  pagesRef.current = pages;
  const mRef = useRef(m);
  mRef.current = m;
  const notifyRef = useRef(notify);
  const onSlotLimitRef = useRef(onSlotLimit);
  onSlotLimitRef.current = onSlotLimit;
  notifyRef.current = notify;

  // AND-3: the active view is shown in its slot (opened there the first time); a closed view ends its slot's process.
  const shownSlot = useRef<string | null>(null);
  const slotViews = useRef<string[]>([]);
  useEffect(() => {
    if (!slots) return;
    for (const id of slotViews.current) {
      if (m.views.includes(id)) continue;
      send(slots, { op: "close", id });
      slotWin.current.drop(id);
    }
    slotViews.current = [...m.views];
    const id = m.active;
    if (!id) shownSlot.current = null;
    const page = id ? pages[id] : undefined;
    if (id && page && shownSlot.current !== id) {
      shownSlot.current = id;
      send(slots, openOp(id, page, labelOf(m, id), FRAME_FLAG));
    }
  }, [slots, m, pages]);

  // What the slots say: a page's request (answered by frames.ts, as a frame's), back to the desktop, a slot ended.
  useEffect(() => {
    if (!slots) return;
    slots.onmessage = (e) => {
      const ev = parseSlotEvent(e.data);
      if (!ev) return;
      switch (ev.ev) {
        case "request": {
          const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slotWin.current.token(id) }));
          void answer(frames, { source: slotWin.current.token(ev.id), origin: ev.origin, data: ev.data }, backendRef.current).then((r) => {
            const to = r && slotWin.current.idOf(r.to);
            if (r && to) send(slots, { op: "reply", id: to, message: r.message });
          });
          break;
        }
        case "left":
          if (mRef.current.active === ev.id) minimize(ev.id);
          shownSlot.current = null;
          break;
        case "native":
          native.current.settle(ev);
          break;
        case "login": {
          // AND-6: the app's sign-in view reached an address or ended; told to THAT app's slot only, as on the desktop.
          const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slotWin.current.token(id) }));
          const r = ev.closed ? eventFor(frames, ev.id, "os_login_closed") : ev.url ? eventFor(frames, ev.id, "os_login_url", { url: ev.url }) : null;
          if (r) send(slots, { op: "reply", id: ev.id, message: r.message });
          break;
        }
        case "slots": {
          const l = slotLimit(ev);
          if (l) onSlotLimitRef.current?.(l);
          break;
        }
        case "ended":
          native.current.drop(ev.id);
          slotWin.current.drop(ev.id);
          if (shownSlot.current === ev.id) shownSlot.current = null;
          slotViews.current = slotViews.current.filter((v) => v !== ev.id);
          // PHONE-TASKS-1: swiped away in Recents = closed (it leaves the taskbar, the app stops); any other end stays as ended.
          if (slotEndIsExit(ev)) {
            (exited ?? close)(ev.id);
            break;
          }
          (ended ?? close)(ev.id);
          notifyRef.current?.(ev.text);
          break;
        case "error":
          if (shownSlot.current === ev.id) shownSlot.current = null;
          notifyRef.current?.(ev.text);
          break;
      }
    };
    send(slots, { op: "hello" });
    return () => void (slots.onmessage = null);
  }, [slots, close, minimize, ended, exited]);

  useEffect(() => {
    if (slots) return;
    const on = (ev: MessageEvent) => {
      const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: windows.current[id] ?? null }));
      void answer(frames, { source: ev.source, origin: ev.origin, data: ev.data }, backendRef.current).then((r) => {
        if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      });
    };
    window.addEventListener("message", on);
    return () => window.removeEventListener("message", on);
  }, [slots]);

  useEffect(() => {
    if (typeof MutationObserver === "undefined") return;
    let dark = osDark();
    const ob = new MutationObserver(() => {
      if (osDark() === dark) return;
      dark = osDark();
      const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
      for (const r of themeEvents(frames, winTokens(dark))) {
        if (slots) send(slots, { op: "reply", id: r.id, message: r.message });
        else (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }
    });
    ob.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => ob.disconnect();
  }, [slots]);
  // SVC-APP-2: the OS session locked or unlocked: every app page hears `os_session` (its process part hears the `session` event).
  useEffect(
    () =>
      os.onSession?.((locked) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
        for (const r of sessionEvents(frames, locked)) {
          if (slots) {
            const owner = frames.find((f) => f.window === r.to);
            if (owner) send(slots, { op: "reply", id: owner.id, message: r.message });
          } else (r.to as Window).postMessage(r.message, postTarget(r.origin));
        }
      }),
    [os, slots],
  );

  // SOURCES-LIVE-1: where apps come from changed (the OS noticed it by itself): every app page hears `os_sources_changed`, its
  // process part the `sources` event. One generic event; no app is special.
  useEffect(
    () =>
      os.onSourcesChanged?.((change) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
        for (const r of sourcesEvents(frames, change)) {
          if (slots) {
            const owner = frames.find((f) => f.window === r.to);
            if (owner) send(slots, { op: "reply", id: owner.id, message: r.message });
          } else (r.to as Window).postMessage(r.message, postTarget(r.origin));
        }
      }),
    [os, slots],
  );

  // OS-GAP-NET-1: an app's schedule is due (that app's frames only), and the network changed (every app frame).
  useEffect(() => {
    const post = (rs: { to: unknown; origin: string; message: Record<string, unknown> }[], frames: FrameEntry[]) => {
      for (const r of rs) {
        if (slots) {
          const owner = frames.find((f) => f.window === r.to);
          if (owner) send(slots, { op: "reply", id: owner.id, message: r.message });
        } else (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }
    };
    const entries = (): FrameEntry[] => Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
    const offWake = os.onAppWake?.((e) => {
      const f = entries();
      post(wakeEventsFor(f, e), f);
    }) ?? (() => {});
    const offNet = os.onNetwork?.(() => {
      const f = entries();
      post(networkEvents(f), f);
    }) ?? (() => {});
    const offKs = os.keystore?.onChange((s) => {
      const f = entries();
      post(keystoreEvents(f, s), f);
    }) ?? (() => {});
    return () => {
      offWake();
      offNet();
      offKs();
    };
  }, [os, slots]);

  // The sign-in window of an app (opened for its page by os_login_window_open) reports to THAT app's frame only.
  useEffect(
    () =>
      os.onFrameLogin((e) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
        const r = e.closed ? eventFor(frames, e.id, "os_login_closed") : e.url ? eventFor(frames, e.id, "os_login_url", { url: e.url }) : null;
        if (r && slots) send(slots, { op: "reply", id: e.id, message: r.message });
        else if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os, slots],
  );

  // BOS-NOTIFY-1: a click on a desktop notice of an app (the host already brought the app forward): told to THAT app's frame only.
  useEffect(
    () =>
      os.onFrameNotifyClick((e) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: windows.current[id] ?? null }));
        const r = eventFor(frames, e.id, "os_notify_click", { tag: e.tag ?? null, route: e.route ?? null });
        if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os],
  );

  // BOS-ARMORY-APP-1: Armory progress, an app's change and the OS update: told only to the frames of apps whose Armory call the
  // host answered (they hold armory.manage).
  useEffect(
    () =>
      os.onArmoryEvent?.((event, payload) => {
        // PHONE-ARMORY-2: on a phone the Armory app's page is in a slot; its events go there.
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
        const rs = armoryEventsFor(frames, ARMORY_HOLDERS, event, payload);
        if (slots) for (const r of slotReplies(frames, rs)) send(slots, { op: "reply", id: r.id, message: r.message });
        else for (const r of rs) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os, slots],
  );

  // ARMORY-PC-1: a route waits for the Armory app: its page (once it made an Armory call) is told to take it. A page that opens
  // later takes it at its start.
  useEffect(() => {
    if (!armoryRouteN) return;
    const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
    const rs = armoryEventsFor(frames, ARMORY_HOLDERS, "os_armory_route", { n: armoryRouteN });
    if (slots) for (const r of slotReplies(frames, rs)) send(slots, { op: "reply", id: r.id, message: r.message });
    else for (const r of rs) (r.to as Window).postMessage(r.message, postTarget(r.origin));
  }, [armoryRouteN, slots]);
  useEffect(() => {
    if (armoryNotices == null) return;
    const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
    const rs = armoryEventsFor(frames, ARMORY_HOLDERS, "os_armory_pc_notices", { state: armoryNotices });
    if (slots) for (const r of slotReplies(frames, rs)) send(slots, { op: "reply", id: r.id, message: r.message });
    else for (const r of rs) (r.to as Window).postMessage(r.message, postTarget(r.origin));
  }, [armoryNotices, slots]);

  // FS-API-1: a watched path under the OS root changed: told to THAT app's frame only.
  useEffect(
    () =>
      os.onFrameFsChanged((payload) => {
        // 216582d4: on a phone the app runs in its slot (no frame window here), so the change goes to its slot, as the armory
        // events above do; before, it was dropped and a sync round's records showed only after the app was reopened.
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
        const r = fsEventFor(frames, payload);
        if (!r) return;
        if (slots) for (const x of slotReplies(frames, [r])) send(slots, { op: "reply", id: x.id, message: x.message });
        else (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os, slots],
  );

  // OPEN-WITH-1: a file was handed to an app: told to THAT app's frame only (a frame not open yet takes it when its page loads).
  useEffect(
    () =>
      os.onOpenFile?.((payload) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: windows.current[id] ?? null }));
        const r = openFileEventFor(frames, payload);
        if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os],
  );

  // CAL-AGENT-1: an action call waits for an app: told to THAT app's frame only (a frame not open yet takes it when its page loads).
  useEffect(
    () =>
      os.onAppAction?.((payload) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: windows.current[id] ?? null }));
        const r = appActionEventFor(frames, payload);
        if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os],
  );

  // WM-2: a window of an app changed (state, closed, focus): told to THAT app's frame only.
  useEffect(
    () =>
      os.onWin((payload) => {
        const frames: FrameEntry[] = Object.entries(pagesRef.current).map(([id, p]) => ({ id, origin: p.origin, window: slots ? slotWin.current.token(id) : (windows.current[id] ?? null) }));
        const r = winEventFor(frames, payload);
        const id = (payload as { id?: string }).id;
        if (r && slots && id) send(slots, { op: "reply", id, message: r.message });
        else if (r) (r.to as Window).postMessage(r.message, postTarget(r.origin));
      }),
    [os, slots],
  );

  // OS-WINDOWS-1: the fill area is drawn at its main window's z, in the one stacking context it shares with the floats (App's
  // window-stack), so a fill app raised last is in front of Blog and the other floats. A press on its own chrome raises it here; a
  // click into its frame is seen by App (frameFocus.ts).
  const fill = !slots ? activeFill(m) : undefined;
  const covered = fill?.kind === "fill" && topDrawn(m) !== fill.wid;
  const areaRef = useRef<HTMLDivElement>(null);
  const raise = (e: { target: EventTarget | null }) => {
    // A windowed view is portaled into its float: its events bubble here through React, but it is not the fill area.
    if (!covered || !fill || !(e.target instanceof Node) || !areaRef.current?.contains(e.target)) return;
    const call = os.shellWin ? os.shellWin(fill.app, "os_win_focus", { wid: fill.wid }) : os.frameWin(fill.app, "os_win_focus", { wid: fill.wid });
    void call.then(() => winChanged?.(fill.app), () => {});
  };
  return (
    <div
      ref={areaRef}
      className={`absolute inset-0 ${m.active ? "pointer-events-auto" : "pointer-events-none"}`}
      style={{ zIndex: fill?.z ?? 0 }}
      onPointerDownCapture={raise}
      data-testid="app-area"
    >
      {m.views.map((id) => {
        const area = areaOf(m, id);
        const active = m.active === id;
        const page = pages[id];
        // WINDOW-MODEL-1: the view is the app's main window. Windowed (a float): its frame goes into the slot the float layer draws
        // (box, chrome, drag, z-order); fill: the desktop area as before, with a slim chrome only when the app turns a control on.
        const main = !slots ? mainOf(m, id) : undefined;
        const windowed = main?.kind === "float";
        const slot = windowed ? mainSlots?.[main!.wid] : undefined;
        if (windowed && !slot) return null;
        const chromeOn = main?.kind === "fill" && (main.chrome?.minimize || main.chrome?.close || main.chrome?.popOut);
        const view = (
          <div key={id} className={`absolute inset-0 bg-background ${active || windowed ? "" : "hidden"}`} data-view={id} data-kind={main?.kind}>
            {page && !slots && <Frame id={id} page={page} reload={reloads[id] ?? 0} active={active || windowed} onWindow={onWindow} />}
            {page && slots && area.kind !== "status" && !errors[id] && (
              <div className="absolute inset-0 grid place-items-center text-sm text-muted-foreground" data-slot-view={id}>
                <Button size="sm" onClick={() => { shownSlot.current = null; send(slots, openOp(id, page, labelOf(m, id), FRAME_FLAG)); shownSlot.current = id; }}>Show {labelOf(m, id)}</Button>
              </div>
            )}
            {(area.kind === "status" || errors[id]) && (
              <div className="absolute inset-0 z-10 grid place-items-center bg-background" role="status" data-view-status={id}>
                <div className="flex flex-col items-center gap-3 text-sm">
                  <span>{errors[id] ? `The app's page could not be shown: ${errors[id]}` : area.kind === "status" ? area.text : ""}</span>
                  {(errors[id] || (area.kind === "status" && area.retry)) && <Button size="sm" onClick={() => { setErrors(({ [id]: _e, ...rest }) => rest); setTick((t) => t + 1); retry(id); }}>Retry</Button>}
                </div>
              </div>
            )}
          </div>
        );
        if (slot) return createPortal(view, slot, id);
        if (!chromeOn || !main) return view;
        return (
          <div key={id} className={`absolute inset-0 ${active ? "" : "hidden"}`} data-view-chrome={id}>
            <FillChrome title={main.title || labelOf(m, id)} chrome={main.chrome!} onMinimize={() => minimize(id)} onClose={() => close(id)} onPopOut={os.shellWinPopOut ? () => void os.shellWinPopOut!(id, main.wid).then(() => winChanged?.(id), (e) => notify?.(errText(e))) : undefined}>
              {view}
            </FillChrome>
          </div>
        );
      })}
    </div>
  );
}

/** WINDOW-MODEL-1: a fill main window whose app asked for controls: the one chrome, maximized (no drag, no resize, no maximize). */
function FillChrome({ title, chrome, onMinimize, onClose, onPopOut, children }: { title: string; chrome: { minimize?: boolean; close?: boolean; popOut?: boolean }; onMinimize: () => void; onClose: () => void; onPopOut?: () => void; children: ReactNode }) {
  return (
    <WindowFrame
      title={title}
      maximized
      resizable={false}
      controls={{ minimize: chrome.minimize === true, maximize: false, close: chrome.close === true }}
      onMinimize={onMinimize}
      onClose={onClose}
      actions={chrome.popOut && onPopOut ? <ChromeButton label="Pop out to its own window" onClick={onPopOut}><ExternalLink size={14} /></ChromeButton> : undefined}
    >
      {children}
    </WindowFrame>
  );
}
