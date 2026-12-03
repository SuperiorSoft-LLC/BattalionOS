// SPDX-License-Identifier: Apache-2.0
// The controller: owns the model (store.ts), loads targets, the selected target's list and catalog, keeps them fresh from the
// engine's events, and runs every action. Writes that change images, data or trust go through the plan sheet (plan, the
// person allows, apply with the plan's hash); restart / start / stop and "Back up now" are session-level and run at once.
// Signed commands that change no service (adopt, release, the device set) use the same sheet and end with a notice.
// The "Add server" flow runs here too: connect, confirm the host key, then install the manager or pair with its code.
import { useCallback, useEffect, useMemo, useReducer, useState } from "react";
import { errText, type ServicesApi } from "./api";
import { codeOf, formatPairCode, initial, reduce, refusalText, type AddServer, type MainTab, type Model, type ServerDialog, type ServiceTab } from "./store";
import { isTrustOp, type PlanRequest, type Progress, type ServerAddress } from "./types";

export interface Actions {
  selectTarget(id: string): void;
  reload(): void;
  /** This PC: "Start Docker Desktop" (CM-A7); the page reads again when the OS says it answers. */
  dockerStart(): void;
  tab(t: MainTab): void;
  openService(id: string, tab?: ServiceTab): void;
  serviceTab(t: ServiceTab): void;
  closeService(): void;
  /** Opens the plan sheet for a write. */
  plan(req: PlanRequest): void;
  /** The sheet's Allow. */
  allow(): void;
  /** CM-SEC4 on the sheet: tick or untick "Downgrade" / "Accept key change"; the update is planned again with it. */
  approve(patch: Pick<PlanRequest, "downgrade" | "acceptKeyChange">): void;
  closeSheet(): void;
  restart(id: string): void;
  start(id: string): void;
  stop(id: string): void;
  backupNow(id: string): void;
  /** "Add catalog": the dialog (URL or file, the signer's fingerprint, the trust prompt). */
  addCatalog: {
    open(): void;
    close(): void;
    /** The engine added `source`: say so and read the catalog again. */
    added(source: string): void;
  };
  dismissOutcome(id: string): void;
  dismissNotice(): void;
  /** CM-UI4: the selected server's "Update manager" and "Remove server" dialogs. */
  serverDialog: {
    open(kind: ServerDialog): void;
    close(): void;
    /** The manager update was signed and handed over: say so and read the targets again. */
    managerUpdated(version: string): void;
    /** This PC forgot the server: say so; the targets are read again and another target is selected. */
    serverRemoved(label: string, removedServices: number): void;
  };
  /** "Add server". */
  addServer: {
    open(): void;
    edit(patch: Partial<Pick<AddServer, "name" | "code">> & { address?: Partial<ServerAddress> }): void;
    /** Step 1: connect and fetch the host key. */
    connect(): void;
    /** Step 2: the person compared the fingerprint and trusts it. */
    trust(): void;
    /** Step 3a: install the manager, this device pinned as admin. */
    install(): void;
    /** Step 3b: a manager already runs: pair with its code. */
    pair(): void;
    back(): void;
    close(): void;
    /** Done: close and open the new server. */
    finish(): void;
  };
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
        dispatch({ type: "changed", target: t });
        // CM-A7: a target's reachability changes too (Docker Desktop started or stopped): read the targets again.
        if (!t || t === m.target) {
          void loadTargets();
          void (m.target && loadTarget(m.target));
        }
      }),
    [api, m.target, loadTarget, loadTargets],
  );

  const target = m.target;
  const sheet = m.sheet;
  const wizard = m.addServer;
  const a = useMemo<Actions>(() => {
    const placeholder = (service: string, op: Progress["op"], text: string): Progress => ({ target: target ?? "", service, op, step: "queued", text, percent: null });
    const planSheet = (req: PlanRequest) => {
      dispatch({ type: "sheet-planning", req });
      api.plan(req).then(
        (planned) => dispatch({ type: "sheet-ready", planned }),
        (e) => {
          const text = errText(e);
          dispatch({ type: "sheet-error", error: refusalText(text), code: codeOf(text) ?? undefined });
        },
      );
    };
    const session = (id: string, op: Progress["op"], text: string, run: () => Promise<void>) => {
      dispatch({ type: "started", p: placeholder(id, op, text) });
      run().catch((e) => dispatch({ type: "done", d: { target: target ?? "", service: id, op, ok: false, error: refusalText(errText(e)) } }));
    };
    return {
      selectTarget: (id) => dispatch({ type: "select-target", id }),
      dockerStart: () =>
        void api.dockerStart().then(
          (r) => setNotice(r.running ? "Docker Desktop is running." : "Starting Docker Desktop… This PC appears here once it answers."),
          (e) => setNotice(`Not started: ${refusalText(errText(e))}`),
        ),
      reload: () => {
        void loadTargets();
        if (target) void loadTarget(target);
      },
      tab: (t) => dispatch({ type: "tab", tab: t }),
      openService: (id, tab) => dispatch({ type: "open-service", id, tab }),
      serviceTab: (t) => dispatch({ type: "service-tab", tab: t }),
      closeService: () => dispatch({ type: "close-service" }),
      plan: (req) => planSheet(req),
      approve: (patch) => {
        if (!sheet || sheet.status === "applying" || sheet.req.op !== "update") return;
        const req: PlanRequest = { ...sheet.req, ...patch };
        // An unticked approval is left out of the request, never sent as false.
        if (!req.downgrade) delete req.downgrade;
        if (!req.acceptKeyChange) delete req.acceptKeyChange;
        planSheet(req);
      },
      allow: () => {
        if (sheet?.status !== "ready" || sheet.planned.plan.refused) return;
        const { req, planned } = sheet;
        dispatch({ type: "sheet-applying" });
        api.apply(req, planned.planSha256).then(
          () => {
            if (isTrustOp(req.op)) {
              // Adopt, release and device changes are done when the manager answers: say so, read again.
              setNotice(`Signed and done: ${OP_DONE[req.op]} ${planned.plan.serviceName}.`);
              dispatch({ type: "changed", target: req.target });
              void loadTargets();
            } else dispatch({ type: "started", p: placeholder(req.service, req.op, "Starting…") });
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
      serverDialog: {
        open: (kind) => dispatch({ type: "server-dialog", open: kind }),
        close: () => dispatch({ type: "server-dialog", open: null }),
        managerUpdated: (version) => {
          dispatch({ type: "server-dialog", open: null });
          setNotice(`Manager update to ${version} signed. The manager hands over to the new version; its services keep running.`);
          void loadTargets();
        },
        serverRemoved: (label, removedServices) => {
          dispatch({ type: "server-dialog", open: null });
          setNotice(removedServices > 0 ? `${label} removed, with its ${removedServices} service${removedServices === 1 ? "" : "s"} and their data.` : `${label} removed from this PC. What runs on it keeps running.`);
          void loadTargets();
        },
      },
      addCatalog: {
        open: () => dispatch({ type: "add-catalog", open: true }),
        close: () => dispatch({ type: "add-catalog", open: false }),
        added: (source) => {
          dispatch({ type: "add-catalog", open: false });
          setNotice(`Catalog added: ${source}`);
          if (target) void loadTarget(target);
        },
      },
      dismissOutcome: (id) => dispatch({ type: "dismiss-outcome", id }),
      dismissNotice: () => setNotice(null),
      addServer: {
        open: () => dispatch({ type: "add-server-open" }),
        edit: (patch) => dispatch({ type: "add-server-edit", patch: patch.code != null ? { ...patch, code: formatPairCode(patch.code) } : patch }),
        connect: () => {
          if (!wizard || wizard.busy) return;
          dispatch({ type: "add-server-busy" });
          api.serverProbe({ ...wizard.address, host: wizard.address.host.trim(), user: wizard.address.user.trim() }).then(
            (probe) => dispatch({ type: "add-server-probed", probe }),
            (e) => dispatch({ type: "add-server-error", error: refusalText(errText(e)) }),
          );
        },
        trust: () => {
          if (!wizard?.probe || wizard.busy) return;
          dispatch({ type: "add-server-busy" });
          api.serverTrust(wizard.probe.probeId, wizard.probe.hostKey.fingerprint).then(
            (check) => dispatch({ type: "add-server-checked", check }),
            (e) => dispatch({ type: "add-server-error", error: refusalText(errText(e)) }),
          );
        },
        install: () => {
          if (!wizard?.probe || wizard.busy) return;
          dispatch({ type: "add-server-busy" });
          api.serverInstall(wizard.probe.probeId, wizard.name.trim()).then(
            (added) => (dispatch({ type: "add-server-added", added }), void loadTargets()),
            (e) => dispatch({ type: "add-server-error", error: refusalText(errText(e)) }),
          );
        },
        pair: () => {
          if (!wizard?.probe || wizard.busy) return;
          dispatch({ type: "add-server-busy" });
          api.serverPair(wizard.probe.probeId, wizard.name.trim(), wizard.code).then(
            (added) => (dispatch({ type: "add-server-added", added }), void loadTargets()),
            (e) => dispatch({ type: "add-server-error", error: refusalText(errText(e)) }),
          );
        },
        back: () => dispatch({ type: "add-server-back" }),
        close: () => dispatch({ type: "add-server-close" }),
        finish: () => {
          const id = wizard?.added?.target.id;
          dispatch({ type: "add-server-close" });
          void loadTargets().then(() => id && dispatch({ type: "select-target", id }));
        },
      },
    };
  }, [api, target, sheet, wizard, loadTargets, loadTarget]);

  return { m, a, notice, api };
}

/** The notice after a signed trust command: "Signed and done: <verb> <subject>." */
const OP_DONE: Record<string, string> = {
  adopt: "adopted",
  release: "released",
  "devices.add": "added",
  "devices.remove": "revoked",
  "devices.role": "changed the role of",
};
