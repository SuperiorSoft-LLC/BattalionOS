// SPDX-License-Identifier: MPL-2.0
// The one place in the shell that names what a server for sites needs (docs/pairing.md section 13). On its own, so the files that use it
// (sitesSetup.ts, peerUpdates.ts, serverKeystore.ts) do not have to import each other.
/** What a site needs on the server (the only Services-specific values in the shell). */
export const SITES = {
  app: "services",
  appName: "Services",
  capability: "services",
  ports: [80, 443],
  /** One call to the server's Services that needs Docker to answer (its own services on that computer). */
  probe: { cmd: "os_services_list", args: { target: "this-pc" } },
  /** What the steps below set there (`{servesPublic, publicAddresses}`); Services before 0.5.4 does not know the call. */
  state: { cmd: "os_services_sites_setup", args: { target: "this-pc" } },
  /** Services there serves the public, as a server does: automatic HTTPS (from its ACME directory, Let's Encrypt unless set) and
   *  its edge open on 80/443. Services' own default on a BattalionOS computer is loopback and plain http. */
  publicEdge: [
    { cmd: "os_services_settings_set", args: { target: "this-pc", key: "edgeTls", value: "auto" } },
    { cmd: "os_services_settings_set", args: { target: "this-pc", key: "edgeExposure", value: "lan" } },
  ],
} as const;
