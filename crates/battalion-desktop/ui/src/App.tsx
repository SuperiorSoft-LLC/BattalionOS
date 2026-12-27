// SPDX-License-Identifier: MPL-2.0
// The shell: reads the installed list from the host, owns the model, wires the views. An app opens inside this window (os_open_app_window
// -> os://app-open): its page fills the app area above the taskbar, in a frame that is hidden, never reloaded, on minimize.
import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { Button, NoticeCard, RefusalBanner, type BannerTone } from "../kit";

/** REF-UI-1: the shell notice: its text and the tone it is drawn in. */
type Notice = { text: string; tone: BannerTone };
import { lockedOut, readWaiting } from "./waiting";
import { closeAsks, closeNoticeSeen, CLOSE_NOTICE_TEXT } from "./closeNotice";
import { firstRunInstalled, firstRunNoticeText } from "./firstRunNotice";
import { Armory, type PairOfferIn } from "./Armory";
import { pairChannel, PairBridge } from "./pairLink";
import { packageChannel, PackageBridge } from "./packageIn";
import { noticesChannel, NoticesBridge, type NoticeRoute, type NoticesState } from "./phoneNotices";
import { AppFrames } from "./AppFrames";
import { Desktop } from "./Desktop";
import { PhoneSettings } from "./PhoneSettings";
import { OpenWithChooser } from "./OpenWithChooser";
import { FilePickerHost } from "./FilePicker";
import { pickerHost } from "./webFiles";
import type { ChooseOpenWith } from "./AppFrames";
import { send, slotChannel } from "./slots";
import { FirstRun } from "./FirstRun";
import { errText, hostPlatform, taskbarGroupWindows, type ArmoryOp, type Os } from "./os";
import { backStep, layoutFor, useBackGesture, type Layout } from "./phone";
import { armoryHasUpdate, confirmText, isRefusal, osReadyText, refusedNotice, runOsUpdate, withoutCode, type OsPhase, type OsUpdateInfo } from "./osUpdate";
import { armoryCallBreaks, armoryLoadFailed, armoryOpenTarget, checkOsNow, pcRouteTarget, type NoticeStep } from "./osUpdateSafe";
import { appView, barItems, mainOf, needsStart, ARMORY_ICON, iconIds, iconOf, initial, labelOf, managerOf, homeIcons, startAppIds, reduce, runAppOp, showFirstRun, topDrawn, winListIds, type Win } from "./store";
import { frameOwner, watchFrameFocus } from "./frameFocus";
import { exitApp as runExit, type ExitDeps } from "./exit";
import { Taskbar, type WinOp } from "./Taskbar";
import { ComputerMenu, RemoteDesktopView, useComputerSwitch } from "./ComputerSwitch";
import { FloatWindows } from "./FloatWindows";
import { reopenWindows } from "./reopenWindows";
import { appAt, takeEarlyTap } from "./earlyTaps";
import { ResizeEdges, TitleBar } from "./TitleBar";
import { cleanInset, NO_INSET, SHELL_CLASS, shellStyle } from "./shellLayout";
import { PersonalPrompt } from "./PersonalPrompt";
import { CollectionPrompt } from "./CollectionPrompt";
import { SyncConsentSheet } from "./SyncConsentSheet";
import { syncApi } from "./os";
import type { SyncSheetEntry } from "./sync";
import { ActionPrompt } from "./ActionPrompt";
import { ActionPromptPhone } from "./ActionPrompt.phone";
import type { ActionOffer, CollectionRequest, PersonalOffer } from "./os";
import { answerTone, PERSONAL_RECHECK_MS } from "./personal";
import { remoteAnswerText } from "./remoteApprove";
import { PcApprovalSheet } from "./PcApprovalSheet";
import { OsNoticeToasts, OsNoticeTray, useOsNotices } from "./OsNoticeViews";
import { useKeystore } from "./useKeystore";
import { keystoreWaits, useServerKeystores } from "./serverKeystore";
import { KeystoreSheet } from "./KeystoreSheet";
import { SignRequestDialog } from "./SignRequestDialog";
import { KeystoreSheetPhone } from "./KeystoreSheet.phone";
import { LockButton } from "./KeystoreSettings";
import { NetOriginSheet } from "./NetOriginSheet";
import { useNetOrigins } from "./useNetOrigins";
import { PromptDockButton } from "./PromptWindow";
import { AskWindow } from "./AskWindow";
import { useAsks } from "./useAsks";
import { LoadingCover } from "./LoadingCover";
import { tellAround } from "./remoteReady";
import { ArmoryRouteQueue, armoryShellAnswer, PC_ICON, PC_ICON_LABEL, type ArmoryRoute } from "./armoryRoutes";
import { allPcsOffline, findPcNotices, loadSeen, noticeTarget, pcNoticeText, saveSeen, startPcPoll, type PcNotice } from "./pcNotices";

import { CONNECTION_LOST_TEXT, useConnectionLost } from "./connection";

