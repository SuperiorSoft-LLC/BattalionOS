// SPDX-License-Identifier: MPL-2.0
// The taskbar: Start on the left, one button per live app (running dot, badge when it failed). The Start menu lists the installed
// apps, opens the Armory and exits BattalionOS. On a phone (AND-UI-1) the bar is the app switcher: it scrolls sideways, the buttons are
// finger sized, and Start spans the screen's width.
import { Boxes, LayoutGrid, Lock, Monitor, Power, RefreshCw, Settings, Wrench, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Badge, Button, Separator } from "../kit";
import { AppIcon } from "./AppIcon";
import type { BarItem, BarWindow } from "./store";

/** WM-3: what a click on a window in the taskbar asks the WM for (`os_win_focus` restores a minimized one first). */
export type WinOp = "focus" | "close" | "minimize";

/** WM-3: the windows of one app, above its button: title, icon, badge and a close X. A minimized window is always here. */
export function WindowList({ app, appIcon, windows, phone, onWin }: { app: string; appIcon: string | null; windows: BarWindow[]; phone: boolean; onWin: (wid: string, op: WinOp) => void }) {
  return (
    <div role="menu" aria-label={`${app} windows`} className={`absolute z-20 flex flex-col gap-1 rounded-lg border bg-popover p-2 shadow-lg ${phone ? "inset-x-2 bottom-16 max-h-[60vh] overflow-y-auto" : "bottom-12 w-64"}`}>
      {windows.map((w) => (
        <div key={w.wid} className="flex items-center gap-1" data-wid={w.wid}>
          <Button variant="ghost" size={phone ? "lg" : "sm"} className={`min-w-0 flex-1 justify-start ${w.attention ? "motion-safe:animate-pulse" : ""}`} role="menuitem" data-attention={w.attention || undefined} onClick={() => onWin(w.wid, "focus")} aria-label={`${w.title || app}${w.minimized ? " (minimized)" : ""}${w.memoryMb !== null ? ` (${w.memoryMb} MB)` : ""}${w.mark ? ` (${w.mark})` : ""}${w.attention ? " (needs attention)" : ""}`}>
            <AppIcon icon={w.icon ?? appIcon} className="size-4" />
            <span className={`truncate ${w.minimized ? "text-muted-foreground" : ""}`}>{w.title || app}</span>
            {w.memoryMb !== null && <span className="ml-auto shrink-0 text-xs text-muted-foreground" data-memory={w.memoryMb} title="Memory this window uses">{w.memoryMb} MB</span>}
            {w.mark && <Badge variant="destructive" data-badge={w.mark}>{w.mark}</Badge>}
          </Button>
          <Button variant="ghost" size="icon" className="shrink-0" aria-label={`Close ${w.title || app}`} onClick={() => onWin(w.wid, "close")}>
            <X />
          </Button>
        </div>
      ))}
    </div>
  );
}

/** What a click on a taskbar button with at most one window does: `task` shows or hides the app's view, `win` asks the WM.
 *  One window (or an ungrouped button): the view toggles and the window is restored and focused. MIN-FLOAT-1: a float's own button
 *  never touches the app's view: it restores the float on top (or raises it), and on the float that is on top it minimizes it. */
export function barClick(t: BarItem): { task: boolean; win: { wid: string; op: WinOp } | null } {
  if (t.float && t.wid) return { task: false, win: { wid: t.wid, op: t.active ? "minimize" : "focus" } };
  const w = t.windows[0];
  return { task: true, win: w && (t.wid || w.minimized) ? { wid: w.wid, op: "focus" } : null };
}

/** BOS-EXIT-TASKBAR-1: the menu of an app's button (right-click): End exits the app (as closing its main window does): its process
 *  stops and its button goes. Useful for an app running with no window (started in the background). */
export function AppMenu({ app, background, phone, onEnd }: { app: string; background: boolean; phone: boolean; onEnd: () => void }) {
  return (
    <div role="menu" aria-label={`${app} menu`} className={`absolute z-20 flex flex-col gap-1 rounded-lg border bg-popover p-2 shadow-lg ${phone ? "inset-x-2 bottom-16" : "bottom-12 w-64"}`}>
      {background && <div className="px-2 py-1 text-xs text-muted-foreground">{app} is running in the background. Its window is closed.</div>}
      <Button variant="ghost" size={phone ? "lg" : "sm"} className="justify-start" role="menuitem" onClick={onEnd}>
        <Power /> End {app}
      </Button>
    </div>
  );
}

