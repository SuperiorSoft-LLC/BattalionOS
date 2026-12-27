<!-- SPDX-License-Identifier: MPL-2.0 -->
# Changelog

Version numbers are not committed: the release workflows stamp them at build time
([Releasing](docs/wiki/contributing/releasing.md)). Each section below is the release notes for that release.

## BattalionOS 0.2.22-dev.6 (desktop test build, local)

What is new since 0.2.22-dev.5.

- **The request window can unlock the keystore itself.** When an answer saves a hidden value and the keystore is locked, the
  window now shows a passphrase field with the "stay open" box and an Unlock button, and you answer in place, instead of only
  an error.
- **A hidden value starts at "use once".** Send no longer stays off after you type a hidden value until you also click a keep
  choice; "Save to the keystore" is one click away.

## BattalionOS 0.2.22-dev.5 (desktop test build, local)

What is new since 0.2.22-dev.4.

- **An agent's app request is answered again.** Since the per-person folders, BattalionOS read requests from your own folder
  while an agent's tool left them in the main one, so a request (an app's action, a personal app) never got an answer. A fresh
  request is now picked up within a second or two and its answer is put back where the agent waits. A request older than ten
  minutes is left alone.
- **A stuck request reader says so.** If the part that reads agents' requests hangs or fails, BattalionOS writes the reason to
  its log and shows a notice, and keeps reading the next requests.

## BattalionOS 0.2.22-dev.4 (desktop test build, local)

What is new since 0.2.22-dev.3.

- **Apps work on a paired computer as they do at home.** An app you open on a paired computer, Infantry AI for example, has an
  address of its own there, so it loads, signs in and keeps its data as usual. Both computers need this version.
- **Folders apps can't see.** In Settings > Folders apps can't see, an admin picks folders that no app and no paired computer
  may open or list. Files says how many folders are hidden and where to change it.
- **Signing keys.** Settings > Signing keys makes and keeps the keys you sign your own apps with, each with its own password.
- **Add a server.** Settings > Paired computers > Add a server sets up an empty Linux server over SSH and pairs with it.
  This needs a server kit next to your updates; without one the page says so. If "Set up for sites" was broken off, the
  server's row says it is unfinished, and Finish setup goes on from where it stopped.
- **A click in the taskbar keeps your work.** A window that comes to the front no longer loads its page again, so a
  half-filled form stays as it was.
- **Two people on one PC.** When someone else signs in, they never see or reach what the person before left open. Requests
  that came in while the PC was locked are shown after sign-in, only to the person they are for.
- **An old computer says so.** Opening this PC from a computer whose BattalionOS is too old shows "update it first" and a
  Back button, not an empty screen.
- **Files 0.2.5 and Armory 1.4.0-dev.3.** A name that can't be used says what is wrong with it. An app you installed from a
  file can be updated.
- **Small repairs.** No red "session is locked" bar after a locked start: the app you asked for opens once you sign in. Files shows pictures, the Start menu scrolls on a small screen, the snap preview is where the window
  lands, a mistyped pairing code offers a new one, and messages are in plain words.

## BattalionOS 0.2.22-dev.3 (desktop test build, local)

What is new since 0.2.22-dev.1.

- **Paired computers open again.** A paired computer's desktop opens from Start > Computers, or says in plain words why it
  does not. Its apps open in it too, also those with an engine of their own (Services, for example). Both computers need this
  version for that.
- **Update this PC first, then your servers.** A desktop on an older version cannot show the desktop of a server that already
  has this one.
- **Open your paired desktops once more.** A desktop you opened on a paired computer before that computer was updated is
  signed out there, once. It says so: go back and open it again.
- **Signing out reaches paired computers.** When you sign out, the desktops you opened on other computers are signed out too;
  one that is off is told when it is back.
- **Locking hides every BattalionOS window,** on every screen, until you unlock; then they are back as they were. A paired
  desktop you opened in a normal browser is not hidden: sign out there, or lock Windows.
- **Links to paired computers no longer drop** when the PC is busy.
- **A desktop opened from a paired computer asks to be opened again** if that computer was not heard from for an hour, for example
  because it was off or asleep. Unpairing signs such a desktop out, also when the other computer could not be told.
- **Clear answers when there is too much at once.** One person can have 8 downloads, uploads and calls under way on a server; one
  more is told that it is busy and to try again.
