# Example: the Services app

**Services** installs, updates and runs services (Docker containers) on This PC and on your servers. It is the worked
example of the core rule: a large, native, server-facing feature that lives entirely in an app, in its own repository.
BattalionOS carries none of it and does not know about it.

Repository: [SuperiorSoft-LLC/battalionos-services](https://github.com/SuperiorSoft-LLC/battalionos-services).

## How it is built

| Part | Where (in its repo) | What |
|---|---|---|
| The page | `apps/services/` | React UI, its `app.json`, a mock engine for page tests |
| The engine | `crates/services-engine/` | `services_engine.dll`, the app's **process part** |
| Its own libraries | `crates/` | Docker, SSH, image signatures, backups, the server-side manager |

Its manifest declares a page and a Windows sidecar:

```json
"process": {
  "windows-x86_64": { "library": "lib/services_engine.dll", "readyTimeoutMs": 30000, "stopTimeoutMs": 10000 }
},
"ui": { "entry": "ui/index.html", "window": { "mode": "windowed", "width": 1040, "height": 700 } },
"permissions": ["files.user"]
```

## How the parts talk

1. The OS starts its own worker for the app and loads `services_engine.dll` on the app's own thread (ABI v1).
2. The engine listens on `127.0.0.1:<free port>` and writes that url in its ready file.
3. The page reads the url from its own app status (`os_app_status`); the OS adds exactly that url to the page's
   Content-Security-Policy.
4. The engine answers only requests whose `Origin` is the page's origin (`uiOrigin`). Anything else gets 403.

The OS serves no Services call. The engine's API is in that repository's `docs/engine-api.md`.

## Agent actions

The manifest's `actions` let an agent list targets, read logs or plan a change; each `write` action (install, update,
roll back, remove, restart) runs only after the person approves it, and its approval prompt shows the plan first
(`"preview": "services_plan_preview"`).

## Build and release

The app's crates build against the public BattalionOS repository at one pinned commit, using only generic OS parts
(`battalion-app-api`, `battalion-host`).

```
cargo test --workspace
pnpm --dir apps/services install
pnpm --dir apps/services test
pwsh scripts/build-app.ps1
node scripts/package.mjs --app apps/services/dist-app --out out --platforms windows-x86_64
```

A release is the repository's own workflow (tag `v<version>`). Its data lives in the app's state folder
(`<os home>/data/services/`); removing the app keeps it.

## What it shows

- A feature with a server engine does not need the OS to change.
- The engine is sandboxed by the OS (its own worker, Job Object, state folder, no OS secrets).
- The app updates through the Armory on its own schedule, with no OS release.