export function Taskbar({ items, installedIds, label, icon, onOpen, onTask, onArmory, onConnectPc, onCheckOs, onRepair, onExit, start, onStart: setStart, phone = false, onSettings, onWin, onEnd, onLock, tray, computers }: { /** SWITCH-1: the computer menu (this computer and the paired ones), shown in Start. */ computers?: ReactNode; /** CM-UI3: "Lock keystore now" in Start (only while the keystore is unlocked). */ onLock?: () => void; /** CM-UI3: the status area at the bar's right end (the keystore's lock indicator). */ tray?: ReactNode; onEnd?: (id: string) => void; onWin?: (id: string, wid: string, op: WinOp) => void; items: BarItem[]; installedIds: string[]; label: (id: string) => string; icon: (id: string) => string | null; onOpen: (id: string) => void; onTask: (id: string) => void; onArmory: () => void; /** BOS-ARMORY-APP-1: "Repair Armory" (the desktop). */ onRepair?: () => void; /** ARMORY-PC-1: "Connect to PC" (a phone): Armory > Your PC, in the Armory app when it serves it. */ onConnectPc?: () => void; /** PHONE-UPDATE-SAFE-1: "Check for OS updates" (the host's own check, never through the Armory app). */ onCheckOs?: () => void; onExit: () => void; start: boolean; onStart: (open: boolean) => void; phone?: boolean; onSettings?: () => void }) {
  const menu = useRef<HTMLDivElement>(null);
  // WM-3: the app whose window list is open (one at a time; Start closes it).
  const [list, setList] = useState<string | null>(null);
  const listed = list ? items.find((t) => t.key === list && t.windows.length > 1) : undefined;
  // BOS-EXIT-TASKBAR-1: the button whose menu (End) is open.
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const menued = menuFor ? items.find((t) => t.key === menuFor && t.running && !t.float) : undefined;
  useEffect(() => {
    if (!start && !list && !menuFor) return;
    const shut = () => { setStart(false); setList(null); setMenuFor(null); };
    const away = (e: PointerEvent) => !menu.current?.contains(e.target as Node) && shut();
    const esc = (e: KeyboardEvent) => e.key === "Escape" && shut();
    document.addEventListener("pointerdown", away);
    document.addEventListener("keydown", esc);
    return () => {
      document.removeEventListener("pointerdown", away);
      document.removeEventListener("keydown", esc);
    };
  }, [start, list, menuFor, setStart]);
  const winOp = (id: string, wid: string, op: WinOp) => {
    if (op === "focus") { setList(null); onTask(id); }
    onWin?.(id, wid, op);
  };
  const click = (t: BarItem) => {
    setMenuFor(null);
    if (t.windows.length > 1 && !t.float) return setList(list === t.key ? null : t.key);
    setList(null);
    const c = barClick(t);
    if (c.task) onTask(t.id);
    if (c.win) onWin?.(t.id, c.win.wid, c.win.op);
  };
  const pick = (f: () => void) => () => {
    setStart(false);
    f();
  };

  return (
    <div ref={menu} data-layout={phone ? "phone" : "desktop"} className={`relative flex shrink-0 items-center gap-1 border-t bg-panel px-2 ${phone ? "h-14" : "h-12"}`}>
      {menued && onEnd && !start && <AppMenu app={label(menued.id)} background={menued.background === true} phone={phone} onEnd={() => { setMenuFor(null); onEnd(menued.id); }} />}
      {listed && !start && !menued && <WindowList app={label(listed.id)} appIcon={icon(listed.id)} windows={listed.windows} phone={phone} onWin={(wid, op) => winOp(listed.id, wid, op)} />}
      {start && (
        <div role="menu" aria-label="Start" className={`absolute z-20 flex flex-col gap-1 overflow-y-auto rounded-lg border bg-popover p-2 shadow-lg *:shrink-0 ${phone ? "inset-x-2 bottom-16 max-h-[70vh]" : "bottom-12 left-2 max-h-[calc(100vh-4rem)] w-64"}`}>
          <Button variant="ghost" className="justify-start" role="menuitem" onClick={pick(onArmory)}>
            <Boxes /> Armory
          </Button>
          {onRepair && (
            <Button variant="ghost" className="justify-start text-muted-foreground" role="menuitem" onClick={pick(onRepair)}>
              <Wrench /> Repair Armory
            </Button>
          )}
          {/* APPS-LATEST-1 (owner 12-12: one Armory only): Start has ONE Armory entry on every platform. It opens the Armory app, or
              the built-in panel when the app is missing or broken (armoryOpenTarget); the "missing" / "not working" notices also
              open the built-in panel. No second Armory item while the app works. */}
          {onConnectPc && (
            <Button variant="ghost" className="justify-start" role="menuitem" onClick={pick(onConnectPc)} data-start-connect-pc>
              <Monitor /> Connect to PC
            </Button>
          )}
          {onCheckOs && (
            <Button variant="ghost" className="justify-start text-muted-foreground" role="menuitem" onClick={pick(onCheckOs)} data-start-check-os>
              <RefreshCw /> Check for OS updates
            </Button>
          )}
          {computers}
          <Separator />
          <div className="px-2 pt-1 text-[11px] uppercase tracking-wide text-muted-foreground">Apps</div>
          {installedIds.length === 0 && <div className="px-2 py-1 text-xs text-muted-foreground">Nothing installed yet.</div>}
          {installedIds.map((id) => (
            <Button key={id} variant="ghost" className="justify-start" role="menuitem" onClick={pick(() => onOpen(id))}>
              <AppIcon icon={icon(id)} className="size-4" /> {label(id)}
            </Button>
          ))}
          <Separator />
          {onLock && (
            <Button variant="ghost" className="justify-start" role="menuitem" onClick={pick(onLock)} data-start-lock>
              <Lock /> Lock keystore now
            </Button>
          )}
          {onSettings && (
            <Button variant="ghost" className="justify-start" role="menuitem" onClick={pick(onSettings)}>
              <Settings /> Settings
            </Button>
          )}
          <Button variant="ghost" className="justify-start" role="menuitem" onClick={pick(onExit)}>
            <Power /> Exit BattalionOS
          </Button>
        </div>
      )}
      <Button variant={start ? "secondary" : "ghost"} size={phone ? "lg" : "sm"} className="shrink-0" aria-haspopup="menu" aria-expanded={start} onClick={() => { setList(null); setMenuFor(null); setStart(!start); }}>
        <LayoutGrid /> Start
      </Button>
      <Separator orientation="vertical" className="mx-1" />
      <div className={phone ? "flex min-w-0 flex-1 items-center gap-1 overflow-x-auto" : "contents"}>
      {items.map((t) => {
        const title = t.wid ? t.windows[0]?.title || label(t.id) : label(t.id);
        const count = t.windows.length > 1 ? t.windows.length : 0;
        return (
        <Button key={t.key} variant={t.active ? "secondary" : "ghost"} size={phone ? "lg" : "sm"} className={`relative flex-col gap-0 pb-1 ${phone ? "max-w-40 shrink-0" : ""} ${t.attention ? "motion-safe:animate-pulse" : ""}`} data-active={t.active} data-attention={t.attention || undefined} aria-haspopup={count ? "menu" : undefined} aria-expanded={count ? list === t.key : undefined} onClick={() => click(t)} onContextMenu={onEnd && t.running && !t.float ? (e) => { e.preventDefault(); setList(null); setStart(false); setMenuFor(menuFor === t.key ? null : t.key); } : undefined} title={t.background ? `${label(t.id)} is running in the background (its window is closed). Right-click to end it.` : undefined} data-background={t.background || undefined} data-ended={t.ended || undefined} data-float={t.float || undefined} data-minimized={(t.float && t.windows[0]?.minimized) || undefined} aria-label={`${title}${t.float && t.windows[0]?.minimized ? " (minimized)" : ""}${count ? ` (${count} windows)` : ""}${t.ended ? " (ended, tap to open again)" : ""}${t.background ? " (running in the background, no window)" : ""}${t.running ? " (running)" : ""}${t.badge ? " (needs attention)" : ""}${t.mark ? ` (${t.mark})` : ""}`}>
          <span className="flex items-center gap-1.5">
            <AppIcon icon={(t.wid && t.windows[0]?.icon) || icon(t.id)} className={`size-4 ${t.ended ? "opacity-50" : ""}`} /> <span className={`truncate ${t.ended || (t.float && t.windows[0]?.minimized) ? "text-muted-foreground" : ""}`}>{title}</span>
            {count > 0 && <span className="text-[10px] text-muted-foreground" data-count={count}>{count}</span>}
            {t.ended && <span className="text-[10px] text-muted-foreground">ended</span>}
            {t.background && <span className="text-[10px] text-muted-foreground">background</span>}
            {t.badge && <Badge variant="destructive">!</Badge>}
            {!t.badge && t.mark && <Badge variant="destructive" data-badge={t.mark}>{t.mark}</Badge>}
          </span>
          {t.running && <span className="absolute inset-x-3 bottom-0 h-0.5 rounded-full bg-ok" data-running="true" aria-hidden />}
        </Button>
        );
      })}
      </div>
      {tray && <div className="ml-auto flex shrink-0 items-center gap-1 pl-1" data-taskbar-tray>{tray}</div>}
    </div>
  );
}
