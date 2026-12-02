// SPDX-License-Identifier: Apache-2.0
// The controller: owns the model (store.ts), loads targets, the selected target's list and catalog, keeps them fresh from the
// engine's events, and runs every action. Writes that change images, data or trust go through the plan sheet (plan, the
// person allows, apply with the plan's hash); restart / start / stop and "Back up now" are session-level and run at once.
import { useCallback, useEffect, useMemo, useReducer, useState } from "react";
import { errText, type ServicesApi } from "./api";
import { initial, reduce, refusalText, type MainTab, type Model, type ServiceTab } from "./store";
import type { PlanRequest, Progress } from "./types";

export interface Actions {
  selectTarget(id: string): void;
  reload(): void;
  tab(t: MainTab): void;
  openService(id: string, tab?: ServiceTab): void;
  serviceTab(t: ServiceTab): void;
  closeService(): void;
  /** Opens the plan sheet for a write. */
  plan(req: PlanRequest): void;
  /** The sheet's Allow. */
  allow(): void;
  closeSheet(): void;
  restart(id: string): void;
  start(id: string): void;
  stop(id: string): void;
  backupNow(id: string): void;
  addCatalogFile(): void;
  dismissOutcome(id: string): void;
  dismissNotice(): void;
}

export function useServices(api: ServicesApi): { m: Model; a: Actions; notice: string | null; api: ServicesApi } {
  const [m, dispatch] = useReducer(reduce, initial);
  const [notice, setNotice] = useState<string | null>(null);

  const loadTargets = useCallback(async () => {
    try {
      dispatch({ type: "targets", load: { status: "ready", data: await api.targets() } });
    } catch (e) {
      dispatch({ type: "targets", load: { status: "error", error: refusalText(errText(e)) } });
    }
  }, [api]);

  const loadTarget = useCallback(
    async (target: string) => {
      const list = api.list(target).then(
        (data) => dispatch({ type: "installed", target, load: { status: "ready", data } }),
        (e) => dispatch({ type: "installed", target, load: { status: "error", error: refusalText(errText(e)) } }),
      );
      const cat = api.catalog(target).then(
        (data) => dispatch({ type: "catalog", target, load: { status: "ready", data } }),
        (e) => dispatch({ type: "catalog", target, load: { status: "error", error: refusalText(errText(e)) } }),
      );
      await Promise.all([list, cat]);
    },
    [api],
  );

  useEffect(() => {
    void loadTargets();
    const offs = [api.onProgress((p) => dispatch({ type: "progress", p })), api.onDone((d) => dispatch({ type: "done", d }))];
    return () => offs.forEach((off) => off());
  }, [api, loadTargets]);

  // The selected target's data: loaded when it changes, and again whenever the engine says it changed.
  useEffect(() => {
    if (m.target) void loadTarget(m.target);
  }, [m.target, loadTarget]);
  useEffect(
    () =>
      api.onChanged((t) => {
        if (!t || t === m.target) void (m.target && loadTarget(m.target));
      }),
    [api, m.target, loadTarget],
  );

  const target = m.target;
  const sheet = m.sheet;
  const a = useMemo<Actions>(() => {
    const placeholder = (service: string, op: Progress["op"], text: string): Progress => ({ target: target ?? "", service, op, step: "queued", text, percent: null });
    const session = (id: string, op: Progress["op"], text: string, run: () => Promise<void>) => {
      dispatch({ type: "started", p: placeholder(id, op, text) });
      run().catch((e) => dispatch({ type: "done", d: { target: target ?? "", service: id, op, ok: false, error: refusalText(errText(e)) } }));
    };
    return {
      selectTarget: (id) => dispatch({ type: "select-target", id }),
      reload: () => {
        void loadTargets();
        if (target) void loadTarget(target);
      },
      tab: (t) => dispatch({ type: "tab", tab: t }),
      openService: (id, tab) => dispatch({ type: "open-service", id, tab }),
      serviceTab: (t) => dispatch({ type: "service-tab", tab: t }),
      closeService: () => dispatch({ type: "close-service" }),
      plan: (req) => {
        dispatch({ type: "sheet-planning", req });
        api.plan(req).then(
          (planned) => dispatch({ type: "sheet-ready", planned }),
          (e) => dispatch({ type: "sheet-error", error: refusalText(errText(e)) }),
        );
      },
      allow: () => {
        if (sheet?.status !== "ready" || sheet.planned.plan.refused) return;
        const { req, planned } = sheet;
        dispatch({ type: "sheet-applying" });
        api.apply(req, planned.planSha256).then(
          () => {
            dispatch({ type: "started", p: placeholder(req.service, req.op, "Starting…") });
            dispatch({ type: "sheet-close" });
          },
          (e) => {
            const text = errText(e);
            // The plan moved under the person: show the new plan in the same sheet, never apply what they did not see.
            if (text.startsWith("plan-changed")) {
              dispatch({ type: "sheet-planning", req });
              api.plan(req).then(
                (p) => {
                  dispatch({ type: "sheet-ready", planned: p });
                  setNotice(refusalText(text));
                },
                (e2) => dispatch({ type: "sheet-error", error: refusalText(errText(e2)) }),
              );
            } else dispatch({ type: "sheet-error", error: refusalText(text) });
          },
        );
      },
      closeSheet: () => dispatch({ type: "sheet-close" }),
      restart: (id) => target && session(id, "restart", "Restarting…", () => api.restart(target, id)),
      start: (id) => target && session(id, "restart", "Starting…", () => api.start(target, id)),
      stop: (id) =>
        target &&
        api.stop(target, id).then(
          () => void loadTarget(target),
          (e) => dispatch({ type: "done", d: { target, service: id, op: "restart", ok: false, error: refusalText(errText(e)) } }),
        ),
      backupNow: (id) => target && session(id, "backup.run", "Backing up…", () => api.backupNow(target, id)),
      addCatalogFile: () =>
        void api.addCatalogFile().then(
          (path) => {
            if (path && target) {
              setNotice(`Catalog added: ${path}`);
              void loadTarget(target);
            }
          },
          (e) => setNotice(`Not added: ${refusalText(errText(e))}`),
        ),
      dismissOutcome: (id) => dispatch({ type: "dismiss-outcome", id }),
      dismissNotice: () => setNotice(null),
    };
  }, [api, target, sheet, loadTargets, loadTarget]);

  return { m, a, notice, api };
}
