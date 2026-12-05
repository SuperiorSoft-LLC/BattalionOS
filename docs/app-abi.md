# App ABI v1

An app is a library, not a program. This page is the whole contract between the OS's worker and the library.
The Rust form is `battalion_app_api::abi` (Apache-2.0); a library in any language that exports these C symbols works.

This `process` part is the OS's one generic sidecar capability (SVC-APP-1). The OS core is abstract and every tool is an
app, so an app that needs native code (an engine, Docker, SSH) ships it here, inside its own signed package. The OS links
none of it. The page reaches its sidecar at the url from `os_app_status`; the OS adds that url to the page's
`connect-src`, and the sidecar lets in only `uiOrigin`. The Services app and its engine (`services_engine.dll`,
[battalionos-services](https://github.com/SuperiorSoft-LLC/battalionos-services)) are the worked example.

```c
uint32_t battalion_abi_version(void);                 /* returns 1 */
int32_t  battalion_app_run(const char *context_json); /* blocks until the app ends; returns a code */
void     battalion_app_stop(void);                    /* asks run to return; called from another thread */
```

- **Package.** `app.json` -> `process.<target>.library` (`windows-x86_64` `.dll`, `macos-aarch64` `.dylib`, `linux-x86_64` `.so`),
  with the same `args`, `env`, `readyTimeoutMs`, `stopTimeoutMs` as before and optional `envScrub` (prefixes of the
  OS's own environment the app must not inherit; `BATTALION_*` is always removed). `exec` is refused with
  "process.<target>.exec is not allowed: an app ships a library ...".
- **Start.** The OS starts its own program as the app's worker (`<os> --bos-app-worker <library>`) as its child, puts it in
  its job, then hands it a handshake and the context on stdin. A worker started by hand has no handshake and refuses to run
  (exit code 2). The worker loads the library, checks `battalion_abi_version`, and calls `battalion_app_run` on a new
  thread (the app's own).
- **Context** (`run`'s argument, one JSON object, valid during the call): `contract`, `abi`, `appId`, `appVersion`,
  `appDir`, `stateDir`, `readyFile`, `tokenFile`, `args`, and `uiOrigin` (only for an app whose manifest has a `ui`: the origin of the app's page, `http://127.0.0.1:<port>`, the same value as `BATTALION_UI_ORIGIN`; the port is kept between runs and the app lets only this origin reach its socket). The contract environment (`BATTALION_*`) is also set in the worker.
- **Ready and health** are as in contract v1: write `readyFile` (loopback `url`), answer `GET health`.
- **Stop.** The OS closes the worker's stdin (also what happens when the OS itself ends). The worker calls
  `battalion_app_stop`; the app makes `run` return; the worker exits with `run`'s code. After `stopTimeoutMs` the OS ends the
  worker's job (the worker and everything the app started).
- **run returns by itself** = the app ended; the existing restart rules apply. A panic must not cross the ABI.
- **OS capabilities** (SVC-APP-2). The OS core is abstract, but it hands every app the same generic tools, each behind a
  manifest permission. A process part reaches them at `osUrl` (context) / `BATTALION_OS_URL` (loopback http):
  - every request carries `X-Battalion-App: <appId>` and `Authorization: Bearer <contents of tokenFile>` (the per-start token,
    from the OS's random source). A request with an `Origin` header or another `Host` is refused: pages use their frame calls.
  - `POST /v1/call` `{cmd, args}` answers `{ok: true, value}` or `{ok: false, code, error}` (codes: `auth`, `permission`,
    `bad-args`, `bad-name`, `unknown`, `locked`, `no-vault`, `not-found`, `wrong-kind`, `too-large`, `host-key-unknown`,
    `host-key-changed`, `auth-rejected`, `timeout`, `failed`).
  - `GET /v1/events?after=<seq>&waitMs=<ms>` long-polls `{seq, events: [{seq, kind, data}]}`: `session` `{locked}` (the OS
    session locked or unlocked), `keystore` `{exists, unlocked}`. `session.state` (no permission) answers `{locked, seq}`.
  - **`keystore.*`** (permission `keystore`): the app's own records in the OS keystore; it never sees the passphrase or a private
    key. `keystore.status`; `keystore.key {name, use: "sign"|"ssh"}` -> `{public}` (made on first use; one use per key);
    `keystore.public {name}`; `keystore.sign {name, data (base64), comment}` -> `{signature}` (minisign, prehashed `ED`);
    `keystore.ssh_sign {name, data}` -> `{signature}` (base64 SSH blob); `keystore.value_put {name, value}` /
    `value_get {name}` / `remove {name}`; `keystore.list`; `keystore.unlock_prompt {reason?}` (the OS shows its own sheet; hear
    the `keystore` event). Names: 1 to 128 of `A-Z a-z 0-9 . _ - /`; the OS scopes them to the app.
  - **`ssh.*`** (permission `ssh`): the OS's SSH transport with the app's own key (kept in the keystore, signing there).
    `ssh.key {key?}` -> `{public}`; `ssh.exec {host, port?, user, command, hostKey?, key?, stdin?, timeoutMs?}` ->
    `{status, stdout, stderr, truncated}` (base64); `ssh.tunnel_open {host, port?, user, hostKey?, key?, remoteHost, remotePort}`
    -> `{id, localPort}`; `ssh.tunnel_close {id}`; `ssh.tunnels`. Without `hostKey`, an unknown host key is refused with
    `host-key-unknown` and its fingerprint (show it, then call again with `hostKey`); the app's `known_hosts` is
    `<root>/ssh/<appId>/known_hosts`.
  - **`optionalPermissions`** in the manifest: permissions the app uses when the OS offers them. An OS grants the ones it knows
    and ignores the rest (an OS from before SVC-APP-2 ignores the field and gives no `osUrl`), so one package installs on both;
    the app checks `osUrl` and falls back to its own way when it is absent.
  Numbers are os.json settings: `caps` (`maxBodyBytes`, `maxWaitMs`, `maxEvents`, `maxInflight`), `keystore`, `ssh`.
- **Ownership.** The worker is the OS's child. On Windows it is in a Job Object with KILL_ON_JOB_CLOSE: if the OS is killed,
  the worker and its grandchildren end with it. Elsewhere its stdin closes and its process group is ended on stop.
