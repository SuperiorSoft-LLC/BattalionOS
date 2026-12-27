# os.json settings

BattalionOS reads its settings from `os.json` in the OS home (`%LOCALAPPDATA%\SuperiorSoft\BattalionOS\os.json` by
default; `BATTALION_HOME` changes the home). Each section is optional, a missing key takes its default, and unknown
keys are ignored. Every section is read with `battalion_app_api::settings::section`.

```json
{
  "armory": { "sources": ["https://raw.githubusercontent.com/SuperiorSoft-LLC/battalionOS-apps/main/catalog.json"] },
  "keystore": { "lockAfterMs": 900000 },
  "fs": { "root": "D:\\Data" }
}
```

## armory

`crates/battalion-host/src/armory/mod.rs` (`Settings`).

| Key | Default | Meaning |
|---|---|---|
| `sources` | `[]` | Remote catalog urls (`https:` or `file:`); first wins on a duplicate id |
| `localRepos` | `[]` | Extra local repos kept elsewhere: `[{"name","path"}]` |
| `maxCatalogBytes` | 4 MiB | Largest catalog read |
| `maxFeedBytes` | 256 KiB | Largest feed read |
| `maxPackageBytes` | 2 GiB | Largest package |
| `maxUnpackedBytes` | 8 GiB | Total bytes after unzipping |
| `maxFileBytes` | 4 GiB | Largest single file in a package |
| `maxEntries` | 100000 | Most entries in a package |
| `keepVersions` | 2 | Versions kept on disk per app |
| `initTimeoutMs` | 120000 | How long an app's `init` may run |
| `checkBusy` | `true` | Ask a running app to get ready before an update |
| `prepareWaitMs` | 180000 | How long an update waits for the app before offering Update now / Later |
| `preparePollMs` | 1000 | How often the app is asked again |
| `pendingCheckMs` | 60000 | How often an app whose update was put off is checked for idle |
| `httpTimeoutMs` | 30000 | Network timeout |
| `pagesOnly` | `true` on Android, else `false` | Refuse `init` and native content |
| `devAllowLoopbackHttp` | `false` | Developer setting: allow `http:` loopback catalogs and feeds |
| `inboxPollMs` | 1000 | How often the agent inbox is read |
| `maxRequestBytes` | 64 KiB | Largest agent request file |
| `sourcesPollMs` | 1200000 (20 min) | Remote catalogs and installed apps' feeds are read this often |
| `sourcesPollJitterMs` | 120000 | Random part added to each wait |
| `sourcesRetryMs` | 60000 | Retry after a failed read, doubling up to `sourcesPollMs` |
| `sourcesRescanMs` | 30000 | Local sources are read again with no file event |
| `sourcesDebounceMs` | 400 | File events closer than this are one change |
| `sourcesResumeGapMs` | 120000 | A timer tick this late means the machine slept: read remote sources now |

## keystore

`crates/battalion-host/src/keyvault.rs` (`VaultSettings`).

| Key | Default | Meaning |
|---|---|---|
| `lockAfterMs` | 1800000 (30 min) | Lock after this long with no use (Settings allows 1 minute to 1 day) |
| `lockOnOsLock` | `true` | Lock when the OS session locks |
| `minPassphraseChars` | 8 | Shortest new passphrase |
| `kdfMemoryKib` | 262144 (256 MiB) | Argon2id memory for a new vault or passphrase |
| `kdfIterations` | 3 | Argon2id passes |
| `kdfParallelism` | 1 | Argon2id lanes |
| `kdfMaxMemoryKib` | 1048576 | Most memory an existing vault may ask for |
| `maxValueBytes` | 64 KiB | Largest value one app keeps under one name |
| `maxRecords` | 4096 | Most records in the vault, all apps together |

## ssh

`crates/battalion-desktop/src/ssh_caps.rs` (`SshCapSettings`).

| Key | Default | Meaning |
|---|---|---|
| `connectTimeoutMs` | 15000 | Connect, key exchange, host-key check and login |
| `execTimeoutMs` | 120000 | One `ssh.exec` with no `timeoutMs` |
| `maxExecTimeoutMs` | 600000 | Most `timeoutMs` an app may ask for |
| `maxOutputBytes` | 1 MiB | Bytes kept of stdout and of stderr each |
| `maxStdinBytes` | 512 KiB | Most stdin one `ssh.exec` takes |
| `maxTunnelsPerApp` | 16 | Open tunnels per app |

## caps

The capability server, `crates/battalion-host/src/caps.rs` (`CapsSettings`).

