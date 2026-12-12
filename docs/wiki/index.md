# BattalionOS

**A light, abstract OS core that gives apps their tools, and contains none of the apps themselves.**

BattalionOS installs, runs, updates and removes **apps**, on a Windows desktop and as an Android app. Everything you
use in it, from the app manager to a file browser to a server dashboard, is an app. BattalionOS supplies only the
generic tools those apps need: a window to show in, a sandboxed process for native code, a keystore, an SSH
transport, file access, notifications, an updater. You install only the apps you need.

> BattalionOS is in **alpha**. Expect breaking changes and missing features. Please report issues on
> [GitHub](https://github.com/SuperiorSoft-LLC/BattalionOS/issues).

## The one rule: the core is abstract

- **The core names no app.** Its code carries no app's engine, screens or protocol. In its code and docs an app is
  only "an app".
- **Every tool is an app.** Apps are the OS's plugins: installed, updated and removed through the Armory without
  restarting the OS.
- **The OS changes only to close a generic gap.** When an app needs something the OS cannot give (a key, a socket, a
  window kind), the OS gains one generic tool behind a permission, usable by every app. It never gains the app's feature.
- **Users install only what they need.** A fresh BattalionOS carries the Armory (the app manager) and Files; the rest
  comes from catalogs.

The same rule holds on the desktop, on the phone and for apps that manage servers: the server-side work lives in the
app's own package (see [Services](services.md), an app in its own repository).

## What is in it

| Part | What it does |
|---|---|
| **The shell** | The BattalionOS window: a desktop, a taskbar, app windows that can be popped out. |
| **The app host** | Starts each app on its own worker process, watches its health, restarts it, stops it cleanly. |
| **The Armory engine** | Reads catalogs, checks signed packages, installs, updates with rollback, removes. |
| **OS capabilities** | Generic tools for apps (keystore, SSH, files, notifications, windows), each behind a manifest permission. |
| **The self-updater** | Updates BattalionOS itself from its own signed feed. |

## Start here

1. [Install BattalionOS](install.md) on Windows or Android.
2. Read [Concepts](concepts.md): the core and apps, permissions, sidecars, the keystore, live sources.
3. Use [the Armory](armory.md) to add apps from catalogs or from your own folders.
4. [Build an app](building-apps.md) of your own.

## All pages

- [Install](install.md)
- [Concepts](concepts.md)
- [The Armory](armory.md)
- [Building apps](building-apps.md)
- [Example: the Services app](services.md)
- [BattalionOS on a phone](phone.md)
- Contributing: [build and test](contributing/build-and-test.md), [the local repo](contributing/local-repo.md),
  [releasing](contributing/releasing.md)
- Reference: [commands and events](reference/commands.md), [permissions and capabilities](reference/capabilities.md),
  [os.json settings](reference/settings.md)
- [Licensing](licensing.md)
- [FAQ](faq.md)

## Who makes it

BattalionOS is made by SuperiorSoft LLC. Infantry AI, a command post for coding agents, is one app that runs on it.