- **You decide what a paired computer may do here.** Opening this desktop, setting it up and updating it are off until you turn
  them on in Settings > Paired computers. Unpairing a computer, or turning its switch off, signs it out here.
- **Update a paired computer from here:** BattalionOS itself and its apps.
- **Apps come back by themselves** after an update, a crash or a Windows restart. An app you closed stays closed.
- **Windows keep their size.** A window larger than the desktop opens whole inside it, and a popped-out window no longer grows
  each time.
- **Sign-in is a normal window,** no longer a cover over the whole screen. If it ever goes away, it comes back by itself; the tray
  icon and starting BattalionOS again bring it too. An update after which nobody could sign in goes back to the version before.
- **Servers that host sites.** A server whose keystore is locked takes no backups; that is now said on its row, as a notice, and
  on its own desktop. "Set up for sites" shows the server's public address.

## BattalionOS 0.2.19 (desktop, not released yet)

- **BattalionOS terminal.** Command-line tools open in a BattalionOS window of their own, never an outside console
  window. Services "Open in Starbase CLI" uses it.
- **Settings > Path: Open in a terminal.** Runs the tool from your command shell, which stays open after the tool exits.
- **Tool-only apps update.** An app with only command-line tools now updates from the Armory or a folder: the new
  version takes over and its tools follow on the Path. Apps with a process part still roll back if the new version does
  not start.
- **Apps' tools get a writable folder and find each other.** Every program BattalionOS starts, including a tool opened from
  Settings > Path, gets `BOS_APP_DATA` (its app's own data folder, with `XDG_CONFIG_HOME` and `XDG_DATA_HOME` under it), so a
  command-line tool can save its drafts and settings. An app may export variables to every terminal and program
  (`exports.env` in app.json, named after the app); Services uses it so the Starbase CLI from Settings > Path finds Services.
- **Services to Starbase CLI contract.** Services opens an instance with `starbase tui --target services:<target>/<service>`;
  `BOS_SERVICES_TARGET` is the fallback when no `--target` is given, and `BOS_SERVICES_HOME` stays.
- The built-in Armory is 1.3.5: catalog cards line up and strips no longer clip their first card, the update list
  shows a new version without a reload, and a raised Armory window reads the update list again.
- **Notifications inside BattalionOS.** An app's notification shows as a card at the bottom right of the BattalionOS
  desktop and in a new bell list in the taskbar tray, never as a Windows toast. Clicking one opens the app, as before.
  The "BattalionOS recovered" notice shows there too.
- **App rollback.** An app update that rolls back now waits for the new version's process to finish exiting before its
  files are removed.

## BattalionOS for Android 0.1.23 (versionCode 123, not released yet)

- The built-in Armory is 1.3.5: catalog cards line up, the update list shows a new version without a reload, and a
  raised Armory window reads the update list again.

## BattalionOS 0.2.18 (desktop, not released yet)

- **BattalionOS Path.** The OS has its own search path for command-line tools. Apps can ship CLI tools and MCP (stdio)
  servers, which every process the OS starts can find by name. Settings > Path adds folders and can make the tools
  available in outside terminals. Works on Linux and Windows.
- **Tool-only packages.** A package with only command-line entries is valid: it appears in the Armory and Settings >
  Path, with no desktop icon. Catalog entries show this before you install, and developer mode accepts a tool-only folder
  and links its tools.
- **Phone to PC over Tailscale** or any private overlay network: the phone learns the PC's current addresses.
- **Linux.** Programs keep their execute permission through packaging and install, page apps pack for Linux by default,
  app child processes end with the OS, and the workspace compiles and passes its tests.
- **App manifests.** The schema requires `library` for a process part (`exec` is refused); `bos-pack` says which
  `--platforms` to pass.
- **Security.** Hybrid post-quantum TLS, dual-signature (Ed25519 + ML-DSA-65) verification for app packages and OS
  updates, signing-key rotation records, algorithm tags with SHA-384 pins, and a per-start token that fails closed.
- **SSH.** One-time password login.
- **Licensing.** App templates are Apache-2.0; the OS stays MPL-2.0.

## BattalionOS for Android 0.1.22 (versionCode 122, not released yet)

- Reaches your PC over Tailscale or any private overlay network.
- The security changes listed for 0.2.18 (post-quantum TLS, dual signatures, key rotation, algorithm tags).
- Tool-only packages are accepted and listed.
- The built-in Armory is 1.3.2: catalog entries show a Tool badge and the tool list before you install, and tool-only
  apps get no Open button.
