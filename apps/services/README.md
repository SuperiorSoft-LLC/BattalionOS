# Services (battalionos-services)

The BattalionOS app that installs, updates and runs services (Docker containers): CLOUD-MANAGER.md section 8.1, slices A8
(This PC) and B7 (servers: "Add server", Adopt, Activity, Devices).
A preinstalled privileged app like the Armory (`docs/plans/ARMORY-APP.md`): permission `services.manage`, page-only.

It lives here, in `apps/services/`, until its own repository exists (the design names `battalionos-services`; creating
the GitHub repo is the owner's call). The folder is self-contained (its own `package.json`, vendored kit) so it moves
out as is.

## Run

```
pnpm install
pnpm dev          # http://127.0.0.1:5181 on the mock engine
pnpm test         # store, api naming, mock engine rules
pnpm typecheck
pnpm build        # dist-app/ = app.json + icon.svg + ui/
```

Address options in `pnpm dev`: `?theme=light|dark`, `?platform=phone|desktop`, `?mock=docker-off`, `?mock=empty`,
`?mock=slow`, `?mock=no-servers`, `?mock=server-down` (home-server offline), `?mock=audit-broken` (an edited audit line), `?mock=old-release` (the picked manager release is older: "Update manager" asks for Downgrade)
(combine with commas: `?mock=empty,slow`).

The mock's sample servers: `home-server` (online, this device is admin), `lab-box` (offline, this device is a member).
In "Add server", a host containing `manual` already runs a manager (pair with any well-formed code; one starting `0000`
is refused as wrong), `nodocker` has no Docker, `offline` / `.invalid` does not answer, and user `nobody` is refused.

## The engine seam

Every call is an `os_services_*` frame call (`src/api.ts`, `CMD`), with events `os_services_progress`, `os_services_done`
and `os_services_changed`. Writes go plan -> plan sheet -> apply with the plan's hash (section 3.1). The signed commands
that change no service (`adopt`, `release`, `devices.add`, `devices.remove`, `devices.role`) use the same sheet. "Add
server" is `os_services_server_probe` (host key) -> `_trust` (pin it, check) -> `_install` (manager pinned to this device)
or `_pair` (one-time code). Reads: `os_services_adoptable`, `os_services_audit` (`side`: target or device),
`os_services_devices`, `os_services_devices_known`.

The engine is slice A7 and not merged yet. Until the OS answers `os_services_targets`, the page runs on the mock engine
(`src/mock/engine.ts`): a `Transport` that answers the same calls with the same shapes, from the catalog file
`fixtures/catalog.json`, and shows a "Preview: sample data" line. When A7 lands, `main.tsx` picks the OS transport by
itself; nothing else changes. A7 must keep the command names and shapes in `src/api.ts` / `src/types.ts`, or change both
sides together.

## Layout

- `src/store.ts`: the one model (reducer + selectors). `src/useServices.ts`: the controller (loads, events, actions).
- `src/Shell.tsx` (desktop) and `src/Shell.phone.tsx` (phone): the platform views rule; `src/platform.ts` picks one.
- `src/ui/`: lists, targets, the service page and its panels (Overview, Logs, Updates, Backups, Settings), the plan sheet,
  "Add server" (`AddServer.tsx`), `Adopt.tsx`, `Activity.tsx` / `Activity.phone.tsx`, `Devices.tsx` / `Devices.phone.tsx`.
- `src/theme.ts`: light/dark from the OS `os_theme` event.
- `vendor/kit`: the BattalionOS UI kit subset, copied unchanged (see `vendor/kit/VENDORED.md`).

## Agent actions (A10)

`app.json` `actions` declares the twelve `services_*` tools of CLOUD-MANAGER.md 8.2; `src/actions.ts` holds their handlers, run
by the page through `bos.onAction` (CAL-AGENT-1). The OS asks the person to Allow a `write` action before it hands the call
over; the handler then plans, applies with the plan's hash, and answers the plan and the result. `services_resolve` answers a
url and a target, never a credential. `test/actions.test.ts` runs it against the mock engine, with the Allow modelled.