export function App({ os, platform = hostPlatform }: { os: Os; platform?: () => Promise<string | null> }) {
  const [m, dispatch] = useReducer(reduce, initial);
  const [armory, setArmory] = useState(false);
  const [start, setStart] = useState(false);
  // AND-UI-1: the layout follows the host's platform. AND-6: until it answers, the user agent decides (a phone opens with one tap
  // from the first moment) and the desktop shows a loading state that holds taps, so no early tap is lost.
  const [layout, setLayout] = useState<Layout>(() => layoutFor(null, navigator.userAgent));
  const [platformKnown, setPlatformKnown] = useState(false);
  // WEB-4: what this host refuses is absent from its feature list; a screen hides it (no device if-statements). Null until it answers.
  const [features, setFeatures] = useState<string[] | null>(null);
  useEffect(() => void os.platform?.().then((p) => setFeatures(p.features), () => setFeatures([])), [os]);
  const [server, setServer] = useState(false);
  useEffect(() => void platform().then((p) => { setServer(p === "server"); setLayout(layoutFor(p, navigator.userAgent)); setPlatformKnown(true); }), [platform]);
  const phone = layout === "phone";
  const connectionLost = useConnectionLost(os);
  const canCheckOs = features?.includes("osUpdate") !== false;
  // SWITCH-1: the computer menu in Start, and a paired computer's own desktop shown full-screen in place of this one.
  const computers = useComputerSwitch(os.peers, start, os.onPersonChanged);
  // CM-UI2: the platform views rule: the action prompt has a phone sibling.
  const ActionView = phone ? ActionPromptPhone : ActionPrompt;
  // SVC-APP-2: the OS keystore: one owner of its state; an app that needs it open asks (`os://keystore-request`) and this sheet shows.
  const ks = useKeystore(os.keystore);
  // KEYS-UI-1: signing keys only in the window on the computer that keeps them (a host with its own dialogs, never a browser or a
  // phone; the host refuses the others too). A job that asks for a signature opens Settings, where the request shows.
  const keysHere = !phone && features?.includes("nativeDialogs") ? os.signingKeys : undefined;
  const KeystoreView = phone ? KeystoreSheetPhone : KeystoreSheet;
  // OS-GAP-NET-1: an app asks to connect to a server the person chose (`os://net-origin-request`); the OS's own sheet answers.
  const netAsk = useNetOrigins(os.net);
  // OS-ASK-QUEUE-5: the OS queue of requests to the person; the OS is the one window that takes them (and a secret) in.
  const asks = useAsks(os.ask);
  // BOS-LAYOUT-1: maximized, the window's overflow past the work area (the shell pads itself by it so the taskbar stays on screen).
  const [inset, setInset] = useState(NO_INSET);
  useEffect(() => {
    const read = os.window.workAreaInset;
    if (phone || !read) return;
    let live = true;
    const off = os.window.onMaximized((max) => {
      if (!max) return live && setInset(NO_INSET);
      read().then((i) => live && setInset(cleanInset(i)), () => live && setInset(NO_INSET));
    });
    return () => {
      live = false;
      off();
    };
  }, [os, phone]);
  // REF-UI-1: a notice is {text, tone}; the tone is set with the notice, never guessed by comparing texts
  // (PERSONAL-UPDATE-HANG-1's success notice is drawn green, every other notice stays the red refusal).
  const [notice, setNote] = useState<Notice | null>(null);
  const setNotice = useCallback((text: string | null, tone: BannerTone = "danger") => setNote(text === null ? null : { text, tone }), []);
  // OS-NOTIFY-1: apps' notices inside BattalionOS (toasts + the tray list), never host OS toasts. PHONE-PARITY-1: the phone too
  // (UNIFY-4: its host sends os://os-notice like the desktop's; the app slot's own system notification is separate).
  const openSyncRef = useRef<() => void>(() => {});
  const osNotices = useOsNotices(os, true, setNotice, () => openSyncRef.current());
  const [firstRunIds, setFirstRunIds] = useState<string[]>([]);
  // BOS-AND-SELFUPDATE-1: the version whose "ready" notice was put off (it comes back for a newer one).
  const [osPutOff, setOsPutOff] = useState<string | null>(null);
  const [osInfo, setOsInfo] = useState<OsUpdateInfo | null>(null);
  const [osPhase, setOsPhase] = useState<OsPhase>({ kind: "idle" });

  // WINDOW-MODEL-1: on the desktop every app window, its main window included, is a row of the host's window manager: the views
  // follow its main windows (store `projectViews`), and opening, minimizing and closing an app are window calls. A phone has no
  // windows of its own and keeps its slot views.
  const wmOn = !phone && platformKnown && !!os.shellWinMain && !!os.shellWin;
  useEffect(() => dispatch({ type: "wm", on: wmOn }), [wmOn]);
  const mRef = useRef(m);
  mRef.current = m;
  const winCall = useCallback((id: string, cmd: string, args: Record<string, unknown>) => (os.shellWin ? os.shellWin(id, cmd, args) : os.frameWin(id, cmd, args)), [os]);
  const reopening = useRef(new Set<string>());
  const loadWins = useCallback((id: string) => {
    if (phone) return; // no window calls on a phone yet (WM-2)
    void winCall(id, "os_win_list", {}).then((r) => {
      const wins = Array.isArray(r) ? (r as Win[]) : [];
      if (!wins.length && reopening.current.has(id)) return; // a restarted server that does not know the window yet
      dispatch({ type: "wins-loaded", id, wins });
    }, () => {});
  }, [winCall, phone]);
  const openMain = useCallback((id: string) => os.shellWinMain!(id).then(() => loadWins(id)), [os, loadWins]);
  // RUNNING-TRUTH-1: the windows left open while the server restarted are opened again on the new run (reopenWindows.ts).
  useEffect(() => {
    if (!wmOn) return;
    return os.onReconnect?.(() => void reopenWindows(mRef.current, { os, winCall, pending: reopening.current, settled: loadWins }));
  }, [wmOn, os, winCall, loadWins]);
  // OS-WINDOWS-1: a click (or Tab) into an app's frame brings its window to the front, a fill app as much as a float
  // (Blog): one z-order (store `topDrawn`). And a frame left holding focus under the window now in front lets it go, so the next click
  // into it is seen again (frameFocus.ts).
  const topWid = topDrawn(m);
  useEffect(() => {
    if (!wmOn) return;
    return watchFrameFocus({ win: window, doc: document }, (frame) => {
      const w = frameOwner(mRef.current, frame);
      if (!w || topDrawn(mRef.current) === w.wid) return;
      void winCall(w.app, "os_win_focus", { wid: w.wid }).then(() => loadWins(w.app), () => {});
    });
  }, [wmOn, winCall, loadWins]);
  useEffect(() => {
    const a = document.activeElement;
    if (!wmOn || !topWid || !(a instanceof HTMLIFrameElement)) return;
    const w = frameOwner(mRef.current, a);
    if (w && w.wid !== topWid) a.blur();
  }, [wmOn, topWid]);
  /** The main window call `cmd` for app `id`; false when it has no main window (the plain view path then). */
  const mainCall = useCallback((id: string, cmd: string): boolean => {
    const w = mainOf(mRef.current, id);
    if (!wmOn || !w) return false;
    void winCall(id, cmd, { wid: w.wid }).then(() => {
      if (cmd === "os_win_close") dispatch({ type: "win-closed", id, wid: w.wid });
      loadWins(id);
    }, (e) => setNotice(errText(e)));
    return true;
  }, [wmOn, winCall, loadWins]);
  const loadInstalled = useCallback(async () => {
    try {
      dispatch({ type: "installed-loaded", apps: await os.listApps() });
    } catch (e) {
      dispatch({ type: "installed-failed", error: errText(e) });
    }
  }, [os]);
  const loadCatalog = useCallback(async () => {
    dispatch({ type: "catalog-loading" });
    try {
      dispatch({ type: "catalog-loaded", catalog: await os.catalog() });
      // BOS-PRE-025: the host works out each installed app's `available` from the feed it just read, so the Installed row
      // shows "Update to X" only once the installed list is read again.
      void loadInstalled();
    } catch (e) {
      dispatch({ type: "catalog-failed", error: errText(e) });
    }
  }, [os, loadInstalled]);

  useEffect(() => {
    void loadInstalled();
    void loadCatalog();
    const offChange = os.onChange(() => void loadInstalled());
    const offProgress = os.onProgress((p) => dispatch({ type: "progress", p }));
    const offOpen = os.onOpen((id) => showRef.current(id));
    const offEnsure = os.onEnsure?.((id) => dispatch({ type: "view-ensure", id }));
    // BOS-30: the OS's own update. A host without it (or a feed that is down) leaves the row hidden; nothing is shown as an error.
    const osUpdates = features?.includes("osUpdate") !== false;
    if (osUpdates) void os.osUpdateState().then(setOsInfo, () => {});
    const offOs = osUpdates ? os.onOsUpdate(setOsInfo) : () => {};
    // SOURCES-LIVE-1: the OS noticed a source change by itself (a repo, os.json, a catalog or a feed): the lists and the update
    // marks are read again, with no restart and no page of ours polling.
    const offSources = os.onSourcesChanged?.(() => void loadCatalog()) ?? (() => {});
    // BOS-DEFAULT-INF: the default apps the first open installed are named once (the host sends `done` on that run only).
    // The run may finish before this listens, so the host holds the ids until taken: ask now, and again on `done`.
    const takeNotice = () => void os.takeFirstRunNotice().then((ids) => { if (ids.length) { setFirstRunIds(ids); void loadInstalled(); } }, () => {});
    takeNotice();
    const offFirstRun = os.onFirstRun((e) => { if (firstRunInstalled(e).length) takeNotice(); });
    return () => {
      offSources();
      offFirstRun();
      offOs();
      offChange();
      offProgress();
      offOpen();
      offEnsure?.();
    };
  }, [os, loadInstalled, loadCatalog]);

  // An app that stops or crashes has no event of its own: while a view is open the list is read again every 2 seconds.
  const watching = m.views.length > 0;
  useEffect(() => {
    if (!watching) return;
    const t = setInterval(() => void loadInstalled(), 2000);
    return () => clearInterval(t);
  }, [watching, loadInstalled]);

  const open = useCallback(
    async (id: string) => {
      try {
        // The host checks the app and says `os://app-open`; the view shows "Starting…" while a stopped app starts.
        await os.openAppWindow(id);
        await show(id);
        // The list this callback holds can be older than the app (the first open of a new window, a fresh install): read it again.
        const fresh = m.installed.some((a) => a.id === id) ? m : reduce(m, { type: "installed-loaded", apps: await os.listApps() });
        if (needsStart(fresh, id)) {
          void loadInstalled();
          await os.startApp(id);
        }
        await loadInstalled();
      } catch (e) {
        setNotice(`Could not open ${id}: ${errText(e)}`);
        await loadInstalled();
      }
    },
    [os, m, loadInstalled],
  );
  // BOS-19: a start from outside (`BattalionOS --open <id>`, a Start menu shortcut): the app opens as by its icon; an app that is
  // not installed shows its place in the Armory.
  const takeRequest = useCallback(async () => {
    try {
      const id = await os.takeOpenRequest();
      if (!id) return;
      const apps = await os.listApps();
      if (apps.some((a) => a.id === id)) {
        await open(id);
      } else {
        setNotice(`${id} is not installed here. Install it from the Armory.`);
        openArmoryRef.current();
      }
    } catch (e) {
      // Locked (a start with sign-in on): the request stays with the host and is asked for again at the sign-in.
      if (!lockedOut(errText(e))) setNotice(`Could not open the requested app: ${errText(e)}`);
    }
  }, [os, open]);
  useEffect(() => {
    void takeRequest();
    return os.onOpenRequest(() => void takeRequest());
    // Once per window start and per request; `open` changes with the model and must not re-run a request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [os]);
  // PERSONAL-APPS-1: an agent's app waits for this person's Install / Decline; the first waiting one is shown.
  const [personal, setPersonal] = useState<PersonalOffer[]>([]);
  const loadPersonal = useCallback(async () => {
    if (!os.personalRequests) return;
    await readWaiting(() => os.personalRequests!(), setPersonal);
  }, [os]);
  useEffect(() => {
    void loadPersonal();
    return os.onPersonalRequest?.(() => void loadPersonal());
  }, [os, loadPersonal]);
  // REMOTE-APPROVE-1: a paired phone answered first: the prompt closes with "Approved from <phone>".
  useEffect(() => os.onPersonalAnswered?.((e) => {
    const t = remoteAnswerText(e);
    setNotice(t.text, t.tone);
    void loadPersonal();
    if (e.state === "approved") { void loadInstalled(); void loadCatalog(); }
  }), [os, loadPersonal, loadInstalled, loadCatalog]); // eslint-disable-line react-hooks/exhaustive-deps
  // OS-INBOX-1: the reader of agents' requests is stuck or broken: say so (the cause is in os.log); clear it when it works again.
  useEffect(() => os.onInboxTrouble?.((e) => setNotice(e.trouble ? e.message : null, e.trouble ? "danger" : undefined)), [os]); // eslint-disable-line react-hooks/exhaustive-deps
  // While a prompt shows, the list is read again now and then: a request answered or withdrawn elsewhere goes away.
  useEffect(() => {
    if (personal.length === 0) return;
    const t = setInterval(() => void loadPersonal(), PERSONAL_RECHECK_MS);
    return () => clearInterval(t);
  }, [personal.length, loadPersonal]);
  // CAL-AGENT-1: a write action an agent asked an app for waits for this person's Allow / Decline; the first waiting one is shown.
  const [actions, setActions] = useState<ActionOffer[]>([]);
  const loadActions = useCallback(async () => {
    if (!os.actionRequests) return;
    await readWaiting(() => os.actionRequests!(), setActions);
  }, [os]);
  useEffect(() => {
    void loadActions();
    return os.onActionRequest?.(() => void loadActions());
  }, [os, loadActions]);
  useEffect(() => {
    if (actions.length === 0) return;
    const t = setInterval(() => void loadActions(), PERSONAL_RECHECK_MS);
    return () => clearInterval(t);
  }, [actions.length, loadActions]);
  const answerAction = useCallback(
    async (rid: string, approve: boolean, planGaveUp?: string, always?: boolean) => {
      const r = await os.actionAnswer!(rid, approve, planGaveUp, always);
      setNotice(r.message, "ok");
      await loadActions();
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [os, loadActions],
  );
  // COLL-SYNC-4 (PC): a paired phone asks to sync a collection; the first waiting request is shown (after any app prompt).
  const [collReqs, setCollReqs] = useState<CollectionRequest[]>([]);
  const loadCollReqs = useCallback(async () => {
    if (phone || !os.collectionRequests) return;
    await readWaiting(() => os.collectionRequests!(), setCollReqs);
  }, [os, phone]);
  useEffect(() => {
    if (phone) return;
    void loadCollReqs();
    const offReq = os.onCollectionRequest?.(() => void loadCollReqs());
    const offAns = os.onCollectionAnswered?.((e) => {
      if (e.by.startsWith("phone:")) setNotice(e.state === "granted" ? "Sync allowed on your phone" : "Sync declined on your phone", "ok");
      void loadCollReqs();
    });
    return () => {
      offReq?.();
      offAns?.();
    };
  }, [os, phone, loadCollReqs]); // eslint-disable-line react-hooks/exhaustive-deps
  // REVIEW-NEXT-2 D3: what came while this window's person was away or the screen was locked is shown when they are back.
  useEffect(() => os.onSignedIn?.(() => {
    void takeRequest();
    void loadPersonal();
    void loadActions();
    void loadCollReqs();
  }), [os, keysHere, loadPersonal, loadActions, loadCollReqs]); // eslint-disable-line react-hooks/exhaustive-deps
  const answerColl = useCallback(
    async (r: CollectionRequest, allow: boolean) => {
      await os.collectionAnswer!(r.deviceId, r.slug, allow);
      setNotice(allow ? `${r.deviceName} can sync your ${r.title} now` : `${r.title} is not synced with ${r.deviceName}`, "ok");
      await loadCollReqs();
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [os, loadCollReqs],
  );
  // Closing a prompt (its X) is not an answer: it is hidden until the next request; the agent keeps waiting.
  const [hidden, setHidden] = useState<string[]>([]);
  const shown = personal.filter((o) => !hidden.includes(o.rid));
  const actionsShown = actions.filter((o) => !hidden.includes(o.rid));
  const collShown = collReqs.filter((o) => !hidden.includes(o.rid));
  const answerPersonal = useCallback(
    async (rid: string, approve: boolean) => {
      const r = await os.personalAnswer!(rid, approve);
      setNotice(r.message, answerTone(r.state) === "ok" ? "ok" : "danger");
      await loadPersonal();
      if (r.state === "approved") {
        await loadInstalled();
        void loadCatalog();
      }
    },
    [os, loadPersonal, loadInstalled, loadCatalog],
  );
  // Show app `id`: its main window opens or comes forward (the WM), or, on a phone, its slot view.
  const show = useCallback(async (id: string) => {
    if (!wmOn) return dispatch({ type: "view-open", id });
    await openMain(id);
  }, [wmOn, openMain]);
  // The slot the float layer gives each windowed main window (AppFrames puts the app's frame there).
  const [mainSlots, setMainSlots] = useState<Record<string, HTMLElement | null>>({});
  const onMainSlot = useCallback((wid: string, el: HTMLElement | null) => setMainSlots((s) => (s[wid] === el ? s : { ...s, [wid]: el })), []);
  // COLL-SYNC-7 (phone): the consent sheet of an app that just opened ("<App> wants your PC's <title>. Sync <title> with <PC>?").
  const [syncSheet, setSyncSheet] = useState<SyncSheetEntry[]>([]);
  // PHONE-SYNC-LIVE-1: on a phone the app runs in its own slot, in front of this page, so a sheet shown here alone is never
  // seen. When the sheet has entries, the app steps back (as Back does), the shell comes to the front to ask, and the app is
  // shown again once the sheet is answered (`syncReturn`).
  const syncReturn = useRef<string | null>(null);
  const askSync = useCallback((id: string, name: string) => {
    if (!phone) return;
    syncApi.sheet(id, name).then((e) => {
      if (!e.length) return;
      setSyncSheet((q) => [...q, ...e]);
      const c = slotChannel();
      if (c) {
        syncReturn.current = id;
        if (mRef.current.active === id) dispatch({ type: "view-minimize", id });
        send(c, { op: "front" });
      }
    }, () => undefined);
  }, [phone]);
  // AUDIT-FIX-1: the sheet names the app by its display name ("Calendar wants…"), never by its id.
  const showNow = (id: string) => void show(id).then(() => askSync(id, labelOf(mRef.current, id)), (e) => setNotice(`Could not open ${id}: ${errText(e)}`));
  const showRef = useRef(showNow);
  showRef.current = showNow;
  const minimize = useCallback((id: string) => { if (!mainCall(id, "os_win_minimize")) dispatch({ type: "view-minimize", id }); }, [mainCall]);
  // BOS-EXIT-TASKBAR-2: close is Exit: closing the main window makes the host stop the app (its button goes until it is opened again).
  // Without a main window (no window manager, a phone) the view closes (on a phone that ends its slot) and the app is stopped here.
  // PHONE-CLOSE-X-1: the phone is no exception any more: its X stops the app's worker too (exit.ts). Minimize keeps the app running.
  const exitDeps = useCallback(
    (closeMain: (id: string) => boolean): ExitDeps => ({
      closeMain,
      closeView: (id) => dispatch({ type: "view-close", id }),
      stop: (id) => os.stopApp(id),
      stopped: () => void loadInstalled(),
      failed: (id, e) => setNotice(`Could not end ${labelOf(mRef.current, id)}: ${errText(e)}`),
    }),
    [os, loadInstalled],
  );
  const exitApp = useCallback((id: string) => runExit(id, exitDeps((i) => mainCall(i, "os_win_close"))), [exitDeps, mainCall]);
  const closeView = exitApp;
  const endedView = useCallback((id: string) => dispatch({ type: "view-ended", id }), []);
  // PHONE-TASKS-1: an app swiped away in Android's Recents is closed like Android closes it: its view goes (its slot is already
  // gone) and the app is stopped, so it leaves the taskbar. Stopping an app with no process is a no-op.
  const exitedView = useCallback((id: string) => runExit(id, exitDeps(() => false)), [exitDeps]);
  // AND-6: phone Settings ("Apps open at once"); the host owns the value and reports it with the slots.
  const [settings, setSettings] = useState(false);
  const [slotLimit, setSlotLimit] = useState<{ inUse: number; max: number } | null>(null);
  // FS-API-1: desktop Settings show the OS root folder (read from the host when opened).
  const [filesRoot, setFilesRoot] = useState<string | null>(null);
  // OPEN-WITH-1: the default app per file type, read when Settings open.
  const [defaultApps, setDefaultApps] = useState<Record<string, string> | null>(null);
  const openDesktopSettings = useCallback(() => {
    setSettings(true);
    os.fsInfo().then((r) => setFilesRoot(r.root), (e) => setFilesRoot(`not available: ${errText(e)}`));
    os.openWithDefaults?.().then(setDefaultApps, () => setDefaultApps({}));
  }, [os]);
  openSyncRef.current = phone ? () => setSettings(true) : openDesktopSettings;
  const forgetDefault = useCallback((ext: string) => void os.openWithDefaults?.(ext).then(setDefaultApps, (e) => setNotice(`Could not forget the default app: ${errText(e)}`)), [os]);
  // OPEN-WITH-1: the "Open with" chooser: one at a time; a new request cancels the one on screen.
  const [chooser, setChooser] = useState<{ req: Parameters<ChooseOpenWith>[0]; done: (p: { appId: string; always: boolean } | null) => void } | null>(null);
  const chooseOpenWith = useCallback<ChooseOpenWith>(
    (req) =>
      new Promise((resolve) =>
        setChooser((prev) => {
          prev?.done(null);
          return { req, done: (p) => { setChooser(null); resolve(p); } };
        }),
      ),
    [],
  );
  const setInUse = useCallback((n: number) => { const c = slotChannel(); if (c) send(c, { op: "config", inUse: n }); }, []);
  const retry = useCallback(
    async (id: string) => {
      try {
        await os.startApp(id);
      } catch (e) {
        setNotice(`Could not start ${id}: ${errText(e)}`);
      }
      await loadInstalled();
    },
    [os, loadInstalled],
  );
  // A taskbar button: the view that is showing goes back to the desktop (it keeps its state); any other opens or shows.
  // WINDOW-MODEL-1: the app's button stands for its main window: showing (fill on top, or the top windowed one) minimizes it,
  // anything else opens or restores it. Without a main window (a phone) the view toggles as before.
  const task = useCallback((id: string) => {
    const up = m.wm && mainOf(m, id) ? barItems(m).find((t) => t.key === id)?.active === true : m.active === id;
    return up ? minimize(id) : void open(id);
  }, [m, minimize, open]);
  // REF-UI-3: install is one more app op through the one runner.
  const op = useCallback(
    (id: string, kind: ArmoryOp) => {
      const run = { update: (i: string) => os.update(i), rollback: os.rollback, remove: os.remove, install: (i: string) => os.install(i) }[kind];
      void runAppOp({ run: (i) => run(i), listApps: () => os.listApps() }, dispatch, id, kind, errText).then((ok) => ok && void loadCatalog());
    },
    [os, loadCatalog],
  );
  const install = useCallback((id: string) => op(id, "install"), [op]);
  // TRUST-1: "Accept" on the different-source prompt: the same op again, carrying the person's answer.
  const acceptSource = useCallback(
    (id: string, kind: ArmoryOp, acc: { source: string; fingerprint: string; powers: string[] }) => {
      const run = kind === "install" ? (i: string) => os.install(i, undefined, acc) : (i: string) => os.update(i, false, acc);
      void runAppOp({ run, listApps: () => os.listApps() }, dispatch, id, kind, errText).then((ok) => ok && void loadCatalog());
    },
    [os, loadCatalog],
  );
  // UPDATE-LIVE-1: "Update now" (the app checkpoints at once) and "Later" (applies at its next start or idle moment).
  const updateNow = useCallback(
    (id: string) => void runAppOp({ run: (i) => os.update(i, true), listApps: () => os.listApps() }, dispatch, id, "update", errText).then((ok) => ok && void loadCatalog()),
    [os, loadCatalog],
  );
  const later = useCallback(
    (id: string) =>
      void os.updateLater(id).then(
        async () => {
          dispatch({ type: "op-dismissed", id });
          dispatch({ type: "installed-loaded", apps: await os.listApps() });
        },
        (e) => dispatch({ type: "op-failed", id, op: "update", error: errText(e) }),
      ),
    [os],
  );
  const setChannel = useCallback(
    (id: string, channel: string) =>
      void os.setChannel(id, channel).then(
        async () => dispatch({ type: "installed-loaded", apps: await os.listApps() }),
        (e) => dispatch({ type: "op-failed", id, op: "update", error: errText(e) }),
      ),
    [os],
  );
  // KEY-MISMATCH-UPDATE-1: another publisher's version, after the fingerprint confirm; shown like an update while it runs.
  const switchSource = useCallback(
    (id: string, source: string, fingerprint: string) =>
      void runAppOp({ run: (i) => os.switchSource!(i, source, fingerprint), listApps: () => os.listApps() }, dispatch, id, "update", errText).then((ok) => ok && void loadCatalog()),
    [os, loadCatalog],
  );
  const exit = useCallback(() => void os.exit().catch((e) => setNotice(`Could not exit: ${errText(e)}`)), [os]);
  // BOS-EXIT-TASKBAR-1/2: End (the menu of an app's button) is the same Exit as closing the app's main window.
  const end = exitApp;

  // BOS-34: X hides the window; the first time it says so first, with Exit beside it.
  const [closeNotice, setCloseNotice] = useState(false);
  const hideWindow = useCallback(() => { closeNoticeSeen(localStorage); setCloseNotice(false); void os.window.close(); }, [os]);
  const closeWindow = useCallback(() => (closeAsks(localStorage) ? setCloseNotice(true) : void os.window.close()), [os]);

  // The back gesture on a phone: the Start menu closes first, then the Armory, then an open app goes back to the desktop (it keeps its state).
  useBackGesture(phone, backStep(armory, m.active, start) !== null, () => {
    const step = backStep(armory, m.active, start);
    if (step === "close-start") setStart(false);
    else if (step === "close-armory") setArmory(false);
    else if (step === "to-desktop" && m.active) minimize(m.active);
  });

  const startIds = useMemo(() => startAppIds(m), [m]);
  // SERVER-READY-1: on a server whose keystore is locked the sites cannot be changed: said here for the paired ones, and on a server for itself.
  const ownWaits = server && ks.status ? keystoreWaits({ keystore: ks.status, apps: startIds.map((id) => ({ id, installed: true })) }) : null;
  useServerKeystores(os.peers, ownWaits, osNotices.post, osNotices.retract);
  // BOS-ARMORY-APP-1: on the desktop the Armory is an app (the one holding armory.manage): its icon is an app icon like any other,
  // and "Open Armory" opens it in the standard app window. PHONE-ARMORY-1: the phone too, once the Armory app is installed (the
  // OS carries it); without it the phone falls back to its built-in Armory panel (and its own icon), which also keeps the
  // pairing, package-file and PC notice flows below.
  const manager = managerOf(m);
  // ARMORY-PC-1: a phone's home screen also has "Connect to PC" (Armory > Your PC).
  const icons = useMemo(() => (phone ? [...homeIcons(m, phone), PC_ICON] : homeIcons(m, phone)), [m, phone]);
  const [armoryMissing, setArmoryMissing] = useState(false);
  // PCREPO-6: while BattalionOS is open (a phone with a paired PC) ask each PC every pcRepo.pollMinutes (longer while it is offline), and
  // again when the app comes back to the foreground. A new app or a newer version raises a notice once per version.
  const [pcNotices, setPcNotices] = useState<PcNotice[]>([]);
  const [pcFocus, setPcFocus] = useState<{ id: string; n: number } | null>(null);
  const pcSeen = useRef<Set<string> | null>(null);
  const pcAuto = useRef(false);
  const pollPc = useRef<() => void>(() => {});
  useEffect(() => {
    if (!phone || !os.pcSources) return;
    const poll = startPcPoll(async () => {
      const info = await os.pcSources!();
      pcAuto.current = info.autoUpdate;
      if (!info.sources.length) return { minutes: info.pollMinutes, offline: false };
      if (info.autoUpdate) await os.pcAutoUpdate?.().catch(() => {});
      const c = await os.catalog();
      dispatch({ type: "catalog-loaded", catalog: c });
      void loadInstalled();
      return { minutes: info.pollMinutes, offline: allPcsOffline(c) };
    });
    pollPc.current = poll.now;
    const onVisible = () => document.visibilityState === "visible" && poll.now();
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      poll.stop();
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [os, phone, loadInstalled]);
  useEffect(() => {
    if (!phone || !m.loaded) return;
    const seen = (pcSeen.current ??= loadSeen());
    const fresh = findPcNotices(m.catalog, m.installed, seen, pcAuto.current);
    setPcNotices((cur) => {
      const still = cur.filter((n) => findPcNotices(m.catalog, m.installed, new Set(), pcAuto.current).some((x) => x.key === n.key));
      if (!fresh.length) return still.length === cur.length ? cur : still;
      for (const n of fresh) seen.add(n.key);
      saveSeen(seen);
      return [...still, ...fresh];
    });
  }, [phone, m.catalog, m.installed, m.loaded]);
  const top = pcNotices[0];
  const openPcNotice = (n: PcNotice) => {
    const page = noticeTarget(n).page;
    // ARMORY-PC-1: the Armory app's entry for that app when it serves Your PC; else the built-in panel's.
    routeArmoryRef.current({ kind: "pcApp", app: page }, () => {
      setPcFocus({ id: page, n: Date.now() });
      setArmory(true);
    });
    setPcNotices((cur) => cur.filter((x) => x.key !== n.key));
  };
  // The phone's built-in Armory panel (the fallback, and the pairing / package-file / PC notice flows that only it has).
  const openPanel = useCallback(() => {
    setArmory(true);
    void loadCatalog();
    void os.osUpdateCheck().then(setOsInfo, () => {});
  }, [loadCatalog, os]);
  // PHONE-UPDATE-SAFE-1: the Armory app is broken here when it failed to load or its calls were refused / its OS calls failed;
  // "Open Armory" then opens the built-in panel (which has the OS row), and a notice says so once.
  const [armoryCallsBroken, setArmoryCallsBroken] = useState<string | null>(null);
  const [brokenNotice, setBrokenNotice] = useState(false);
  const armoryBroken = armoryCallsBroken !== null || armoryLoadFailed(manager, m.installed);
  const onCallFailed = useCallback((id: string, cmd: string, error: string) => {
    if (id !== manager || !armoryCallBreaks(cmd, error)) return;
    setArmoryCallsBroken((cur) => { if (cur === null) setBrokenNotice(true); return error; });
  }, [manager]);
  const openArmory = useCallback(() => {
    const to = armoryOpenTarget(phone, manager, armoryBroken);
    if (to === "app" && manager) {
      setArmoryMissing(false);
      void open(manager);
    } else if (to === "panel") {
      openPanel();
    } else {
      setArmoryMissing(true);
    }
  }, [phone, manager, armoryBroken, open, openPanel]);
  // PHONE-UPDATE-SAFE-1: "Check for OS updates" (Start, Settings): the host's own os_update_check, no Armory in the path. A newer OS
  // shows the ready notice (even one put off before); otherwise the answer is a one-line notice.
  const [osStep, setOsStep] = useState<NoticeStep>("ready");
  const checkOs = useCallback(() => {
    void checkOsNow(os, errText).then((r) => {
      if (r.kind === "failed") return setNotice(r.text);
      setOsInfo(r.info);
      if (r.kind === "available") { setSettings(false); setOsPutOff(null); setOsStep("ready"); setOsPhase({ kind: "idle" }); }
      else setNotice(r.text, "ok");
    });
  }, [os, setNotice]);
  // OS-LOCAL-CHANNEL-2: a refused installer leaves no "Try again": the ready notice goes (the host cleared the offer) and the
  // refusal, with its real reason, is the one-line notice below.
  const installOs = useCallback(() => {
    setOsStep("ready");
    void runOsUpdate(os, (p) => setOsPhase(p.kind === "failed" && isRefusal(p.error) ? { kind: "idle" } : p.kind === "failed" ? { kind: "failed", error: withoutCode(p.error) } : p), errText);
  }, [os]);
  // OS-LOCAL-CHANNEL-2: the OS refused an installer (from here or from the Armory app): say so once, with the real reason.
  const refusedShown = useRef<string | null>(null);
  useEffect(() => {
    const r = refusedNotice(osInfo);
    if (!r || r.key === refusedShown.current) return;
    refusedShown.current = r.key;
    setNotice(r.text);
  }, [osInfo, setNotice]);
  const openPanelRef = useRef(openPanel);
  openPanelRef.current = openPanel;
  const openArmoryRef = useRef(openArmory);
  openArmoryRef.current = openArmory;
  // ARMORY-PC-1: the pairing link, the package files, PC notices and "Connect to PC" go to the Armory app when it serves Your PC
  // (it holds armory.pc and works): queued as a route its page takes, then the app opens. Otherwise the built-in panel, as before.
  const pcInApp = !!m.installed.find((a) => a.id === manager)?.armoryPc;
  const routes = useRef(new ArmoryRouteQueue());
  const [routeN, setRouteN] = useState(0);
  const routeArmory = useCallback((r: ArmoryRoute, panel: () => void) => {
    if (manager && pcRouteTarget(phone, manager, armoryBroken, pcInApp) === "app") {
      routes.current.push(r);
      setRouteN((n) => n + 1);
      setArmoryMissing(false);
      void open(manager);
    } else panel();
  }, [phone, manager, armoryBroken, pcInApp, open]);
  const routeArmoryRef = useRef(routeArmory);
  routeArmoryRef.current = routeArmory;
  // "Connect to PC" (Start, the phone's home screen): Your PC in the Armory app, else in the built-in panel.
  const [pcTab, setPcTab] = useState<number | null>(null);
  useEffect(() => { if (!armory) setPcTab(null); }, [armory]);
  const connectPc = useCallback(() => routeArmory({ kind: "pc" }, () => { setPcTab(Date.now()); openPanel(); }), [routeArmory, openPanel]);
  // PCREPO-5: a `battalion://pair` deep link (the camera read the PC's QR) and the Scan QR button, over the Android host's
  // `bosPair` channel. The link opens Armory > Your PC with the host-checked confirm; nothing pairs until the person taps Pair.
  const [pairOffer, setPairOffer] = useState<PairOfferIn | null>(null);
  const pairBridge = useMemo(() => {
    const c = pairChannel();
    return c ? new PairBridge(c, (text) => routeArmoryRef.current({ kind: "pair", text }, () => setPairOffer((o) => ({ text, n: (o?.n ?? 0) + 1 })))) : null;
  }, []);
  useEffect(() => {
    if (pairOffer && phone) openPanelRef.current();
  }, [pairOffer?.n, phone]);
  // DEV-INSTALL-1: a .bosapp opened with BattalionOS, shared to it, or picked in Armory > Installed > Install from file (Android
  // host, `bosPackage`): Armory opens and runs the host-checked install of that file.
  const [pkgIn, setPkgIn] = useState<{ path: string; name: string; n: number } | { error: string; n: number } | null>(null);
  const packageBridge = useMemo(() => {
    const c = packageChannel();
    return c
      ? new PackageBridge(c, (e) => {
          // ARMORY-PC-1: to the Armory app when it serves these; else the built-in panel's Installed tab.
          if (e.kind === "file") routeArmoryRef.current({ kind: "package", path: e.path, name: e.name }, () => setPkgIn((o) => ({ path: e.path, name: e.name, n: (o?.n ?? 0) + 1 })));
          else if (e.kind === "error") routeArmoryRef.current({ kind: "packageError", error: e.error }, () => setPkgIn((o) => ({ error: e.error, n: (o?.n ?? 0) + 1 })));
        })
      : null;
  }, []);
  useEffect(() => {
    if (pkgIn && phone) openPanelRef.current();
  }, [pkgIn?.n, phone]);
  // PUSH-1: notices from the paired PC while BattalionOS is closed (Android host, `bosNotices`). A tapped one opens Armory >
  // Your PC on the app it names, or the app it came from when that app is on this phone.
  const [noticesState, setNoticesState] = useState<NoticesState | null>(null);
  // REMOTE-APPROVE-1: the approval sheet a tapped "Approve install" notice opens.
  const [approval, setApproval] = useState<{ rid: string; n: number } | null>(null);
  const openRouteRef = useRef<(r: NoticeRoute) => void>(() => {});
  openRouteRef.current = (r: NoticeRoute) => {
    if (r.kind === "pc") {
      const app = r.app;
      routeArmoryRef.current(app ? { kind: "pcApp", app } : { kind: "pc" }, () => {
        if (app) setPcFocus({ id: app, n: Date.now() });
        openPanelRef.current();
      });
    } else if (r.kind === "sync") {
      openSyncRef.current();
    } else if (r.kind === "approve") {
      setApproval({ rid: r.rid, n: Date.now() });
    } else if (r.kind === "app" && appView(m, r.id).kind === "installed") {
      void open(r.id);
    }
  };
  const noticesBridge = useMemo(() => {
    const c = noticesChannel();
    return c ? new NoticesBridge(c, (r) => openRouteRef.current(r), setNoticesState) : null;
  }, []);
  // ARMORY-PC-1: the Armory calls the shell answers for the Armory app (only one holding armory.pc): its routes, Scan QR, the PC
  // notices switch and the phone's package picker (the Android host's channels).
  const noticesStateRef = useRef(noticesState);
  noticesStateRef.current = noticesState;
  const armoryShell = useCallback(
    (id: string, cmd: string, args: Record<string, unknown>) =>
      armoryShellAnswer(m.installed, id, cmd, args, {
        take: () => routes.current.take(),
        scan: pairBridge ? () => pairBridge.scan() : undefined,
        notices: noticesBridge ? { state: () => noticesStateRef.current, fast: (on) => noticesBridge.fast(on), permission: () => noticesBridge.permission() } : undefined,
        pickPackage: packageBridge ? () => packageBridge.pick() : undefined,
      }),
    [m.installed, pairBridge, noticesBridge, packageBridge],
  );
  // BOS-ARMORY-APP-1: "Repair Armory": the OS puts its own copy back (no Armory needed for this, nor for the OS update).
  const repairArmory = useCallback(() => {
    setArmoryMissing(false);
    void os.armoryRepair?.().then(
      () => { setNotice("The Armory was repaired.", "ok"); void loadInstalled(); },
      (e) => setNotice(`Could not repair the Armory: ${errText(e)}`),
    );
  }, [os, loadInstalled, setNotice]);
  // AND-6 (f4f965ad): once the desktop is drawn, a tap made earlier (splash, blank page, loading state) opens the icon under it.
  const ready = m.loaded && platformKnown;
  // PAIR-FIX-1: shown inside a paired computer's window, tell that window the desktop is up.
  useEffect(() => { if (ready) tellAround("ready"); }, [ready]);
  // WM-3: the taskbar shows each app's windows (read from the WM); a click there restores, focuses or closes one through the WM.
  useEffect(() => void taskbarGroupWindows().then((on) => dispatch({ type: "group-windows", on })), []);
  useEffect(() => os.onWin((p) => {
    const e = p as { id?: unknown; wid?: unknown; change?: unknown };
    if (typeof e.id !== "string") return;
    if (e.change === "closed" && typeof e.wid === "string") dispatch({ type: "win-closed", id: e.id, wid: e.wid });
    loadWins(e.id);
  }), [os, loadWins]);
  const winIds = winListIds(m).join(",");
  useEffect(() => { for (const id of winIds ? winIds.split(",") : []) loadWins(id); }, [winIds, loadWins]);
  const winOp = useCallback((id: string, wid: string, op: WinOp) => {
    // WINDOW-MODEL-1: a click on the OS taskbar is the OS's call (no `window` permission of the app is asked).
    void winCall(id, op === "focus" ? "os_win_focus" : op === "minimize" ? "os_win_minimize" : "os_win_close", { wid }).then(() => {
      if (op === "close") dispatch({ type: "win-closed", id, wid });
      loadWins(id);
    }, (e) => setNotice(errText(e)));
  }, [os, loadWins]);
  const openRef = useRef<(id: string) => void>(() => {});
  openRef.current = (id) => (id === ARMORY_ICON ? openArmory() : id === PC_ICON ? connectPc() : void open(id));
  useEffect(() => {
    if (!ready) return;
    void takeEarlyTap().then((t) => {
      if (!t || !phone) return;
      requestAnimationFrame(() => { const id = appAt(t.x, t.y); if (id) openRef.current(id); });
    });
  }, [ready]); // eslint-disable-line react-hooks/exhaustive-deps
  const view = useCallback((id: string) => appView(m, id), [m]);
  const label = useCallback((id: string) => (id === ARMORY_ICON ? "Armory" : id === PC_ICON ? PC_ICON_LABEL : labelOf(m, id)), [m]);
  // The update mark (an OS or app update) sits on the Armory's icon: the built-in one on a phone, the Armory app's on the desktop.
  const badge = useCallback((id: string) => (id === ARMORY_ICON || id === manager ? (armoryHasUpdate(m.installed, osInfo) ? "↑" : pcNotices.length ? String(pcNotices.length) : (m.installed.find((a) => a.id === id)?.badge ?? null)) : (m.installed.find((a) => a.id === id)?.badge ?? null)), [m, manager, osInfo, pcNotices.length]);
  const icon = useCallback((id: string) => iconOf(m, id), [m]);

  const osReady = osReadyText(osInfo, osPutOff);

  return (
    <div className={SHELL_CLASS} data-layout={layout} data-shell style={shellStyle(phone, inset, PHONE_INSETS)}>
      {!phone && <ResizeEdges win={os.window} />}
      <TitleBar win={os.window} appName={m.active ? labelOf(m, m.active) : null} onClose={closeWindow} phone={phone} />
      {connectionLost && <NoticeCard data-connection-lost text={CONNECTION_LOST_TEXT} actions={null} />}
      {closeNotice && (
        <NoticeCard role="alertdialog" label="BattalionOS keeps running" stacked text={CLOSE_NOTICE_TEXT} actions={<>
          <Button size="sm" onClick={hideWindow}>Hide the window</Button>
          <Button size="sm" variant="ghost" onClick={() => { setCloseNotice(false); exit(); }}>Exit BattalionOS</Button>
        </>} />
      )}
      {firstRunIds.length > 0 && (
        <NoticeCard text={firstRunNoticeText(firstRunIds.map(label))} actions={<>
          <Button size="sm" variant="ghost" onClick={openArmory}>Open Armory</Button>
          <Button size="sm" variant="ghost" aria-label="Dismiss" onClick={() => setFirstRunIds([])}>OK</Button>
        </>} />
      )}
      {top && (
        <NoticeCard data-pc-notice text={pcNoticeText(top)} actions={<>
          <Button size="sm" onClick={() => openPcNotice(top)}>View</Button>
          {top.kind === "update" && <Button size="sm" variant="outline" onClick={() => { setPcNotices((c) => c.filter((x) => x.key !== top.key)); op(top.id, "update"); }}>Update</Button>}
          <Button size="sm" variant="ghost" aria-label="Dismiss" onClick={() => setPcNotices((c) => c.slice(1))}>Not now</Button>
        </>} />
      )}
      {armoryMissing && (
        <NoticeCard role="alertdialog" label="The Armory is missing" text="The Armory is not installed or could not be loaded. Repair puts back the copy that came with BattalionOS (its settings stay)." actions={<>
          {os.armoryRepair && <Button size="sm" onClick={repairArmory}>Repair Armory</Button>}
          <Button size="sm" variant="outline" onClick={() => { setArmoryMissing(false); openPanel(); }}>Open built-in Armory</Button>
          <Button size="sm" variant="ghost" aria-label="Dismiss" onClick={() => setArmoryMissing(false)}>Close</Button>
        </>} />
      )}
      {brokenNotice && !armory && (
        <NoticeCard role="alertdialog" data-armory-broken label="The Armory app is not working" text={`The Armory app could not reach BattalionOS${armoryCallsBroken ? ` (${armoryCallsBroken})` : ""}. Open Armory now opens the built-in Armory, which also updates BattalionOS.`} actions={<>
          <Button size="sm" onClick={() => { setBrokenNotice(false); openPanel(); }}>Open built-in Armory</Button>
          {os.armoryRepair && <Button size="sm" variant="outline" onClick={() => { setBrokenNotice(false); repairArmory(); }}>Repair Armory</Button>}
          <Button size="sm" variant="ghost" aria-label="Dismiss" onClick={() => setBrokenNotice(false)}>Close</Button>
        </>} />
      )}
      {(osReady || osPhase.kind !== "idle") && !armory && osInfo && (
        // PHONE-UPDATE-SAFE-1: the shell's own OS update. Update installs through the host's os_update_install from here, on the
        // phone and the desktop, whether or not an Armory app is installed or working: a broken app never locks the OS out.
        <NoticeCard data-os-ready role={osStep === "confirm" ? "alertdialog" : undefined} label={osStep === "confirm" ? "Update BattalionOS" : undefined}
          text={osPhase.kind === "failed" ? `Could not update BattalionOS: ${osPhase.error}` : osPhase.kind === "working" ? `Updating BattalionOS${osInfo.available ? ` to ${osInfo.available.version}` : ""}…` : osStep === "confirm" ? confirmText(osInfo) : (osReady ?? "")}
          actions={osPhase.kind === "working" ? null : <>
            {osPhase.kind === "failed" ? <Button size="sm" onClick={installOs}>Try again</Button>
              : osStep === "confirm" ? <Button size="sm" onClick={installOs}>Update now</Button>
              : <Button size="sm" onClick={() => setOsStep("confirm")}>Update</Button>}
            <Button size="sm" variant="ghost" aria-label="Later" onClick={() => { setOsStep("ready"); setOsPhase({ kind: "idle" }); setOsPutOff(osInfo.available?.version ?? null); }}>Later</Button>
          </>} />
      )}
      <div className="px-3 pt-2 empty:hidden">
        <RefusalBanner tone={notice?.tone ?? "danger"} text={notice?.text ?? (m.listError ? `Could not read the installed apps: ${m.listError}` : null)} onDismiss={() => setNotice(null)} />
      </div>
      <Desktop ids={icons} view={view} label={label} icon={icon} tapOpens={phone} badge={badge} onOpen={(id) => openRef.current(id)}>
        {/* OS-WINDOWS-1: the fill area and the floats in ONE isolated stacking context: each is drawn at its window's z (the WM's), so
            the window raised last is in front, and no z here reaches the Loading cover or the taskbar. */}
        <div className="pointer-events-none absolute inset-0 isolate z-[5]" data-testid="window-stack">
          <AppFrames m={m} os={os} chooseOpenWith={chooseOpenWith} winChanged={loadWins} close={closeView} ended={endedView} exited={exitedView} onSlotLimit={setSlotLimit} minimize={minimize} retry={(id) => void retry(id)} notify={setNotice} mainSlots={mainSlots} onCallFailed={onCallFailed} armoryShell={armoryShell} armoryRouteN={routeN} armoryNotices={pcInApp ? noticesState : null} />
          {!phone && <FloatWindows m={m} os={os} changed={loadWins} notify={setNotice} onSlot={onMainSlot} />}
        </div>
        <OsNoticeToasts n={osNotices} />
        {!ready && <LoadingCover />}
        {showFirstRun(m) && !armory && <FirstRun m={m} install={install} openArmory={openArmory} dismiss={() => dispatch({ type: "dismiss-first-run" })} />}
        {armory && <Armory m={m} pairOffer={pairOffer} pcTab={pcTab} focus={pcFocus} pcCount={pcNotices.length} pc={os.pcSources && features?.includes("pcLink") !== false ? { list: () => os.pcSources!(), pair: (t, d) => os.pcPair!(t, d), check: (t) => (os.pcPairCheck ? os.pcPairCheck(t) : Promise.reject(new Error("This BattalionOS cannot check pairing codes."))), scan: pairBridge ? () => pairBridge.scan() : undefined, unpair: (id) => os.pcUnpair!(id), autoUpdate: () => os.pcAutoUpdate!(), developerInstalls: os.developerInstalls ? (on) => os.developerInstalls!(on) : undefined, changed: () => void loadCatalog(), approvals: os.pcApprovals && os.pcApprovalAnswer ? () => setApproval({ rid: "", n: Date.now() }) : undefined, notices: noticesBridge ? { state: noticesState, fast: (on) => noticesBridge.fast(on), permission: () => noticesBridge.permission() } : undefined } : undefined} repos={os.localRepos ? { list: () => os.localRepos!(), add: (n) => os.addLocalRepo!(n), rename: (n, to) => os.renameLocalRepo!(n, to), remove: (n) => os.removeLocalRepo!(n), link: os.linkLocalRepo ? (n, p) => os.linkLocalRepo!(n, p) : undefined, changed: () => void loadCatalog() } : undefined} folder={os.installFromFolder ? { install: (req) => os.installFromFolder!(req), changed: () => void loadCatalog(), settled: (id) => dispatch({ type: "op-done", id }), pick: packageBridge ? () => packageBridge.pick() : undefined, incoming: pkgIn } : undefined} osRow={{ info: osInfo, phase: osPhase, install: () => void runOsUpdate(os, setOsPhase, errText), dismiss: () => setOsPhase({ kind: "idle" }), setChannel: os.osUpdateSetChannel ? (c) => void os.osUpdateSetChannel!(c).then(setOsInfo, (e) => setOsPhase({ kind: "failed", error: errText(e) })) : undefined, auto: os.autoUpdateGet && os.autoUpdateSet ? { get: () => os.autoUpdateGet!(), set: (p) => os.autoUpdateSet!(p) } : undefined }} a={{ install, update: (id) => op(id, "update"), updateNow, later, rollback: (id) => op(id, "rollback"), setChannel, switchSource: os.switchSource ? switchSource : undefined, acceptSource, remove: (id) => op(id, "remove"), dismiss: (id) => dispatch({ type: "op-dismissed", id }), open: (id) => void open(id), reload: () => void loadCatalog(), close: () => setArmory(false) }} />}
      </Desktop>
      <Taskbar items={barItems(m)} installedIds={startIds} label={label} icon={icon} onOpen={(id) => void open(id)} onTask={task} onArmory={openArmory} onConnectPc={phone ? connectPc : undefined} onCheckOs={canCheckOs ? checkOs : undefined} onRepair={os.armoryRepair ? repairArmory : undefined} onExit={exit} onEnd={phone ? undefined : end} start={start} onStart={setStart} phone={phone} onSettings={phone ? (slotChannel() ? () => setSettings(true) : undefined) : openDesktopSettings} onWin={winOp} onLock={ks.status?.unlocked ? () => void ks.lockNow().catch((e) => setNotice(`Could not lock the keystore: ${errText(e)}`)) : undefined} tray={<><PromptDockButton /><OsNoticeTray n={osNotices} /><LockButton ks={ks} phone={phone} osLock={features?.includes("osLock") !== false} /></>}
        computers={<ComputerMenu here={computers.here} entries={computers.entries} busy={computers.busy} error={computers.error} onPick={(c) => computers.open(c, () => setStart(false))} />} />
      {computers.remote && <RemoteDesktopView key={computers.remote.url} remote={computers.remote} here={computers.here} phone={phone} onBack={computers.back} onRetry={computers.retry} retrying={computers.busy !== null} error={computers.error} />}
      {syncSheet[0] && <SyncConsentSheet api={syncApi} entry={syncSheet[0]} done={(sent) => { const e0 = syncSheet[0]!; setNotice(sent ? `Asked ${e0.pcName} to sync ${e0.title}` : null, "ok"); setSyncSheet((q) => q.slice(1)); const back = syncReturn.current; if (syncSheet.length === 1 && back) { syncReturn.current = null; if (mRef.current.views.includes(back)) void show(back); } }} />}
      {settings && <PhoneSettings actionRules={os.actionRules && os.actionRuleRemove ? { list: os.actionRules, remove: os.actionRuleRemove } : undefined} sync={syncApi} open={settings} onOpenChange={setSettings} limit={slotLimit} setInUse={setInUse} phone={phone} filesRoot={phone ? undefined : filesRoot} defaultApps={phone || !os.openWithDefaults ? undefined : defaultApps} forgetDefault={forgetDefault} pcRepo={phone ? undefined : os.pcRepo} keystore={ks} osLock={features?.includes("osLock") !== false} net={os.net} path={phone ? undefined : os.path} users={os.users} signingKeys={keysHere} peers={os.peers} telemetry={os.telemetry} browserAccess={phone ? undefined : os.browserAccess} privateFolders={phone ? undefined : os.privateFolders} onCheckOs={canCheckOs ? checkOs : undefined} notice={notice} onNoticeDismiss={() => setNotice(null)} />}
      {keysHere && <SignRequestDialog api={keysHere} ks={ks} />}
      {ks.sheet && <KeystoreView key={ks.sheet.kind} ks={ks} />}
      {!ks.sheet && !netAsk.current && asks.current && <AskWindow key={asks.current.id} req={asks.current} waiting={asks.waiting} reply={asks.reply} ks={ks} />}
      {!ks.sheet && netAsk.current && <NetOriginSheet key={netAsk.current.rid} req={netAsk.current} answer={netAsk.answer} />}
      {chooser && <OpenWithChooser req={chooser.req} done={chooser.done} />}
      {os.webFiles && <FilePickerHost host={pickerHost} api={os.webFiles} />}
      {!shown[0] && actionsShown[0] && os.actionAnswer && <ActionView key={actionsShown[0].rid} offer={actionsShown[0]} answer={(approve, planGaveUp, always) => answerAction(actionsShown[0]!.rid, approve, planGaveUp, always)} later={() => setHidden((h) => [...h, actionsShown[0]!.rid])} />}
      {approval && os.pcApprovals && os.pcApprovalAnswer && (
        <PcApprovalSheet key={approval.n} api={{ pcApprovals: os.pcApprovals, pcApprovalAnswer: os.pcApprovalAnswer }} rid={approval.rid} onClose={() => setApproval(null)} onDone={(t) => setNotice(t, "ok")} />
      )}
      {!shown[0] && !actionsShown[0] && collShown[0] && os.collectionAnswer && <CollectionPrompt key={collShown[0].rid} req={collShown[0]} answer={(allow) => answerColl(collShown[0]!, allow)} later={() => setHidden((h) => [...h, collShown[0]!.rid])} />}
      {shown[0] && os.personalAnswer && <PersonalPrompt key={shown[0].rid} offer={shown[0]} answer={(approve) => answerPersonal(shown[0]!.rid, approve)} later={() => setHidden((h) => [...h, shown[0]!.rid])} />}
    </div>
  );
}

/** A phone's system bars: the Android host pads its view by them already (MainActivity); where a WebView reports them as safe-area
 *  insets instead, the shell keeps clear of them itself. */
const PHONE_INSETS: React.CSSProperties = {
  paddingTop: "env(safe-area-inset-top)",
  paddingBottom: "env(safe-area-inset-bottom)",
  paddingLeft: "env(safe-area-inset-left)",
  paddingRight: "env(safe-area-inset-right)",
  boxSizing: "border-box",
};
