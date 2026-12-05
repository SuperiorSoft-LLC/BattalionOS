# FAQ

### Is BattalionOS an operating system that replaces Windows?

No. It runs on Windows (and as an Android app) and works like an OS for its apps: it installs, runs, sandboxes, updates
and removes them, and gives them generic tools. Windows never starts a BattalionOS app directly.

### Why is the core "abstract"?

So that the OS stays small and stable and you install only what you need. The core contains no app's code. A feature
lives in an app; the OS grows only when an app needs a **generic** tool that every app can use, behind a permission.

### Is the Armory part of the OS?

The engine is (catalogs, signature checks, install, update, rollback). The screen is an app, bundled with every OS and
signed with the OS publisher key, so it can hold the privileged `armory.manage` permission. If it breaks, Start >
Repair Armory reinstalls the bundled copy.

### Can an app run native code?

On the desktop, yes: as its **process part**, a library in its own signed package that the OS loads in its own worker
process, sandboxed in a Job Object with its own state folder and no OS secrets. On a phone, no: phone apps are
page-only. See [Concepts](concepts.md#sidecars-the-one-generic-process-capability).

### What stops a catalog from swapping an app for someone else's?

The author's key is pinned at the first install. Every update must verify against that pinned key, never a newer key
in the catalog.

### Can I install an app that is not in any catalog?

Yes. Armory > Installed > Install from folder… takes a folder or a `.bosapp`. An app signed with a key the OS does not
already trust asks first, and is marked **Local**. Or add a folder of your own as a local repo.

### Why can't I pick a channel for an app from my local repo?

Channels (stable, prerelease, nightly) are offered for apps listed by remote catalogs only. A local repo serves what
you publish into it.

### Where are my apps' keys and passwords?

In the OS keystore, `<home>/vault/`, sealed by your passphrase. Apps never see the passphrase or key bytes; they ask the
OS to sign. Nothing is stored in Windows Credential Manager or `~/.ssh`.

### Does removing an app delete its data?

No. Remove deletes the app's versions; its data folder stays, so a later install finds its state again.

### Does closing the window stop my apps?

No. Closing the OS window hides it; apps keep running. Exit (from the shell) stops every app cleanly, then the OS.

### What happens if an update breaks the OS?

A new version that does not start healthy is rolled back. After repeated failed starts, the next start is **safe
mode**: no app is started, updated or installed by itself, and the app changed last is held.

### Is there a macOS or Linux build?

The manifest and package formats name `macos-aarch64` and `linux-x86_64` platforms, but releases today are Windows
(MSI) and Android (APK).

### What is the relationship to Infantry AI?

Infantry AI is an app that runs on BattalionOS. You can install it from the Armory, or pick the installer suite that
adds it at first start.
