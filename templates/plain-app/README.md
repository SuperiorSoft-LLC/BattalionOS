# Plain App (no Node)

A BattalionOS app with no build step: `app.json`, `index.html`, `app.js`, and `bos-frame.js` (the frame transport of
`@battalionos/app-api` as plain JavaScript, generated from `packages/app-api/src/transport.ts`; do not edit it).

    cargo run -p battalion-host --bin bos-pack -- templates/plain-app --out out/plain-app

Then in BattalionOS: Armory > Installed > Install from folder… > Package file…, pick `out/plain-app/plain-app-0.1.0-windows-x86_64.bosapp`.
The whole walkthrough: [docs/apps/no-node.md](../../docs/apps/no-node.md).
