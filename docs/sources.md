# Sources: the OS notices where apps come from by itself (SOURCES-LIVE-1)

Where apps come from is one merged view, owned by the OS: the remote catalogs of os.json `armory.sources` (GitHub or any https
host), each paired PC, the local repos (`<home>/local-repos/*`, their linked folders, os.json `armory.localRepos`) and the feed of
each installed app. The OS watches it; no restart, and no app polls on its own.

```text
change                                   noticed by                                   on
os.json edited (sources, localRepos)     file watch on <home> (desktop), rescan timer   check_local
a repo folder / repo.json dropped in     file watch on <home>/local-repos/**            check_local
catalog.json or a feed republished       file watch on each linked folder               check_local
a remote catalog updated                 poll, conditional (ETag / If-Modified-Since)   check_remote
an installed app's feed updated          poll, conditional                              check_remote
```

- **Engine**: `battalion-host` `armory/sources.rs` (`Sources`): a fingerprint per source; `check_local` (no network) and
  `check_remote` (every source through the Armory's catalog read, then the feed of each installed app). On a change it reads the
  installed apps' feeds again, so their "update available" state is current without any page open.
- **Runner**: `battalion-host` `armory/sources_runner.rs`, one runner for the desktop, the phone and `bos-server` (BOS-SRV-SOURCES-1:
  `battalion_server::start_sources`; the desktop's `sources.rs` only tells the webviews and feeds it the Windows network change). A file watch (ReadDirectoryChangesW on Windows, inotify on Linux;
  not on a phone), a rescan timer, a remote poll with jitter, a sooner retry after a failed read (doubling), a read at start,
  after a resume (a late timer tick; the phone coming back to the front) and when the network comes back (Windows).
- **Conditional reads**: every catalog and feed read keeps the server's `ETag` / `Last-Modified` in `<home>/catalog/validators.json`
  and sends them back; a `304` serves the cached copy as current. A broken answer never replaces the cached copy.
- **os.json**: `armory.sources` and `armory.localRepos` follow the file while the OS runs. A file caught half way through a save
  changes nothing; the next read takes it.

## The one event

`os://sources-changed` `{what, sources, updates}` goes to every window. The shell reads its lists again (Browse, the update marks)
and tells every app frame `{bos: 1, event: "os_sources_changed", what, sources, updates}`; every app's process part hears the
`sources` event. `what`: `settings`, `local`, `remote`, `updates`. `sources`: a catalog url, `local:<repo name>`, `os.json`.
`updates`: `[{id, installed, available}]`, the installed apps offered a version they were not offered before. An OS command that
changes a source (a local repo added, linked, renamed or removed) only nudges the runner: there is one path for every change.

## Settings (os.json `armory`)

| Key | Default | What |
|---|---|---|
| `sourcesPollMs` | 1200000 (20 min) | How often the remote catalogs and installed apps' feeds are read |
| `sourcesPollJitterMs` | 120000 | A random part added to each wait (at most a quarter of it) |
| `sourcesRetryMs` | 60000 | After a read that could not reach a source, the next try; doubling up to `sourcesPollMs` |
| `sourcesRescanMs` | 30000 | The local sources are read again with no file event (the phone's only local look) |
| `sourcesDebounceMs` | 400 | File events closer than this are one change |
| `sourcesResumeGapMs` | 120000 | A timer tick this late means the machine slept: the remote sources are read at once |

The intervals are read again when os.json changes. The network settings (`httpTimeoutMs`, `devAllowLoopbackHttp`) still take
effect at the next start.