| Key | Default | Meaning |
|---|---|---|
| `maxBodyBytes` | 1 MiB | Largest request body |
| `maxWaitMs` | 25000 | Longest an events request waits |
| `maxEvents` | 256 | Recent events kept for a late reader |
| `maxInflight` | 64 | Requests served at once |

## supervisor

`crates/battalion-host/src/supervisor.rs` (`Settings`).

| Key | Default | Meaning |
|---|---|---|
| `readyPollMs` | 50 | How often the ready file is checked while an app starts |
| `healthIntervalMs` | 2000 | Health probe interval |
| `healthTimeoutMs` | 2000 | A slower probe counts as failed |
| `healthFailLimit` | 3 | Failed probes in a row before a silent app is restarted |
| `backoffInitialMs` / `backoffMaxMs` | 1000 / 60000 | Restart backoff |
| `backoffResetAfterMs` | 60000 | Healthy this long resets the backoff |
| `maxRestarts` | 5 | Automatic restarts in a row before the app is left failed |
| `killWaitMs` | 5000 | Wait after ending an app's process tree |
| `autoRestart` | `true` | Restart a dead or hung app by itself |

## fs

`crates/battalion-fs/src/lib.rs` (`Settings`).

| Key | Default | Meaning |
|---|---|---|
| `root` | the OS's default folder (`BattalionOS Files`) | The one root folder for apps' file calls |
| `readMaxBytes` | 4 MiB | Most bytes one read answers |
| `listMax` | 1000 | Most entries one list answers |
| `watchMax` | 32 | Watches per app |
| `watchPollMs` | 1000 | How often watched paths are checked |
| `maxPathChars` | 1024 | Longest relative path |
| `writeMaxBytes` | 16 MiB | Most bytes one write takes |
| `copyMaxEntries` | 10000 | Most entries one folder copy copies |
| `private` | `["Dev/work", "Dev/local-repo/keys", "Dev/local-repo/test-keys"]` | Folders under the root that apps, paired computers and browsers do not reach (Settings > Folders apps can't see). Read from `os.json` only, never from a person's settings |

## store

The app's own key/value store, `crates/battalion-host/src/appstore.rs`.

| Key | Default | Meaning |
|---|---|---|
| `maxBytes` | 1 MiB | Largest store file per app |
| `maxKeyChars` | 256 | Longest key |
| `listMax` | 10000 | Most keys one list answers |

## sync

Collection sync between paired devices, `crates/battalion-host/src/collsync/` (COLL-SYNC-3; design:
[docs/collection-sync/DESIGN.md](../../collection-sync/DESIGN.md) section 3.5).

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Off switch: `false` and no sync round runs; on the PC (COLL-SYNC-4) also no collection is served (`404`) |
| `maxRecordBytes` | 256 KiB | Largest record a replica keeps or takes |
| `maxRecordsPerCollection` | 20000 | Most records in one collection; a new record past it is refused |
| `pageSize` | 200 | Changes asked for per page, items per push batch |
| `journalKeep` | 10000 | Journal lines kept (PC); an older cursor answers `reset` |
| `scanDebounceMs` | 2000 | Debounce of the folder watch that runs a scan; on the phone (COLL-SYNC-5) also how long after the last local change a round runs |
| `maxRevisions` | 20 | Versions kept per record, head included; 0 = keep all. A head, an open conflict side and the last version before a delete are never trimmed |
| `retryBaseMs` | 30000 | Phone (COLL-SYNC-5): after a round that could not reach the PC (or the PC failed), the next automatic round waits this long, doubling per failure; "Sync now" does not wait |
| `retryMaxMs` | 900000 (15 min) | Phone (COLL-SYNC-5): the longest wait between automatic rounds after failures |

## Other sections

| Section | What | Source |
|---|---|---|
| `logs` | `maxBytes` (10 MiB; 0 = off) and `files` (5): app and OS log rotation | `crates/battalion-host/src/applog.rs` |
| `launch` | Start hand-off, safe mode and update health timings (`safeModeAfter` 2, `updateHealthMs` 120000, ...) | `crates/battalion-host/src/boot.rs` |
| `pcRepo` | Sharing My apps with paired phones: port (18994), limits, allowed peer ranges, approval window; COLL-SYNC-4: `maxBodyBytes` (4 MiB, the largest `/v1/collections` request body) and `collectionScanMs` (60000, how often granted collections are scanned for a `pc.collection` notice) | `crates/battalion-host/src/armory/pcrepo/mod.rs` |
| `taskbar` | `groupWindows` (default `true`): group an app's windows under its button | [docs/commands.md](../../commands.md) |

Most sections are read at start. The `armory` source intervals and `sources` / `localRepos` follow the file while the
OS runs.
