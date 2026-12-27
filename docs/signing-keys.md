# Signing keys (KEYS-UI-1)

A signing key proves that an update really comes from you. Settings > **Signing keys** shows the keys you have, keeps them and
their passwords in the BattalionOS keystore, and lets a release job ask for a signature without ever getting the key.

## What the person sees

| Thing | Words on the page |
|---|---|
| Kinds | BattalionOS updates, Apps, Android, Another program (you type its name; the OS names no product itself) |
| Each key | what it is for, where it is kept, when it was made ("not known" for a key added from a file), last used, its backup |
| Make / add | "Make a new key" or "Add a key from a file" (key file and its password, or a backup file and its passphrase) |
| Backup | one `.boskey` file in a folder you choose, sealed with a passphrase you choose, opened again and compared before the page says it exists |
| Remove | a warning ("Without this key no update can ever be signed again"), then the keystore passphrase |
| Allow signing | name, version, file, size, checksum and who asks; Allow needs the keystore passphrase, Don't allow does not |

## What is reused, and the little that is new

- **Keystore** (`battalion-keystore`, `keyvault.rs`): one sealed record per key under the OS's own scope `os/signing/<id>`
  (`KeyVault::os_scope`), which no app can name. The existing create / unlock sheet and idle lock apply.
- **Backup**: a second, small `battalion-keystore` vault with the chosen passphrase, put in one file. No new cryptography.
- **Key files and signatures**: the `minisign` crate (the library the Tauri signer uses) reads `minisign`, `bos-pack --new-key`
  and Tauri key files, with or without a password, and signs. The result verifies with the checks the OS already makes.
- **Asking**: the request inbox of `bos-app` (`bos-app sign <file> --name .. --version .. --agent ..`); answers are audited by the
  one approval service.
- **Right** `os.keys.manage` (owner and admin). A `roles.json` from before this right gives it to an admin who holds everything else an admin is given; one the owner cut down stays as it is. A request is told only to who holds it. Each person's keys are in their own keystore.

## Rules, each with a test

1. No command, event, log line or file outside the keystore carries a key or a password. Commands answer facts only.
2. Only the OS's own window on this computer may call `os_signing_*`: an app, a browser, a paired computer and a phone are refused
   by the host, not just hidden by the page.
3. Backup, remove and Allow check the keystore passphrase in the host each time, also while the keystore is unlocked. An agent that
   can click or call the window still cannot approve. A paired phone is never offered the request (it cannot carry the passphrase).
4. What is signed is what was shown: the page sends back the checksum it showed, and the file is hashed again while it is signed. If
   it changed, there is no signature.

## Not in this version

- An Android key can be added, backed up and removed. Its password cannot be checked here (the page says so) and it cannot sign here.
- `release-os.ps1` and the GitHub release still read their key from a file or a CI secret; moving them to `bos-app sign` is next.
- The name and version in a request are what the job says; the checksum is what the OS measured. The page words them that way.
- A program running as you while the keystore is unlocked, or one that records your typing, is outside what this can stop.

## Things to try

Use a practice key first, not a real one. You need a BattalionOS build that has this page.

1. Open Settings and find **Signing keys**. If it says your keys are locked away, press Unlock and type your keystore passphrase.
2. Press **Make a new key**, choose "Another program", call it "Practice" and make it. It shows up with "No backup".
3. Press **Make a backup** on it. Choose a passphrase for the backup, then a folder. It should now say "Backed up" and where the file is.
4. Press **Remove...** on it, read the warning, type your keystore passphrase and remove it.
5. Press **Add a key from a file**, type the backup's passphrase and choose the `.boskey` file. "Practice" is back.
6. Try a wrong passphrase anywhere. It should say so in plain words, and nothing should change.
7. Open BattalionOS in a browser or on your phone. Signing keys should not be there.
