// SPDX-License-Identifier: MPL-2.0
// OS-NOTIFY-1 ("It is an OS"): apps' notices drawn inside BattalionOS with the kit, never as host OS toasts. The shell owns the
// state (useOsNotices); the toasts on the desktop and the tray's list only read it. A click opens the app and tells its frame
// `os_notify_click` (the host's `os_notice_click`), as a click on the old host toast did. The phone keeps its own platform view.
import { Bell, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { ago, Badge, Button, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger, NoticeCard } from "../kit";
import { addNotice, dropNotice, hideToast, noticeLine, toastsOf, trayLabel, TOAST_MS, type OsNotice } from "./osNotices";
import type { Os, OsNoticeIn } from "./os";

export type OsNotices = {
  list: OsNotice[];
  /** Open the notice's app (its route and tag go to the app's frame) and take the notice off the list. */
  open: (key: string) => void;
  /** The toast goes; the notice stays in the tray list. */
  hide: (key: string) => void;
  dismiss: (key: string) => void;
  clear: () => void;
};

/** The one owner of the in-OS notices: hears `os://os-notice`, hides each toast after `TOAST_MS`. `on` false (a phone) hears nothing. */
export function useOsNotices(os: Pick<Os, "onOsNotice" | "noticeClick" | "takeOsNotices">, on: boolean, fail?: (text: string) => void, onSync?: () => void): OsNotices {
  const [list, setList] = useState<OsNotice[]>([]);
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  const seq = useRef(0);
  const hide = useCallback((key: string) => {
    clearTimeout(timers.current.get(key));
    timers.current.delete(key);
    setList((l) => hideToast(l, key));
  }, []);
  useEffect(() => {
    if (!on || !os.onOsNotice) return;
    const add = (n: OsNoticeIn) => {
      const key = `n${++seq.current}`;
      setList((l) => addNotice(l, n, key, Date.now()));
      timers.current.set(key, setTimeout(() => hide(key), TOAST_MS));
    };
    const off = os.onOsNotice(add);
    // OS-NOTIFY-2: what the OS queued before this shell was up. The host hands each one out once, so it is added even if
    // this effect was re-run meanwhile.
    void os.takeOsNotices?.().then((own) => own.forEach(add)).catch((e) => fail?.(`Could not read the BattalionOS notices: ${e instanceof Error ? e.message : String(e)}`));
    const t = timers.current;
    return () => {
      off();
      t.forEach(clearTimeout);
      t.clear();
    };
  }, [os, on, hide, fail]);
  const dismiss = useCallback((key: string) => {
    clearTimeout(timers.current.get(key));
    timers.current.delete(key);
    setList((l) => dropNotice(l, key));
  }, []);
  const open = useCallback((key: string) => {
    const n = list.find((x) => x.key === key);
    dismiss(key);
    // COLL-SYNC-9: the OS's own collection notice (no app behind it) opens Settings > Sync.
    if (n && !n.id && n.route === "sync") onSync?.();
    if (n?.id && os.noticeClick) void os.noticeClick(n.id, n.tag, n.route).catch((e) => fail?.(`Could not open ${n.app}: ${e instanceof Error ? e.message : String(e)}`));
  }, [list, os, dismiss, fail, onSync]);
  const clear = useCallback(() => {
    timers.current.forEach(clearTimeout);
    timers.current.clear();
    setList([]);
  }, []);
  return { list, open, hide, dismiss, clear };
}

/** The toasts on the BattalionOS desktop (bottom right, above the windows): the app, the title and text, Open and a close X. */
export function OsNoticeToasts({ n }: { n: OsNotices }) {
  const shown = toastsOf(n.list);
  if (!shown.length) return null;
  return (
    <div className="pointer-events-none absolute bottom-3 right-3 z-[15] flex w-80 max-w-[calc(100%-1.5rem)] flex-col-reverse gap-2" aria-live="polite" data-os-toasts>
      {shown.map((x) => (
        <NoticeCard key={x.key} stacked className="pointer-events-auto m-0 shadow-lg" label={noticeLine(x)} data-os-toast={x.id}
          text={<><span className="block text-xs text-muted-foreground">{x.app}</span><span className="block font-medium">{x.title}</span>{x.text && <span className="block text-muted-foreground">{x.text}</span>}</>}
          actions={<>
            {x.id && <Button size="sm" onClick={() => n.open(x.key)}>Open</Button>}
            <Button size="sm" variant="ghost" aria-label={`Dismiss ${noticeLine(x)}`} onClick={() => n.hide(x.key)}><X /> Close</Button>
          </>} />
      ))}
    </div>
  );
}

/** The tray's bell: how many notices wait, and the list of them (newest first). A row opens its app; Clear all empties it. */
export function OsNoticeTray({ n }: { n: OsNotices }) {
  const count = n.list.length;
  const label = trayLabel(count);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="icon" className="relative shrink-0" aria-label={label} title={label} data-os-notice-tray={count}>
          <Bell />
          {count > 0 && <Badge className="absolute -right-1 -top-1 h-4 min-w-4 px-1 text-[10px]" data-os-notice-count={count}>{count > 99 ? "99+" : count}</Badge>}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" side="top" className="w-80" aria-label="Notifications">
        <DropdownMenuLabel>Notifications</DropdownMenuLabel>
        {count === 0 && <div className="px-1.5 py-2 text-xs text-muted-foreground" data-os-notice-empty>No notifications.</div>}
        {n.list.map((x) => (
          <DropdownMenuItem key={x.key} className="items-start" onSelect={() => n.open(x.key)} aria-label={`${x.id ? "Open" : "Dismiss"} ${noticeLine(x)}`} data-os-notice={x.id}>
            <span className="min-w-0 flex-1">
              <span className="flex gap-2 text-xs text-muted-foreground"><span className="truncate">{x.app}</span><span className="ml-auto shrink-0">{ago(x.at)}</span></span>
              <span className="block truncate font-medium">{x.title}</span>
              {x.text && <span className="block line-clamp-2 text-xs text-muted-foreground">{x.text}</span>}
            </span>
          </DropdownMenuItem>
        ))}
        {count > 0 && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={n.clear} data-os-notice-clear>Clear all</DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
