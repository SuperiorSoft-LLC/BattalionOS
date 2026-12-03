# CM-B6: the Caddy edge and the cosign verifier

Slice B6 of [CLOUD-MANAGER.md](CLOUD-MANAGER.md) (sections 2.3, 7.1, 7.2). Code: `crates/battalion-services/src/caddy.rs`,
`crates/battalion-services/src/cosign.rs`, `apply_routes` in `crates/battalion-services/src/executor.rs`.

## How the engine drives the edge

The edge is the installed service with `"role": "edge"` (the `caddy` manifest of section 2.3). Whenever the routes change
(a service with `web` is installed or removed, or the edge itself is installed), the engine:

1. regenerates the whole Caddyfile from the `web` blocks of the installed services and keeps it at
   `<state>/edge/Caddyfile`;
2. puts it into the edge container as `/etc/caddy/Caddyfile.next` and runs `caddy validate` on it. A file that does not
   validate stops here: the live file and the running config are untouched;
3. puts it as `/etc/caddy/Caddyfile` and runs `caddy reload`;
4. reads the loaded config back from Caddy's admin endpoint (`127.0.0.1:2019`, the edge container's own loopback) and
   checks that its host matchers are exactly the installed routes.

Every step is an `exec` (argv, never a shell). A failure in 2 to 4 is the refusal `edge-reload`, and the install is
undone. If the edge also refuses the undo's route regeneration, the undo still removes the containers and audits
`undo-incomplete: route`.

## Settings

| Where | Key | Values |
|---|---|---|
| `manager.json` `settings` | `edgeTls` | `auto` (default): Caddy's automatic HTTPS, a public certificate per domain. `internal`: Caddy's local CA (`tls internal` on every site), for a PC or a test hostname with no public DNS. |
| `Target` (host) | `edge_network` | The network the edge and its upstreams share. Default `bos-edge`. |

## Signature verifier

`CosignVerifier` implements the executor's `SignatureVerifier` with `battalion-cosign` (slice C2). A manifest with a
`signature.cosign.key` is verified instead of refused: the `sha256-<hex>.sig` tag of the image's own repository is read
over the registry v2 API and checked against the key. A loopback registry is read over HTTP, every other one over HTTPS
with an anonymous pull token when the registry asks for one. Any failure (unsigned, wrong key, a signature of another
image, a forged payload, a registry that cannot be read) is `image-signature`, before anything is made.

## Manual step on an existing server: the DNS A record

The engine never touches DNS. Before a service with a public `web.domain` (or `domain: "auto"` under the target's
domain) can get a certificate with `edgeTls: auto`:

1. In your DNS provider, add an **A record** for each hostname (or one wildcard `*.<target domain>`) pointing at the
   server's public IPv4 address. Add an AAAA record too if the server has IPv6.
2. Make sure ports **80 and 443** reach the server (cloud firewall and host firewall). Caddy needs one of them for the
   HTTP-01 or TLS-ALPN-01 challenge.
3. Wait until `nslookup <hostname>` answers the server's address, then install the service. The first request may take
   a few seconds while Caddy gets the certificate.

## Test

```text
cargo test -j 1 -p battalion-services --test edge                                   # fake runtime
BOS_DOCKER_IT=1 cargo test -j 1 -p battalion-services --test docker_b6 -- --ignored --nocapture
```

The Docker e2e uses a local `registry:2`, real `cosign sign --key` (the `gcr.io/projectsigstore/cosign` image) with a
throwaway key, `edgeTls: internal` and a random loopback port for 443. It reaches the web service over HTTPS through
Caddy with the certificate checked against Caddy's root, removes it and checks that the route is gone, and checks that
an unsigned image, a replayed signature, a forged payload and the wrong key are each refused. Every Docker object it
makes is named `bos-test-b6-*`.
