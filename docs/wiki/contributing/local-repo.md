# The local repo tool

`scripts/local-os-repo.ps1` makes one folder on your machine serve what a GitHub release serves: the OS update feed
(`latest.json` and a signed MSI) and an app catalog (`catalog.json`, feeds, signed `.bosapp` packages). Use it to test an
OS update end to end and to install locally built apps, with no release. Full reference: [docs/local-repo.md](../../local-repo.md).

## Test an OS update (N to N+1)

```
pwsh scripts/local-os-repo.ps1 demo -From 0.90.0 -To 0.90.1 -Ref <branch|commit> -Cleanup
```

It makes a local test key, builds N and N+1 as **test builds**, packs the catalog, starts a loopback server, installs N
into a sandboxed instance, publishes N+1 and checks that the instance updates and relaunches. Each check prints `PASS`
or `FAIL`; the result is `demo-result.json` in the tool's folder.

Single steps: `keys`, `build`, `publish`, `publish-app`, `catalog`, `serve` / `stop`, `install`, `start` / `check` / `update`, `status`,
`clean`.

## Install your apps into your own BattalionOS

```
pwsh scripts/local-os-repo.ps1 catalog -Linkable
```

Then in BattalionOS: Armory > Local repos > type a name > **Add folder…** and pick the tool's folder. That is a linked
local repo: read from disk, no server, no developer setting. Urls are relative to the files they are in. A change you
republish is noticed by the OS by itself.

To publish a new version of one app, use `publish-app`. It changes that app only; every other app stays as it is:

```
pwsh scripts/local-os-repo.ps1 publish-app -App <built app folder>
```

`catalog` packs every app of `apps.json`. It refuses, with nothing written, when a published app would disappear or go to a
lower version, unless you name exactly that app (`-Remove <id>`, `-Downgrade <id>`).

OS updates never come from here: a release build takes them only from its compiled-in feed and key.

## Why it cannot touch your installed BattalionOS

- **Own identity.** Test builds are a separate product (`BattalionOS-LocalTest`) with their own identifier and upgrade
  code.
- **Own data.** The instance runs with its home, profile and app-data folders inside the tool's folder, and every
  `BATTALION_*` variable removed.
- **Loopback only.** The server binds `127.0.0.1` and never serves the key folder.
- **A release never trusts the local key.** Only a build with the cargo feature `test-update` reads a feed or key from
  the environment; guards check the release config pins the real feed and key.
