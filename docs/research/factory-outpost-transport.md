# Factory to Outpost transport: iroh + irpc vs Tailscale

Researched 2026-11-21 from primary sources only (vendor docs, source code, READMEs, release notes). Every claim carries a URL. Anything I could not confirm in a primary source is marked "unverified" and listed at the end. Inferences (my reasoning on top of a cited fact) are marked "inference".

Scope set by the requester after the first draft: the WebSocket-over-HTTPS baseline is excluded because the Factory runs in a Docker container with no public endpoint for Outposts. The deciding goal is minimal blast radius. Managers use the UI API with OIDC and are out of scope.

## 1. Summary and recommendation

**Recommendation: iroh with irpc, using a self-hosted `iroh-relay` and an application-level allowlist of Outpost endpoint ids.** An Outpost compromise then yields one authenticated application connection to one protocol on the Factory, not a network position. The Factory container needs no inbound port, no capability and no TUN device (it can run relay-only), and the relay carries ciphertext only.

Why it wins on blast radius, in order of weight:

1. **Reach is application-level.** An iroh connection is a QUIC connection to one endpoint id on one ALPN ([iroh endpoints](https://docs.iroh.computer/concepts/endpoints.md), [iroh README](https://github.com/n0-computer/iroh/blob/main/README.md)). A Tailscale node is a network member whose reach is whatever the policy file allows, and a new tailnet starts as allow-all ([Tailscale ACLs](https://tailscale.com/docs/features/access-control/acls.md)). Tailscale can be narrowed to the same shape (tag ACL to one host and port) but the safe state has to be built and kept; with iroh it is the default shape.
2. **No privileges in the Factory container.** iroh can be configured with no UDP and no port mapping at all ([iroh enterprise-network doc](https://docs.iroh.computer/configuring-networks.md)). Tailscale defaults to userspace networking in Docker, which also avoids `NET_ADMIN` and `/dev/net/tun` ([Docker parameters](https://tailscale.com/docs/features/containers/docker/docker-params)), but inbound delivery to the Factory process then needs Tailscale Serve config or an embedded node, and the Rust embedded node is a preview (section 5.2).
3. **No third-party authority over membership.** The iroh relay forwards ciphertext and decides nothing about who is a peer; the Factory does ([iroh security](https://docs.iroh.computer/concepts/security-privacy.md)). Tailscale's control plane (SaaS or Headscale) decides who is in the network, which makes it the highest-value target in that design ([Tailnet Lock](https://tailscale.com/docs/features/tailnet-lock.md)).
4. **Rust embedding.** iroh and irpc are 1.x crates meant to be embedded ([iroh on docs.rs](https://docs.rs/iroh/latest/iroh/), [irpc README](https://github.com/n0-computer/irpc)). Tailscale's Rust library says it is a work-in-progress with no compatibility guarantees ([tailscale-rs README](https://github.com/tailscale/tailscale-rs/blob/main/README.md)); the stable embedding is Go-only ([tsnet](https://tailscale.com/docs/features/tsnet.md)).

**Conditions that would flip the choice to Tailscale (or Headscale):**

- The operator wants network-level access to Outpost machines anyway (SSH, debugging, file copy) and already runs a tailnet with a strict tag policy.
- Every Outpost owner already has a Tailscale account in the operator's tailnet or is willing to take one (a human identity per node is what Tailscale models well, see 5.4).
- n0 breaks the 1.x wire or API promise, or the open relay and NAT-traversal bugs in 4.8 turn out to hurt in production. Both are real risks for a library that is 5 months past 1.0.
- A hard requirement for an audited, long-lived commercial vendor with an SLA and no self-run relay. (n0 sells extended support and a paid relay tier, see 4.7, so this is "which vendor", not "vendor or not".)

## 2. Comparison table

Tailscale variants: **sidecar** = `tailscaled` container or system daemon; **embedded** = tsnet (Go) or tailscale-rs; **Headscale** = self-hosted control plane.

| Criterion | iroh + irpc | Tailscale (sidecar / embedded / Headscale) |
|---|---|---|
| What a compromised Outpost can reach | One connection to the Factory's endpoint id, speaking only ALPNs the Factory registers; other hosts and ports are not addressable (inference from [endpoints](https://docs.iroh.computer/concepts/endpoints.md), [protocols](https://docs.iroh.computer/concepts/protocols.md)). Other Outposts only if they accept connections; they can reject all incoming in a hook ([hooks](https://docs.iroh.computer/connecting/endpoint-hooks.md)). | Whatever the policy allows. Default policy is allow-all; ACLs are deny-by-default once written, directional and locally enforced ([ACLs](https://tailscale.com/docs/features/access-control/acls.md)). Tag grants can limit it to Factory:port. A system `tailscaled` with TUN gives every local process on the laptop the same reach (inference); tsnet gives its own node identity per program ([tsnet](https://tailscale.com/docs/features/tsnet.md)). |
| Factory container privileges and ports | None needed if relay-only: `clear_ip_transports()` and port mapping disabled ([doc](https://docs.iroh.computer/configuring-networks.md)). Outbound TCP 443 to the relay. No inbound port on the Factory. | Userspace mode is the Docker default (`TS_USERSPACE`), kernel mode needs `/dev/net/tun` and extra capabilities ([params](https://tailscale.com/docs/features/containers/docker/docker-params)); the standalone quickstart adds `NET_ADMIN` and `NET_RAW` ([standalone quickstart](https://tailscale.com/docs/features/containers/docker/how-to/connect-docker-standalone)). Optional health/metrics listener defaults to `[::]:9002` when enabled ([params](https://tailscale.com/docs/features/containers/docker/docker-params)). No inbound port needed from the internet (outbound only; port list otherwise unverified). |
| What the relay sees | Ciphertext plus metadata: endpoint ids, IPs, times, volumes ([security](https://docs.iroh.computer/concepts/security-privacy.md)). Self-hostable ([self-hosted](https://docs.iroh.computer/iroh-services/relays/self-hosted.md)). | DERP forwards WireGuard ciphertext ([DERP](https://tailscale.com/docs/reference/derp-servers.md)). Custom DERP is "advanced" and loses cross-tailnet features ([same page](https://tailscale.com/docs/reference/derp-servers.md)). The control plane additionally holds the node list and keys; Tailnet Lock mitigates a malicious control plane ([Tailnet Lock](https://tailscale.com/docs/features/tailnet-lock.md)). |
| Per-Outpost identity | Ed25519 endpoint id per Outpost; the Factory reads `conn.remote_id()` after the handshake ([hooks](https://docs.iroh.computer/connecting/endpoint-hooks.md)). Mapping to an OIDC user is application code (4.4). | User-owned node identity per human, or tag identity for non-human nodes. Tailscale says not to use tags to represent a user's device ([tags](https://tailscale.com/docs/features/tags.md)). Serve's identity headers are not filled for tagged devices ([Serve](https://tailscale.com/docs/features/tailscale-serve.md)). |
| Per-connection authorisation | Hook rejects after the handshake by endpoint id or ALPN ([hooks](https://docs.iroh.computer/connecting/endpoint-hooks.md)). Relay-side: allowlist, shared token, or HTTP callout ([relay README](https://github.com/n0-computer/iroh/blob/main/iroh-relay/README.md)). | Policy file (grants/ACLs) per source tag/user to destination and port ([access control](https://tailscale.com/docs/features/access-control.md)). |
| Revocation | Remove the id from the Factory's allowlist and close the connection (inference; `Connection::close` is in the [README example](https://github.com/n0-computer/iroh/blob/main/README.md)). Relay shared token cannot be revoked without restart ([relay README](https://github.com/n0-computer/iroh/blob/main/iroh-relay/README.md)). | Removing a device revokes its node key "almost instantly" ([node keys](https://tailscale.com/docs/concepts/node-keys.md)). Revoking an auth key does not deauthorise nodes already registered ([auth keys](https://tailscale.com/docs/features/access-control/auth-keys.md)). |
| Stolen credential | The secret key is the identity; whoever holds it is that Outpost until removed. No built-in expiry (inference from [persistent identity](https://docs.iroh.computer/concepts/endpoints.md)). Rotate = new key + re-enrol. | Stolen reusable auth key adds nodes; one-off keys self-revoke; max 90 days ([auth keys](https://tailscale.com/docs/features/access-control/auth-keys.md)). Stolen node key = that node until removed; default expiry 180 days, tagged nodes default to none ([key expiry](https://tailscale.com/docs/features/access-control/key-expiry.md)). Minting keys needs an OAuth client with `auth_keys` scope on the Factory ([OAuth clients](https://tailscale.com/docs/features/oauth-clients.md)). |
| Rust embedding | `iroh` 1.5.0 (2026-11-19), `irpc` 1.0.0 (2026-11-09), both Rust-native ([crates](https://crates.io/crates/iroh), [irpc](https://crates.io/crates/irpc)). | tailscale-rs 0.7.1 (2026-11-06), preview, no compatibility guarantees ([README](https://github.com/tailscale/tailscale-rs/blob/main/README.md)). tsnet is Go only ([tsnet](https://tailscale.com/docs/features/tsnet.md)). Sidecar means a separate process either way. |
| NAT traversal and fallback | Hole punching, relay fallback; relay on TCP 443 WebSocket; works with UDP blocked ([NAT traversal](https://docs.iroh.computer/concepts/nat-traversal.md), [networks](https://docs.iroh.computer/configuring-networks.md)). | Direct, then DERP; peer relays available ([DERP](https://tailscale.com/docs/reference/derp-servers.md)). tailscale-rs: NAT traversal "work in progress", private DERP unsupported ([README](https://github.com/tailscale/tailscale-rs/blob/main/README.md)). |
| Liveness / dead peer | Keepalive 5 s, connection idle timeout 30 s default, adjustable ([iroh source](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/quic.rs), [noq default](https://github.com/n0-computer/noq/blob/main/noq-proto/src/config/transport.rs)). Detection is per QUIC connection, which is the unit the Factory cares about. | Path heartbeat 3 s, session considered active for 45 s ([magicsock](https://github.com/tailscale/tailscale/blob/main/wgengine/magicsock/magicsock.go)). That is the tunnel path, not the application link; a TCP session over it needs its own heartbeat (inference). |
| Resume / ordering | Ordered reliable streams; no resume across connections. irpc reconnects lazily on the next request; in-flight streams die ([irpc source](https://github.com/n0-computer/irpc/blob/main/src/rpc/iroh_impl.rs)). Sequence numbers are application work. | Same: TCP gives ordering per connection only; resume is application work (inference). |
| Outpost owner burden | A library inside the Outpost binary: no daemon, no VPN, no third-party account if the operator runs the relay ([iroh README](https://github.com/n0-computer/iroh/blob/main/README.md)). macOS firewall prompt from port mapping can occur ([#4349](https://github.com/n0-computer/iroh/issues/4349)); disable it ([doc](https://docs.iroh.computer/configuring-networks.md)). | Install and run `tailscaled` (root for TUN), or embed tsnet/tailscale-rs, plus a Tailscale or Headscale user or an operator-issued tagged key ([auth keys](https://tailscale.com/docs/features/access-control/auth-keys.md)). |
| Factory operator burden | Run `iroh-relay` (stateless binary, Docker image `n0computer/iroh-relay`, ACME built in) ([self-hosted](https://docs.iroh.computer/iroh-services/relays/self-hosted.md)), or pay n0 ([pricing](https://www.iroh.computer/pricing)). | SaaS control plane (vendor, plan limits) or Headscale: public HTTPS control server, single tailnet, 0.x, Docker "not officially supported" ([Headscale README](https://github.com/juanfont/headscale/blob/main/README.md), [FAQ](https://github.com/juanfont/headscale/blob/main/docs/about/faq.md)). |
| Licence and control | iroh, irpc, relay: MIT OR Apache-2.0 ([iroh-relay Cargo.toml](https://github.com/n0-computer/iroh/blob/main/iroh-relay/Cargo.toml), [irpc README](https://github.com/n0-computer/irpc)). Company: n0, inc. | Client and tailscale-rs: BSD-3-Clause ([tailscale](https://github.com/tailscale/tailscale), [tailscale-rs](https://github.com/tailscale/tailscale-rs)). SaaS control server is not open source ([Headscale README](https://github.com/juanfont/headscale/blob/main/README.md)). Headscale: BSD-3-Clause. |

## 3. Link design shared by both options (for context)

The Outpost dials the Factory. One long-lived stream carries commands down and events up; each event has a sequence number and the Outpost resends from the last acknowledged number after any reconnect. This sequence logic is the application's job in both stacks (see the "Resume / ordering" row). The Factory treats loss of the connection past the timeout as Outpost failure.

## 4. iroh + irpc

### 4.1 What the pieces are

- **iroh**: "p2p quic connections dialed by public key" ([docs.rs, 1.5.0, published 2026-11-19](https://docs.rs/iroh/latest/iroh/)). An `Endpoint` has an `EndpointId` (public half of an Ed25519 key); a new random key is generated unless the secret key is persisted ([endpoints](https://docs.iroh.computer/concepts/endpoints.md)). Application protocols are selected by ALPN; connections are full QUIC with bidirectional streams ([same](https://docs.iroh.computer/concepts/endpoints.md)).
- **Relays**: each endpoint keeps a connection to a home relay. Relays help find a direct path and carry encrypted traffic when none exists; they are stateless ([relays](https://docs.iroh.computer/concepts/relays.md)). Hole punching is simultaneous outbound UDP; failure falls back to the relay ([NAT traversal](https://docs.iroh.computer/concepts/nat-traversal.md)).
- **QUIC stack**: n0's own `noq`, started as a fork of quinn, implementing QUIC Multipath, QUIC Address Discovery and QUIC NAT traversal, all IETF drafts ([noq README](https://github.com/n0-computer/noq/blob/main/README.md)).
- **irpc 1.0.0** (GitHub release 2026-11-09; blog dated 2026-11-10): RPC over in-process channels or QUIC. Patterns: request/response, server streaming, client streaming, bidirectional streaming; each request opens one bidirectional QUIC stream; postcard length-prefixed messages ([irpc 1.0 post](https://www.iroh.computer/blog/irpc-1-0), [releases](https://github.com/n0-computer/irpc/releases)).

### 4.2 Rust support, maturity, policy

- iroh 1.0 shipped 2026-06-15; wire and API stability asserted; wire-affecting changes only in major releases ([Iroh 1.0](https://www.iroh.computer/blog/v1)). Current 1.5.0 on 2026-11-19 ([crates.io versions](https://crates.io/crates/iroh/versions), [GitHub releases](https://github.com/n0-computer/iroh/releases)).
- Cadence: major at least 6 months apart, minor at least 4 weeks, patch for the latest minor only. 2.x must interoperate with 1.x. Full support for a major is 1 year, then maintenance 1 to 3 years; paid extended support exists ([release policy](https://docs.iroh.computer/about/release-policy.md)). Public relays run only for the latest major (same page).
- irpc: "we are committed to the wire format"; the 1.0 post lists planned additions as additive ([irpc 1.0](https://www.iroh.computer/blog/irpc-1-0)). It is 12 days old at the research date, so there is no field history.
- Companion crates are still pre-1.0 (`iroh-blobs` 0.105.0, `iroh-gossip` 0.103.0, per the crates.io registry on 2026-11-21); this design does not need them.

### 4.3 NAT traversal and who runs the relay

- Roughly 9 in 10 networks allow a direct connection, per n0 ([relays](https://docs.iroh.computer/concepts/relays.md)); this is n0's own figure, not independently measured.
- Public relays: free, rate-limited with unpublished limits, no uptime guarantee, "development and hobby use only" ([public relays](https://docs.iroh.computer/iroh-services/relays/public.md), [rate limiting](https://docs.iroh.computer/relays/rate-limiting.md)).
- Managed: Pro $19/month base with shared authenticated relays; Dedicated +$199/month per region (page shows no effective date) ([pricing](https://www.iroh.computer/pricing)).
- Self-hosted: open-source `iroh-relay` binary and Docker image, TOML config, ACME via Let's Encrypt, `/healthz` ([self-hosted](https://docs.iroh.computer/iroh-services/relays/self-hosted.md)). Rate limiting is off by default on self-hosted relays ([rate limiting](https://docs.iroh.computer/relays/rate-limiting.md)). The community-maintained guide notes it may lag the code ([same](https://docs.iroh.computer/iroh-services/relays/self-hosted.md)). The relay needs public ports (80/443 TCP, UDP 7842 for address discovery per [networks](https://docs.iroh.computer/configuring-networks.md); the relay README's dev section mentions 7824, so confirm against the binary).
- Factory in Docker: relay-only is documented and removes all UDP and port-mapping behaviour ([networks](https://docs.iroh.computer/configuring-networks.md)). Outposts need the Factory's relay URL; give it in the `EndpointAddr` to avoid the default lookup via `dns.iroh.link`, which publishes the endpoint id and relay URL ([security: what leaves the network](https://docs.iroh.computer/concepts/security-privacy.md), [endpoints](https://docs.iroh.computer/concepts/endpoints.md)).
- Note: a relay is still a public endpoint run by someone. It forwards ciphertext and holds no membership authority; the Factory itself exposes nothing.

### 4.4 Identity, authorisation, revocation (blast radius items a, d, e)

- Connection hooks run after the QUIC/TLS handshake with the remote endpoint id and ALPN available, and can reject before any protocol handler sees the connection ([hooks](https://docs.iroh.computer/connecting/endpoint-hooks.md)). n0 ships an auth example with a separate pre-auth ALPN ([auth-hook.rs](https://github.com/n0-computer/iroh/blob/main/iroh/examples/auth-hook.rs)).
- Mapping to an OIDC user (inference, not provided by iroh): the Outpost generates and stores its key; the owner signs in to the Factory UI and enrols the Outpost's endpoint id (pasted or via a one-time code over a pre-auth ALPN); the Factory stores id to user and allows only enrolled ids in the hook. Possession of the secret key proves the id during the handshake.
- Revocation granularity is per endpoint id and takes effect when the Factory acts, since the Factory is the verifier. Relay-level controls are coarser: static allowlist/denylist in config, shared tokens (no revocation without restart), or an HTTP callout per relay connection carrying the endpoint id ([relay README](https://github.com/n0-computer/iroh/blob/main/iroh-relay/README.md)). Whether an already-open relay session is cut when the callout changes its answer is unverified.
- The managed-relay project API key is a project-wide root credential and per-endpoint relay credentials "are not implemented" ([relays](https://docs.iroh.computer/concepts/relays.md)). Self-hosting avoids this.
- Stolen key: full impersonation of that Outpost to the Factory protocol, bounded by what the Factory protocol allows that identity (inference). No network position is gained.

### 4.5 Liveness and reconnect

- Defaults: connection keepalive 5 s, path idle timeout 15 s, relay path idle 30 s; noq default connection idle timeout 30 s ([iroh socket.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/socket.rs), [quic.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/quic.rs), [noq transport.rs](https://github.com/n0-computer/noq/blob/main/noq-proto/src/config/transport.rs)). `max_idle_timeout` is configurable, and the keepalive must stay below it ([quic.rs](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/quic.rs)). So worst-case dead-peer detection is about 30 s by default and can be lowered.
- irpc: a failed remote read surfaces immediately; `Sender::closed()` detects a remote close without sending ([RPC doc](https://docs.iroh.computer/protocols/rpc.md)). Reconnect is lazy: the client from an `Endpoint` reconnects on the next request, once; a client from a fixed `Connection` never reconnects ([irpc example](https://github.com/n0-computer/irpc/blob/main/examples/server-shared-state.rs), [iroh_impl.rs](https://github.com/n0-computer/irpc/blob/main/src/rpc/iroh_impl.rs)). The 1.0 post lists `ConnectionClosed` and `ConnectionFailed` as errors callers handle and describes no automatic stream resumption ([irpc 1.0](https://www.iroh.computer/blog/irpc-1-0)).
- Backpressure: irpc channels are bounded mpsc (capacities passed per call) over QUIC flow control ([RPC doc](https://docs.iroh.computer/protocols/rpc.md)); per-stream priorities exist in QUIC as exposed by iroh ([README](https://github.com/n0-computer/iroh/blob/main/README.md)).
- Push direction (inference): the Outpost, as client, opens one bidirectional-streaming request; the Factory sends commands as stream items and the Outpost sends events as updates. irpc requests always start from the client ([irpc 1.0](https://www.iroh.computer/blog/irpc-1-0)). Alternatively the Factory opens streams on the accepted connection with its own client, which I did not verify.

### 4.6 Carrying agent HTTP/MCP traffic

- Pattern: a small forwarder in the Outpost binds a loopback TCP port; each accepted TCP connection becomes one QUIC bidirectional stream; the Factory side forwards each stream to a fixed upstream, the Factory's HTTP/MCP listener. n0's `dumbpipe` implements this shape as `listen-tcp` and `connect-tcp` ([dumbpipe README](https://github.com/n0-computer/dumbpipe/blob/main/README.md); v0.40.2, pre-1.0, licence reported as NOASSERTION by GitHub).
- Blast radius: the forwarder is reachable by any local process, as is the agent's own token; the one-time token still gates the API. Because the Factory-side forwarder is pinned to one upstream and every stream arrives on an authenticated connection with a known endpoint id, the Factory can attribute, rate-limit and cut agent traffic per Outpost (inference). No new network reach exists beyond that upstream. Command and agent streams share one connection, so the Factory should cap agent streams so they cannot starve the command channel.
- Alternatively the MCP/HTTP API is exposed as a second ALPN served by the same endpoint, avoiding a generic TCP forwarder (inference).

### 4.7 Operator and vendor view

- Outposts: no daemon, no VPN, no third-party account if the relay is self-hosted. Outbound needs: TCP 443 to the relay; optionally UDP 7842 and any UDP for direct paths ([networks](https://docs.iroh.computer/configuring-networks.md)).
- Factory operator: one more container (relay) plus TLS name; or Pro at $19/month.
- Vendor dependency: n0 controls the code and the default relays and DNS. Self-hosting the relay and replacing address lookup removes runtime dependence on n0 infrastructure; dependence on n0 for releases remains.

### 4.8 Known gotchas and open issues (checked 2026-11-21, all open)

- [#4319](https://github.com/n0-computer/iroh/issues/4319): endpoint unreachable about 30 s on home-relay failure even with several relays configured. Relevant to "link loss means Outpost failed".
- [#4707](https://github.com/n0-computer/iroh/issues/4707): relay sends stop for good once every `RelaySender` reservation is held. [#4603](https://github.com/n0-computer/iroh/issues/4603): one full relay queue stalls sends to all relays.
- [#4644](https://github.com/n0-computer/iroh/issues/4644): path flapping on cellular, dead direct path re-selected every 60 s (iroh 1.4.0).
- [#4604](https://github.com/n0-computer/iroh/issues/4604): `Endpoint::close` can hang if the runtime is dropped while a connection is open.
- [#4682](https://github.com/n0-computer/iroh/issues/4682): musl allocator limits accepting connections to one core (relevant to a static-musl Factory image).
- Relay protocol is WebSocket on 443; application-aware firewalls that block it break the relay path ([networks](https://docs.iroh.computer/configuring-networks.md)).
- Pre-auth surface (inference): hooks run after the handshake, so an unknown peer completes a handshake before rejection. The cost of that against a public relay path is unverified.

## 5. Tailscale

### 5.1 What the pieces are

- **Tailscale** is a WireGuard overlay: a coordination server (control plane) distributes node keys and policy; devices connect directly where possible and through DERP relays otherwise ([DERP](https://tailscale.com/docs/reference/derp-servers.md), [routing](https://tailscale.com/docs/concepts/traffic-routing-through-tailscale.md)).
- **`tailscaled` sidecar**: in Docker, userspace networking is the default; kernel networking needs `/dev/net/tun` and extra capabilities. Userspace mode exposes SOCKS5/HTTP proxies for other processes ([params](https://tailscale.com/docs/features/containers/docker/docker-params), [userspace mode](https://tailscale.com/docs/concepts/userspace-networking.md)). Inbound mapping into a userspace container is via Serve config (`TS_SERVE_CONFIG`) ([params](https://tailscale.com/docs/features/containers/docker/docker-params)); the full inbound path was not verified.
- **tsnet**: "a library that lets you embed Tailscale inside a Go program", userspace TCP/IP stack, own hostname, access rules and identity per server ([tsnet](https://tailscale.com/docs/features/tsnet.md)). `WhoIs` on its `LocalClient` maps a remote address to an identity ([tsnet API](https://tailscale.com/docs/reference/tsnet-server-api.md)).
- **Headscale**: self-hosted control server, "a single tailnet", for "self-hosters and hobbyists" ([README](https://github.com/juanfont/headscale/blob/main/README.md)).

### 5.2 Rust support

- `tailscale` crate 0.7.1 (2026-11-06), repo `tailscale/tailscale-rs`: "preview, experimental"; "no compatibility guarantees"; NAT traversal "a work in progress"; monthly point releases ([README](https://github.com/tailscale/tailscale-rs/blob/main/README.md), [releases](https://github.com/tailscale/tailscale-rs/releases)).
- Unsupported per its README: private DERP relays, Tailnet Lock, automatic key rotation, node sharing, Serve, application capabilities, MagicDNS ([README](https://github.com/tailscale/tailscale-rs/blob/main/README.md)).
- It accepts a control URL setting (`TS_CONTROL_URL`) ([config.rs](https://github.com/tailscale/tailscale-rs/blob/main/src/config.rs)); compatibility with Headscale is unverified. I found no `WhoIs` equivalent in its source (checked at the 2026-11-21 clone), so the Factory would have to map tailnet addresses to identities itself.
- Third-party crates `libtailscale` 0.2.2 and `tsnet` 0.1.0 wrap the Go C library ([crates.io](https://crates.io/crates/libtailscale), [crates.io](https://crates.io/crates/tsnet)); not evaluated further.

### 5.3 NAT traversal, relays

- Direct first, then peer relays if configured, then DERP ([DERP](https://tailscale.com/docs/reference/derp-servers.md)). DERP cannot decrypt traffic because private keys never leave devices ([same](https://tailscale.com/docs/reference/derp-servers.md)).
- Custom DERP: `cmd/derper`, "advanced", no device sharing, loses some control-plane optimisations ([same](https://tailscale.com/docs/reference/derp-servers.md)). Headscale ships an embedded DERP server (off by default; needs STUN UDP 3478) and the control server must be reachable by clients ([Headscale DERP](https://github.com/juanfont/headscale/blob/main/docs/ref/derp.md)).

### 5.4 Identity, authorisation, revocation (blast radius items a, d, e)

- Human nodes are bound to an SSO user; tagged nodes have no user. Tailscale says: do not use tags to tie users to devices, because the user's devices stay on the network after the user is removed ([tags](https://tailscale.com/docs/features/tags.md)). The Outposts are "a person's laptop", so the natural fit is user-owned nodes, meaning every Outpost owner is a user in the operator's tailnet.
- SSO: GitHub is a native identity provider; others via custom OIDC; the identity provider is chosen once per tailnet and cannot be migrated from/to GitHub ([identity providers](https://tailscale.com/docs/integrations/identity.md)). Support for GitLab/Forgejo/Gitea as the OIDC source is unverified.
- Headscale OIDC: generic OIDC with filters by domain/email/group; OIDC groups cannot be used in policy; usernames must match a pattern ([OIDC](https://github.com/juanfont/headscale/blob/main/docs/ref/oidc.md)).
- Revocation: device removal revokes its node key and applies "almost instantly" ([node keys](https://tailscale.com/docs/concepts/node-keys.md)); removing a user removes their devices, usually within seconds ([user removal](https://tailscale.com/kb/1145/remove-team-members)). Revoking an auth key does not remove nodes ([auth keys](https://tailscale.com/docs/features/access-control/auth-keys.md)).
- Key hygiene: node keys expire after 180 days by default; tagged devices default to no expiry ([key expiry](https://tailscale.com/docs/features/access-control/key-expiry.md)). Auth keys last up to 90 days; reusable keys are dangerous if stolen ([auth keys](https://tailscale.com/docs/features/access-control/auth-keys.md)). For issuing keys from the Factory, an OAuth client with `auth_keys` scope and fixed tags is the documented route ([OAuth clients](https://tailscale.com/docs/features/oauth-clients.md)); that secret lets the Factory (and any attacker holding it) add devices under those tags.
- Reach of a node: see the table. The default policy is allow-all ([ACLs](https://tailscale.com/docs/features/access-control/acls.md)). A written policy such as `tag:outpost` to `tag:factory:PORT` only, with no outpost-to-outpost rule, is deny-by-default and enforced locally on the receiving node ([same](https://tailscale.com/docs/features/access-control/acls.md)).
- Control-plane trust: without Tailnet Lock the coordination server can insert nodes; Tailnet Lock requires signed nodes and is available on Personal and Enterprise plans ([Tailnet Lock](https://tailscale.com/docs/features/tailnet-lock.md)). Self-hosting with Headscale is the other route (same page).
- Node sharing is a narrower alternative: a recipient gets access to only the shared machine, shared machines are quarantined (cannot initiate connections) ([sharing](https://tailscale.com/docs/features/sharing.md)). It needs each Outpost owner to have their own Tailscale account and it cannot be shared to tagged machines. The fit for per-Outpost identity at the Factory is unverified.

### 5.5 Liveness and reconnect

- Path heartbeat every 3 s; a path counts as active for 45 s after last activity ([magicsock source](https://github.com/tailscale/tailscale/blob/main/wgengine/magicsock/magicsock.go), checked 2026-11-21). The tunnel survives short outages, which means a dead Outpost may be detected later than with a tuned QUIC idle timeout unless the application heartbeats (inference).
- Ordered/resume behaviour is that of the TCP session the application opens over the tailnet (inference).

### 5.6 Carrying agent HTTP/MCP traffic

- TUN mode (system `tailscaled`): agents on the laptop reach the Factory's tailnet address and port directly; any local process can do the same, and reach is whatever the policy gives that node (inference from the ACL model).
- Userspace / sidecar: agents use the local SOCKS5/HTTP proxy that `tailscaled` exposes, shared by every local process ([userspace mode](https://tailscale.com/docs/concepts/userspace-networking.md)).
- Embedded node: the Outpost process itself dials the Factory and can run a loopback forwarder like 4.6; the reach is limited to what the process does with its own tailnet connection (inference). In Go, tsnet; in Rust, the preview crate.
- On the Factory, if the API is exposed through Serve, identity headers carry the user login for user-owned nodes and are not filled for tagged devices ([Serve](https://tailscale.com/docs/features/tailscale-serve.md)).

### 5.7 Operator and vendor view

- Outpost owner: install and run `tailscaled` (needs privileges for TUN) or use an embedded node, plus an account or an operator-issued key ([userspace mode](https://tailscale.com/docs/concepts/userspace-networking.md), [auth keys](https://tailscale.com/docs/features/access-control/auth-keys.md)).
- Operator, SaaS: the control plane is Tailscale's; the pricing page rendered 2026-11-21 shows a free Personal plan limited to 6 users, then $8 and $18 per user per month ([pricing](https://tailscale.com/pricing); read through a summariser, re-check before relying on figures). Ephemeral nodes are free up to a monthly minute allowance and count as tagged devices after 4 hours ([ephemeral nodes](https://tailscale.com/docs/features/ephemeral-nodes.md)).
- Operator, Headscale: latest v0.29.7 (2026-10-30), 0.x, upgrades must go one stable version at a time, container deployment not officially supported, reverse proxies not supported or encouraged ([releases](https://github.com/juanfont/headscale/releases), [FAQ](https://github.com/juanfont/headscale/blob/main/docs/about/faq.md), [README](https://github.com/juanfont/headscale/blob/main/README.md)). Headscale's goal is a single small tailnet. One active maintainer is employed by Tailscale ([README](https://github.com/juanfont/headscale/blob/main/README.md)).
- Licensing: the client is BSD-3-Clause ([repo](https://github.com/tailscale/tailscale)); the SaaS control server is closed ([Headscale README](https://github.com/juanfont/headscale/blob/main/README.md)).

## 6. Not evaluated in depth

Candidates with a possibly smaller blast radius than a general VPN, noted from their own docs only:

- **OpenZiti**: "Dark Services: services have zero listening ports", per-identity authorisation and end-to-end encryption, embedded SDKs for new applications ([README](https://github.com/openziti/ziti/blob/main/README.md)). The org's repositories include C, Go, JVM, Node, Python, Swift, C# and browser SDKs; I found no Rust SDK (checked via the GitHub API on 2026-11-21). It also adds a controller and routers to self-host. Worth a look only if the Factory must not depend on any shared relay design at all.
- **Nebula**: certificate-based identity and groups with a firewall, but it needs a lighthouse with a routable IP and your own CA ([README](https://github.com/slackhq/nebula/blob/master/README.md)). It is a network overlay like Tailscale, so the reach question is the same.
- **Cloudflare Tunnel**: `cloudflared` makes outbound-only connections so the origin needs no public IP ([docs](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/)). It is a vendor-hosted public HTTP edge, so it reintroduces the public-endpoint model the requester excluded; where TLS terminates is not stated on the page I read.
- Plain WireGuard: not researched (no source consulted).

## 7. Could not verify

- Whether closing an allowlisted id or changing the relay's HTTP callout answer cuts an already-open relay session.
- Cost of unauthenticated handshakes against a Factory endpoint reachable through a public relay (the denial-of-service surface of "reject after handshake").
- irpc behaviour with the Factory opening streams towards the Outpost on an accepted connection; I only verified client-initiated requests and reconnect-on-next-request.
- iroh relay UDP port (7842 in the docs vs 7824 in the relay README dev section) and the minimum privileges for the relay Docker image.
- Licence of `dumbpipe` (GitHub reports NOASSERTION).
- Whether tailscale-rs works against Headscale, and whether it has any identity lookup for inbound peers.
- Full inbound path for a userspace-mode Tailscale container (what listens, what `TS_SERVE_CONFIG` can forward), and Tailscale's outbound port list.
- Exact Tailscale plan limits (read through a summariser) and which plans offer custom OIDC.
- Whether GitLab, Forgejo or Gitea can serve as the OIDC source for Tailscale or Headscale login.
- n0's "9 in 10 networks connect directly" figure is theirs, not measured.
- Plain WireGuard and other overlay options (section 6) were not researched.

## 8. Sources and snapshot versions

| Source | Version / date |
|---|---|
| [iroh](https://github.com/n0-computer/iroh) | 1.5.0, 2026-11-19; source clone HEAD 2026-11-19 |
| [irpc](https://github.com/n0-computer/irpc) | 1.0.0, 2026-11-09; source clone HEAD 2026-11-20 |
| [noq](https://github.com/n0-computer/noq) | main, 2026-11-20 |
| [iroh docs](https://docs.iroh.computer/llms.txt) | read 2026-11-21 |
| [Iroh 1.0 post](https://www.iroh.computer/blog/v1), [irpc 1.0 post](https://www.iroh.computer/blog/irpc-1-0) | 2026-06-15, 2026-11-10 |
| [Tailscale docs](https://tailscale.com/docs/llms.txt) | pages "last validated" between 2025-05 and 2026-07, read 2026-11-21 |
| [tailscale](https://github.com/tailscale/tailscale) | main, 2026-11-21 (magicsock constants) |
| [tailscale-rs](https://github.com/tailscale/tailscale-rs) | 0.7.1, 2026-11-06 |
| [Headscale](https://github.com/juanfont/headscale) | v0.29.7, 2026-10-30 |
| [OpenZiti](https://github.com/openziti/ziti), [Nebula](https://github.com/slackhq/nebula), [Cloudflare Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/) | read 2026-11-21 |

Local copies of the pages and clones used are in `./tmp/research/` (git-ignored).
