# Detecting a missing Outpost, replacing its Workers, and refusing stale Commands

Researched 2026-11-21 from primary sources (vendor docs, source code, papers by the original authors). Every factual claim carries a URL or a local path. Reasoning on top of a cited fact is labelled "inference". Anything not confirmed is marked "unverified" and listed in section 6. This is research, not a decision. Snapshots of the fetched sources are in `./tmp/research/liv/` and `./tmp/research/src2/` (git-ignored); the iroh, noq and irpc checkouts are at iroh `40833b5` (2026-11-19), noq `b36dc4d` (2026-11-20) and irpc `f62bc7b` (2026-11-20).

Context read first: [`CONTEXT.md`](../../CONTEXT.md), [`events.md`](../events.md) ("A Host or an Outpost that fails"), [`work.md`](../work.md), [`architecture.md`](../architecture.md), ADRs [0005](../adr/0005-iroh-and-irpc-carry-the-outpost-link.md), [0006](../adr/0006-state-machines-are-sans-io-and-model-replayed.md), [0007](../adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md), and the research in [`factory-outpost-transport.md`](./factory-outpost-transport.md) and [`command-delivery.md`](./command-delivery.md).

## 1. Summary and recommendation

**Recommendation (inference from sections 3 and 4).** Separate "detect" from "decide" from "make safe", and make safety independent of time:

1. **Detect with the link, not with a ping loop of our own.** The QUIC connection already pings every 5 s and gives up after 30 s of silence, and the application sees that as `Connection::closed()`. Add one cheap application heartbeat on the existing stream only to prove the Outpost's program is making progress and to carry its inventory. The Factory measures silence on its own monotonic clock and never trusts an Outpost timestamp for liveness. Use two thresholds, not one: a fast one that stops *placing new work* on the Outpost (costs nothing if wrong) and a slow, per-Role one that *replaces* its Workers (costs a duplicate if wrong).
2. **Make a stale Command impossible to execute by arbitration at the Factory, with a generation number as the cheap pre-check.** Give each `(issue, Role)` a monotone generation. Superseding bumps it, and voids every unclaimed Command of the old generation, in the one Factory transaction. An effectful Command (start a Worker, a mechanical merge) is executed by the Outpost only after the Factory grants a `Claim` for it, which the Factory decides by compare-and-set in the same database that did the void. Whichever commits first wins, so a late "start worker" read from the log after a laptop wake-up is refused, and a Worker already running is stopped when the Outpost reconciles. Time then decides only *when* to replace (the false-positive rate), never *whether it is safe*.

**What this cannot do, and the sketch says so (section 4.9):** the Factory cannot fence effects that happen outside its database, namely a stale Agent process on the Host and a `git push` to the Forge. The model can prove "no double recorded effect and no start after supersession". It cannot prove "a stale Agent never pushes". That residual is bounded by the Outpost's own link-loss rule and by the Forge's compare-and-set on a ref, not eliminated. "No double effect, ever" is achievable for Factory state and for starts, not for the Host and the Forge.

**Conditions that would change this**

- *Toward a longer or lease-style Outpost-side stop (Nomad `stop_on_client_after`):* if Agents routinely keep working while only the Factory link is down (a relay outage with the Forge reachable). Then the overlap window in 4.9 is real and a client-side freeze is worth its cost.
- *Toward dropping the claim round trip:* if every effectful Command can be made safe to run twice (level-triggered "make it so"), then the generation check alone is enough. I found no such Command in `events.md` and `work.md`: starting a Worker and a mechanical merge both are not.
- *Toward one threshold instead of two:* if Outposts turn out to be always-on machines, not laptops. Kubernetes and Nomad both run with one dead-node threshold for servers (section 3.1).
- *Toward a Factory-side lease with expiry on the Factory clock only:* never needed if the claim stays, because the claim is a transaction, not a timer.

## 2. Comparison of the systems studied

"Presumed dead" is the point at which the control plane reschedules. Numbers are defaults from the cited docs.

| System | Detection mechanism | Defaults | Presumed dead and rescheduled | On return of the node |
|---|---|---|---|---|
| iroh / noq (the link) | QUIC keep-alive PING plus idle timeout; per-path idle timeout under multipath | keep-alive 5 s, path idle 15 s, relay path idle 30 s, connection idle 30 s ([iroh `socket.rs`](https://github.com/n0-computer/iroh/blob/main/iroh/src/socket.rs), [`quic.rs`](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/quic.rs), [noq `transport.rs`](https://github.com/n0-computer/noq/blob/main/noq-proto/src/config/transport.rs)) | Not a scheduler: reports `ConnectionError::TimedOut` ([noq `connection/mod.rs`](https://github.com/n0-computer/noq/blob/main/noq-proto/src/connection/mod.rs)) | A new connection and handshake; no state carried (irpc has no resume, [irpc 1.0](https://www.iroh.computer/blog/irpc-1-0)) |
| Kubernetes | Node `Lease` renewed by the kubelet, plus Node `.status` | lease renewed every 10 s, lease duration 40 s ([kubelet config](https://kubernetes.io/docs/reference/config-api/kubelet-config.v1beta1/)); controller check every 5 s; `Ready=Unknown` after 50 s ([kube-controller-manager](https://kubernetes.io/docs/reference/command-line-tools-reference/kube-controller-manager/), [node status](https://kubernetes.io/docs/reference/node/node-status/)) | `unreachable` NoExecute taint, pods tolerate it 300 s by default ([taints](https://kubernetes.io/docs/concepts/scheduling-eviction/taint-and-toleration/)), so about 6 min from the last heartbeat (inference: 50 s + 300 s); eviction rate 0.1 node/s, cut or stopped when 55% of a zone is unhealthy ([nodes](https://kubernetes.io/docs/concepts/architecture/nodes/)) | Pods "scheduled for deletion may continue to run on the partitioned node"; the kubelet "starts responding, kills the Pod and removes the entry" ([taints](https://kubernetes.io/docs/concepts/scheduling-eviction/taint-and-toleration/), [force delete](https://kubernetes.io/docs/tasks/run-application/force-delete-stateful-set-pod/)). The replacement keeps running; the old copy loses |
| Nomad | Client heartbeat to the server leader; server timer per node | `min_heartbeat_ttl` 10 s, `heartbeat_grace` 10 s, so server TTL 20 to 30 s for up to 100 clients; `failover_heartbeat_ttl` 5 m after a leader election ([server config](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/configuration/server.mdx)) | Default: allocations `lost` and replaced at once. With `disconnect { lost_after }` they are `unknown` and replaced per `replace` (default true) until `lost_after` ([disconnect](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/job-specification/disconnect.mdx)) | `reconcile` picks one copy: `best_score` (default), `keep_original`, `keep_replacement`, `longest_running` ([same](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/job-specification/disconnect.mdx)). A `lost` allocation "will restart"; client-side `stop_on_client_after` stops allocations on the client's own timer |
| Chubby | Session lease renewed by long-blocked `KeepAlive` RPCs | lease extension 12 s, grace period 45 s ([paper §2.8](https://research.google.com/archive/chubby-osdi06.pdf)) | Session expires; locks released; lock-delay up to 1 min holds the lock back for servers that cannot check sequencers (§2.4) | Client in "jeopardy" then `expired`; may not assume it holds anything; sequencer (with lock generation number) is what servers check |
| ZooKeeper | Session heartbeat; server expires the session | timeout negotiated between 2 and 20 `tickTime` ([sessions](https://github.com/apache/zookeeper/blob/master/zookeeper-website/app/pages/_docs/docs/_mdx/developer/programmers-guide/sessions.mdx)) | Server deletes the session's ephemeral nodes and notifies watchers | Client learns of expiry only on reconnect ("nothing is seen by client as it is disconnected"); must create a new session |
| etcd | Lease with TTL, kept alive over a stream | TTL chosen per lease ([API](https://etcd.io/docs/v3.6/learning/api/)) | Attached keys deleted on expiry | Lease "doesn't guarantee mutual exclusion"; the key revision is the fencing token ([why](https://etcd.io/docs/v3.6/learning/why/)) |
| Temporal | Activity heartbeat to the service, with a Heartbeat Timeout | Heartbeat Timeout disabled when unset; SDK throttles to 0.8 x timeout, else 30 s ([detecting failures](https://docs.temporal.io/encyclopedia/detecting-activity-failures)) | Activity attempt times out and is retried | Cancellation reaches an Activity only through its next heartbeat (same page) |

## 3. Findings

### 3.1 Liveness detection

**What the link gives (facts from source).**

- iroh sets `keep_alive_interval` and the per-path keep-alive to 5 s, the per-path maximum idle time to 15 s, and the relay path's to 30 s "to match the connection-level idle timeout (30s)" ([iroh `socket.rs` lines 107-129, `quic.rs` lines 154-161](https://github.com/n0-computer/iroh/blob/main/iroh/src/socket.rs)). noq's connection idle timeout defaults to 30 s ([noq `transport.rs`](https://github.com/n0-computer/noq/blob/main/noq-proto/src/config/transport.rs), `max_idle_timeout: Some(VarInt(30_000))`). iroh documents it as "The true idle timeout is the minimum of this and the peer's own max idle timeout ... Defaults to 30 seconds" and warns that an infinite timeout "can result in permanently hung futures" ([`quic.rs`](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/quic.rs)).
- What the application can observe: `Connection::closed()` resolves with a `ConnectionError` (the noq source sets `ConnectionError::TimedOut` on idle expiry), `close_reason()`, `rtt(path)`, `stats()`, `paths()` and `path_events()` ([iroh `connection.rs`](https://github.com/n0-computer/iroh/blob/main/iroh/src/endpoint/connection.rs)). irpc's `Sender::closed()` is a future that "resolves when the sender is closed", which the transport research reads as a remote-close signal ([irpc `channel/mpsc.rs`](https://github.com/n0-computer/irpc/blob/main/src/channel/mpsc.rs)). irpc has no ping or heartbeat of its own; the only "ping" in its repository is an echo example ([`examples/0rtt.rs`](https://github.com/n0-computer/irpc/blob/main/examples/0rtt.rs)).
- So worst-case dead-peer detection is about 30 s by default, lowered by setting `max_idle_timeout` on both ends (the smaller wins), keeping keep-alive below it. iroh's own comment says why 15 s was chosen for paths: "enough margin for real-world outages (WiFi reconnect 2-5s, cellular handoff 2-10s)" ([`socket.rs`](https://github.com/n0-computer/iroh/blob/main/iroh/src/socket.rs)). That is the false-positive trade-off, already named by the vendor.
- The relay-failure case: an endpoint was unreachable for about 30 s when its home relay died even with two relays configured, and the established connection was dropped at the idle timeout ([iroh #4319](https://github.com/n0-computer/iroh/issues/4319), open, 2026-06-10). Direct paths on cellular flapped and a dead direct path was re-selected every 60 s ([iroh #4644](https://github.com/n0-computer/iroh/issues/4644), open, 2026-10-27, iroh 1.4.0). Inference: a link-down of 30 s to a minute is routine and not evidence that the Outpost is gone, so the first threshold must be harmless when wrong.
- Suspend (inference, partly verified). Rust's `Instant` is documented as not specifying "whether system suspends count as elapsed time or not" ([std `time.rs`](https://github.com/rust-lang/rust/blob/master/library/std/src/time.rs)), and on Apple targets it uses `CLOCK_UPTIME_RAW`, "that does not increment while the system is asleep" ([std `sys/time/unix.rs`](https://github.com/rust-lang/rust/blob/master/library/std/src/sys/time/unix.rs)). Whether noq and tokio timers use it, I did not check (section 6). If they do, a laptop that wakes after hours believes the QUIC connection idled for a few seconds, while the Factory closed it long ago. So the Outpost cannot trust its own link state or its own timers right after a wake, which is why the Outpost must complete a fresh round trip with the Factory before any effect (4.5).

**Application-level heartbeat.** Every mature system keeps liveness as a timer on the *observer's* clock, renewed by messages from the observed. Kubernetes' client-go leader election states the rule: "A client only acts on timestamps captured locally ... does not consider timestamps in the leader election record to be accurate ... tolerant to arbitrary clock skew, but is not tolerant to arbitrary clock skew rate" ([leaderelection.go](https://github.com/kubernetes/client-go/blob/master/tools/leaderelection/leaderelection.go)). Gray and Cheriton's leases need "only that clocks have a known bounded drift" ([Leases, §5](https://web.stanford.edu/class/cs240/readings/leases.pdf)). Jidoka should follow: the Factory stamps "last heard" with its own monotonic `Instant`, and an Outpost-supplied time is only used for timing Events, as ADR 0007 already says.

**How the mature systems name the trade-off.**

- Nomad: "The longer the heartbeat period, the longer Nomad takes to replace a `down` Client's workload. The shorter the heartbeat period, the more likely transient network issues, leader elections, and other temporary issues could cause a perfectly functional Client and its workloads to be marked as `down` and the work replaced." ([server config, Client Heartbeats](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/configuration/server.mdx)). It calls the tuning "most beneficial to clusters over 1,000 nodes or with unreliable networks or nodes (eg some edge deployments)". `lost_after` is described as "useful for edge deployments, or scenarios when operators want zero on-client downtime due to node connectivity issues" ([disconnect](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/job-specification/disconnect.mdx)). Its example uses `heartbeat_grace = "2m"` and `lost_after = "12h"`.
- Kubernetes: the grace period "Must be N times more than kubelet's nodeStatusUpdateFrequency, where N means number of retries allowed for kubelet to post node status" ([kube-controller-manager](https://kubernetes.io/docs/reference/command-line-tools-reference/kube-controller-manager/), `--node-monitor-grace-period`). The 300 s toleration exists for apps with local state: "you might want to keep an application with a lot of local state bound to node for a long time in the event of network partition, hoping that the partition will recover and thus the pod eviction can be avoided" ([taints](https://kubernetes.io/docs/concepts/scheduling-eviction/taint-and-toleration/)). This is the per-workload slow threshold that I recommend per Role.
- Chubby: the 45 s grace period lets the application "quiesce itself when it is unsure of the status of its session, and to recover without restarting if the problem proves to be transient. This can be important in avoiding outages in services with large startup overhead." ([paper §2.8](https://research.google.com/archive/chubby-osdi06.pdf)). The state "unsure" is a first-class state (jeopardy), which maps to "suspect".
- Temporal: for long-running Activities "we recommend using a relatively short Heartbeat Timeout and a frequent Heartbeat"; the Heartbeat Timeout is disabled unless set; the Server "doesn't detect failures when a Worker loses communication with the Server or crashes" without a timeout ([detecting failures](https://docs.temporal.io/encyclopedia/detecting-activity-failures)). A queued task never goes stale on its own: Schedule-To-Start defaults to infinity (same page), which is exactly the owner's "start worker delivered hours late" problem.

**Protecting against a mass false positive.** A Factory restart or a relay outage drops every link at once, and then every Outpost looks dead. Both references have a guard. Kubernetes: with a given fraction of nodes unhealthy the eviction rate is cut (`--unhealthy-zone-threshold` default 0.55, minimum 3 nodes), stopped for small clusters, and "if all zones are completely unhealthy ... the node controller assumes that there is some problem with connectivity between the control plane and the nodes, and doesn't perform any evictions" ([nodes](https://kubernetes.io/docs/concepts/architecture/nodes/), [kube-controller-manager](https://kubernetes.io/docs/reference/command-line-tools-reference/kube-controller-manager/)); `--node-startup-grace-period` defaults to 1 m (same). Nomad: after a leader election every client gets `failover_heartbeat_ttl` (5 m) "to successfully heartbeat ... in case they were directly connected to a leader that crashed" ([server config](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/configuration/server.mdx)).

### 3.2 What happens when a presumed-dead node returns

**Kubernetes.**

- "In some cases when the node is unreachable, the API server is unable to communicate with the kubelet on the node. The decision to delete the pods cannot be communicated to the kubelet until communication with the API server is re-established. In the meantime, the pods that are scheduled for deletion may continue to run on the partitioned node." ([taints](https://kubernetes.io/docs/concepts/scheduling-eviction/taint-and-toleration/)).
- A pod on an unreachable node leaves the API server only if the Node object is deleted, "The kubelet on the unresponsive Node starts responding, kills the Pod and removes the entry from the apiserver", or it is force-deleted; "When the partition heals, the kubelet will complete the deletion of the Pod" ([force delete](https://kubernetes.io/docs/tasks/run-application/force-delete-stateful-set-pod/)).
- Duplicates are accepted for ordinary workloads and refused for identity-bearing ones. StatefulSets promise "at most one Pod with a given identity", and force deletion "does not wait for confirmation from the kubelet that the Pod has been terminated ... this can lead to the duplication of a still-running Pod ... When you force delete a StatefulSet pod, you are asserting that the Pod in question will never again make contact" (same page). The non-graceful node shutdown path makes the same assertion with a manual `out-of-service` taint ([node shutdown](https://kubernetes.io/docs/concepts/cluster-administration/node-shutdown/)). Inference: Kubernetes shows that "at most one" needs either the node's confirmation or an operator's assertion that it is gone; a timer alone only gives "at least one".
- Which copy wins is by construction: the one the API server still lists. The old pod is already marked for deletion, so the returning kubelet always kills it.

**Nomad.**

- Default (no `disconnect` block): "if an allocation is on a node that misses heartbeats, the allocation will be marked `lost` and will be replaced". "When a client reconnects, its allocations, which may still be healthy, will restart because they have been marked 'lost'." ([disconnect](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/job-specification/disconnect.mdx)). The exact client path that stops a `lost` allocation I did not trace (section 6).
- With `lost_after`: the server marks the client "disconnected" and allocations "unknown"; replacements are scheduled per `replace`; "Once a disconnected client reconnects, Nomad will compare the 'unknown' allocations with their replacements and decide which ones to keep according to the `reconcile` setting." (same page). So both copies run until the returning client reports, and exactly one is then stopped. The picker always prefers the replacement if it belongs to a newer job version, then applies the strategy; `keep_original` carries the warning that the original "can have crashed while the client was disconnected" ([`reconnecting_picker.go`](https://github.com/hashicorp/nomad/blob/main/scheduler/reconciler/reconnecting_picker.go), same doc).
- Client-side self-stop: `stop_on_client_after` "Specifies a duration after which a disconnected Nomad client will stop its allocations" and works only while the client process runs; it cannot be combined with `lost_after`. The docs add: "if the server's clocks are not closely synchronized with each other, the server may replace the group before the client has stopped the allocation" and "a group using this feature will be stopped on the client if the Nomad server cluster fails" (same page). The code measures it on the client's own clock from the last successful heartbeat and also applies it when restoring allocations after a client restart ([`heartbeatstop.go`](https://github.com/hashicorp/nomad/blob/main/client/heartbeatstop.go), [`client.go`](https://github.com/hashicorp/nomad/blob/main/client/client.go) `shouldStop` in restore).
- A precedent for "reconcile before effect": a restarted client holds failed-to-restore tasks until `serversContactedCh` is closed, "closed when GetClientAllocs and runAllocs have successfully run once" ([`client.go`](https://github.com/hashicorp/nomad/blob/main/client/client.go)), and it sends no allocation update before that first sync.
- The older name: `max_client_disconnect` in the `group` block ([v1.7 group](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v1.7.x/content/docs/job-specification/group.mdx)), now `disconnect.lost_after`.

**Commands queued on the returning node.** Neither system has a durable command queue to a node: Kubernetes' kubelet watches desired state and Nomad's client fetches its allocations (`GetClientAllocs`), both level-triggered from the server's current view, so a stale "start" cannot exist on the node. Jidoka's Command log is the difference (command-delivery.md recommends it), which is why it needs the validity rule below. Inference.

**Chubby and ZooKeeper.** The returning client is told it is expired, not that its work continues: ZooKeeper "the client of the expired session ... will not be notified of the session expiration until/unless it is able to re-establish a connection", and "Only create a new session when you are notified of session expiration" ([sessions](https://github.com/apache/zookeeper/blob/master/zookeeper-website/app/pages/_docs/docs/_mdx/developer/programmers-guide/sessions.mdx)). Chubby's client library raises jeopardy, then `safe` or `expired`, so "the application [can] quiesce itself" ([paper §2.8](https://research.google.com/archive/chubby-osdi06.pdf)).

### 3.3 Fencing, leases, and what needs clocks

- **The problem, in Kleppmann's words.** A lease holder "paused for an extended period" may "go ahead and make some unsafe change"; "You cannot fix this problem by inserting a check on the lock expiry just before writing back to storage"; a write "may reach the storage server a minute later when the lease has already expired"; "You simply cannot make any assumptions about timing" ([How to do distributed locking](https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html)).
- **The fix.** "a fencing token is simply a number that increases ... every time a client acquires the lock"; the storage "remembers that it has already processed a write with a higher token number (34), and so it rejects the request with token 33"; this "requires the storage server to take an active role in checking tokens". "provided that the lock service generates strictly monotonically increasing tokens, this makes the lock safe", with ZooKeeper's `zxid` or znode version as the token (same page). It also notes "Redis uses gettimeofday, not a monotonic clock ... it might suddenly jump forwards by a few minutes, or even jump back in time."
- **Chubby's version.** A sequencer "describes the state of the lock immediately after acquisition. It contains the name of the lock, the mode ..., and the lock generation number"; the server "is expected to test whether the sequencer is still valid ... if not, it should reject the request". For servers that cannot check, lock-delay: after a holder "has failed or become inaccessible, the lock server will prevent other clients from claiming the lock for a period called the lock-delay", up to one minute ([paper §2.4](https://research.google.com/archive/chubby-osdi06.pdf)). The paper states the clock assumption exactly: "we require that the server's clock advance no faster than a known constant factor faster than the client's" (§2.8), a rate bound, not synchronisation.
- **etcd says leases are not enough.** "TTL is defined as a physical time interval. Both of the server and client measures passing of time with their own clocks. It allows a situation that the server revokes the lease but the client still claims it owns the lease ... the lease mechanism itself doesn't guarantee mutual exclusion"; exclusion comes from "version number validation (compare and swap)", and the etcd authors read Kleppmann's fencing token as the key revision ("fencing token is revision number in the case of etcd"); leases only reduce aborted requests. And: "If users need to protect resources which aren't related to etcd, the resources must provide the version number validation mechanism" ([etcd why](https://etcd.io/docs/v3.6/learning/why/)). Its lock API returns a key "used in conjunction with transactions to safely ensure updates ... only occur while holding lock ownership" ([v3lock.proto](https://github.com/etcd-io/etcd/blob/main/server/etcdserver/api/v3lock/v3lockpb/v3lock.proto)).
- **Kubernetes admits the same limit.** Its leader election "does not guarantee that only one client is acting as a leader (a.k.a. fencing)" ([leaderelection.go](https://github.com/kubernetes/client-go/blob/master/tools/leaderelection/leaderelection.go)).

**Clock requirements, sorted (inference, built on the quotes above).**

| Mechanism | Needs | Does not need |
|---|---|---|
| Monotone generation compared at the actor that acts or at the arbiter (fencing token, Chubby generation, etcd revision, ZooKeeper `zxid`) | One serialisation point that issues the numbers, and a receiver that remembers the highest seen | Any clock at all |
| Compare-and-set in the arbiter's database (a claim) | The same database | Any clock |
| Liveness timeout on the observer (heartbeat TTL, Nomad TTL, Kubernetes grace) | The observer's own monotonic clock, rate within a tolerance | Synchronised clocks, trustworthy wall time |
| Lease with expiry enforced by the holder (Chubby session, Nomad `stop_on_client_after`) | A bounded clock *rate* ratio between holder and granter ([Gray and Cheriton §5](https://web.stanford.edu/class/cs240/readings/leases.pdf)), and the holder not being paused past its own expiry check | Offset synchronisation. But it fails for a sleeping laptop whose timer excludes suspend (3.1) |
| Wall-clock `valid_until` on a Command | Synchronised wall clocks | Nothing else; unusable here, since the Outposts' clocks are not trustworthy |

Consequence (inference): the Command validity rule must not be a deadline. Use a generation and a claim. A deadline (`valid_until`) is useful only as a hygiene bound the Factory applies on *its* clock (the Temporal Schedule-To-Start analogue), never as the safety check.

## 4. Design sketch (inference throughout)

The shapes follow ADR 0006 (pure `step(state, input) -> (state, outputs)`, time as an input) and ADR 0007 (state and Events in one transaction, cursors). Names are provisional; new terms would go into `CONTEXT.md` first.

### 4.1 Principles

1. **Safety by arbitration, not by timers.** Everything that decides "who may act" is a compare-and-set or a monotone comparison in the Factory's store. Timers choose the moment to supersede.
2. **Detection is split from replacement.** "Stop placing here" is fast and free. "Replace what runs here" is slow, per Role, and rate-limited.
3. **The Outpost never acts on its own memory of a Command.** A Command in its log is an offer. It becomes an effect only through a `Claim` the Factory grants after the Outpost has caught up.
4. **Late facts are recorded, not applied.** A stale report is true history (ADR 0007) and goes into the log with a `refused` mark; it changes no state.
5. **Heartbeats are not Events.** They are ephemeral link-session traffic; only transitions are durable (otherwise about 8,600 rows a day per Outpost at a 10 s cadence, for no traceability gain).

### 4.2 Identifiers

- `gen`: a per-`(issue, Role)` (per Project for the Coordinator) monotone integer, assigned by the Factory when it places a Worker. A Worker is `(issue, Role, gen)`. Resuming the same Worker for a new Job keeps its `gen`; a replacement takes `gen + 1`. This is a fencing token and a Chubby generation number.
- `command_id` with a per-Outpost `seq` (the cursor of command-delivery.md).
- `link_session`: a random id the Factory assigns per accepted connection, so a message from a dead connection is distinguishable.

### 4.3 The Factory's view of an Outpost

States: `Unseen` (Factory just started, or the Outpost never connected; carries the startup grace), `Live`, `Suspect { since }`, `Lost { since }`, `Returning { session }`.

| From | Input | To | Outputs (all in the one transaction that applies the step) |
|---|---|---|---|
| `Unseen` | `LinkUp` + `Hello` | `Returning` | send `Welcome` |
| `Unseen` | `Tick`, startup grace over, never connected | `Suspect` | Event `OutpostSuspected` |
| `Live` | `LinkDown`, or no heartbeat for `heartbeat_miss_limit` x interval | `Suspect` | Event `OutpostSuspected`; stop placing on it; open the Outpost Failure (`events.md`) |
| `Suspect` | `LinkUp` + `Hello` | `Returning` | send `Welcome` |
| `Suspect` | `Tick`: Worker `w` unreachable for `replace_after(role(w), dirty(w))` and the breaker allows | `Suspect` | `SupersedeWorker(w)` (4.4) |
| `Suspect` | `Tick`: unreachable for `lost_after`, or no Workers left | `Lost` | Event `OutpostLost`; supersede every remaining Worker |
| `Lost` | `LinkUp` + `Hello` | `Returning` | send `Welcome` |
| `Returning` | `Reconciled` | `Live` | Event `OutpostReturned`; resolve the Failure |
| `Returning` | `LinkDown` | `Suspect` (or `Lost` if past `lost_after`) | none |

`Suspect` and `Lost` differ only in that a Worker may be superseded earlier than `lost_after` when its own `replace_after` is shorter. `Tick` carries a monotonic instant from the shell; `step` reads no clock. A suspend of the Factory host is the same input as a Factory restart: `Unseen`, startup grace.

**Breaker.** The `SupersedeWorker` output is gated by two guards inside `step`: no supersession while at least `mass_loss_ratio` of the Outposts (and at least 3) are `Suspect` at once, because that signals the Factory or the relay (Kubernetes `--unhealthy-zone-threshold`); and at most `replace_rate` Outposts per minute. A suppressed supersession is retried at the next `Tick`.

**Corroboration (optional).** Forge polling (ADR 0008) already yields Events. A push or CI run on a Worker's branch since the Outpost went quiet is evidence the Worker lives; it can extend that Worker's `replace_after`. Inference; unverified against the `forge` port.

### 4.4 Supersession: one transaction

`SupersedeWorker(w)` is applied by one database transaction, which does all of the following or none:

1. `current_gen(issue, role) := gen + 1`; the old Worker is marked `superseded` and its slot released for placement (as `work.md` says).
2. Every Command of `(issue, role)` with `gen' <= gen` that is not terminal becomes `void(superseded)`. A claimed-and-granted start becomes a stop obligation: a new `StopStale(w)` Command is appended to the Outpost's log.
3. The Event `WorkerSuperseded(w, by: gen + 1, reason)` is appended (this is the "Factory records the supersession as an Event" of `events.md`).
4. A placement request for the new Worker, with `gen + 1`, enters the placement logic. Its start Command is a different Command on a different Outpost.

The Command is "voided in the same Factory transaction that supersedes", as the owner asked, and the voiding is also a record the Outpost will read.

### 4.5 Command validity and the claim

A Command that causes an external effect (start a Worker, run a mechanical Job, anything not safe to run twice) is valid exactly when all hold, evaluated at the Factory:

- it is not `void`, and not already `claimed` by another `link_session`;
- `command.gen == current_gen(issue, role)`;
- the target Outpost's state is `Live` or `Returning` with a completed catch-up for this `link_session`.

Steps:

1. The Command reaches the Outpost by cursor and is stored there as `received` (one transaction with the cursor, ADR 0007). Nothing starts.
2. The Outpost sends `Claim { command_id, gen }` (an irpc request on the live connection, client to Factory).
3. The Factory, in one transaction, re-checks the validity rule and answers `Granted`, `AlreadyGranted` (idempotent, for a retry or a crash after granting) or `Refused { reason: void | stale_gen | not_current }`, and marks the Command `claimed`. A concurrent `SupersedeWorker` and `Claim` serialise on the same rows: one wins.
4. On `Granted` the Outpost writes the intent Event and spawns the Agent. After a crash between grant and spawn it re-sends `Claim`, gets `AlreadyGranted`, probes the Host (command-delivery.md, "outside the log") and spawns only if nothing was started.
5. On `Refused` it records `CommandRefused` (with the reason) in its own store and does nothing else.

The Outpost also refuses locally, with no round trip, any Command whose `gen` is below a `gen` it already knows for that `(issue, Role)` (cheap, works offline, fencing at the receiver as Kleppmann describes). This is the pre-check; the claim is the authority, because the Outpost's knowledge lags.

Non-effectful and idempotent Commands (stop a Worker, close an Agent, ask for a report) need no claim, but still carry `gen`: a stale "ask for report" or "restart" is refused locally by the same comparison. Stopping a stale Worker is always safe, so `StopStale` never needs checking.

Why the claim rather than only the generation: with only a generation, a start Command read at wake-up is refused only if the Outpost has already learned of the supersession, which depends on reading the log in order *before* executing. The claim removes that ordering dependency, makes the check atomic with the void, and forces a fresh round trip after a suspend (3.1) instead of trusting a link the Outpost believes is alive. It costs one request before each start, small next to starting an Agent. Inference.

### 4.6 The Outpost on reconnect

States of the Outpost's link: `Down`, `Syncing`, `Synced`.

1. `Down` to `Syncing`: open the connection; send `Hello { known_cursor, event_cursor, known_gens, inventory }`, where `inventory` lists the Workers actually present on the Host (by probing, not from memory), with `(issue, Role, gen, dirty, last_push)`.
2. The Factory replies `Welcome { link_session, head }`, then streams, in order, every record after `known_cursor` up to `head`: Commands, void records, `WorkerSuperseded` Events, `StopStale`.
3. The Outpost applies them in order and in one transaction per record with its cursor (ADR 0007): voids mark received Commands `void`; a `WorkerSuperseded` for a Worker in its inventory marks it stale and triggers the stop.
4. For each inventory Worker the Factory also compares `gen` with `current_gen` and, if lower or unknown, sends `StopStale` (level-triggered, so it works even if a record was lost). The Outpost stops the Agent, keeps the Worktree contents as leftovers (`events.md`: "treated as leftovers"), records `WorkerStopped(stale)` and acknowledges.
5. Events the stale Worker produced while away are in the Outpost's log and arrive by the normal Event cursor. The Factory appends them with `refused: stale_gen` and its `step` ignores them: "recorded but not acted on".
6. `Synced` is reached when the Outpost has applied everything to `head` and acknowledged each `StopStale`. Only then does the Factory move the Outpost `Returning` to `Live`, and only then are Claims granted and placements made on it. Starts that arrive before `Synced` are held; none starts from the Outpost's memory.
7. The Outpost holds back any restored-Worker restart and any queued start until step 6, the Nomad `serversContactedCh` rule.

A Worker found on a returning Outpost whose `gen` is still current is simply kept: the false positive cost nothing (the Outpost was `Suspect` and no supersession fired).

### 4.7 Thresholds (all configurable; proposed starting values are inference)

| Setting | Meaning | Reference value | Proposed start |
|---|---|---|---|
| `quic_keep_alive` / `quic_max_idle` | link detection (iroh) | 5 s / 30 s | defaults; do not lower below 3x keep-alive |
| `heartbeat_interval`, `heartbeat_miss_limit` | application progress and inventory digest on the stream | Temporal: 0.8 x timeout; Nomad TTL 10-20 s | 10 s, 3 |
| `suspect_after` | stop placing new work on the Outpost | Kubernetes `Unknown` after 50 s | at link-down, or 45 s without heartbeat |
| `replace_after` per Role | supersede a Worker | Kubernetes 300 s toleration; Nomad edge `lost_after` hours | 5 min; longer per Role (a developer Worker with unpushed work) |
| `replace_after_dirty` | the same when the Worker reports `dirty` | Kubernetes `tolerationSeconds: 6000` example | 30 min; owner's call |
| `lost_after` | Outpost-wide upper bound | Nomad `lost_after` | longest `replace_after` |
| `startup_grace` | after a Factory start, before any Outpost is suspected | Kubernetes 1 m; Nomad 5 m | 2 min |
| `mass_loss_ratio`, `replace_rate` | the breaker | Kubernetes 0.55, 0.1 node/s | 0.5 with at least 3 Outposts; 2 Outposts/min |
| `start_deadline` | an unclaimed start Command is voided and re-placed | Temporal Schedule-To-Start (default infinity, so set it) | 2 min on the Factory clock |
| `claim_timeout` | Outpost waits for `Granted` | none | 10 s, then retry the claim |
| `freeze_after` (Outpost-side, optional) | pause or stop local Workers after a link loss this long | Nomad `stop_on_client_after` (off by default) | off; see 4.9 |

`replace_after` per Role goes with the other per-Role settings in the layering of `work.md`. `start_deadline` also answers the owner's first complaint directly: a start that nobody claimed within two minutes is voided and re-placed, without waiting for the Outpost to be declared lost. Because an unclaimed Command cannot cause an effect (the claim is the gate), voiding it is always safe.

### 4.8 False positives: two Workers, briefly

- Kubernetes and Nomad both accept the duplicate window and end it by killing one copy. Neither tries to avoid the window beyond the grace; Nomad offers `reconcile` to choose the survivor, and chooses the replacement outright if its job version is newer.
- For a one-owner laptop Outpost (inference): (a) the slow threshold is the protection, so a Worker reporting `dirty` or a recent local commit gets a longer `replace_after` (the Kubernetes "local state" reasoning); (b) have the Outpost push a checkpoint ref for a dirty Worker periodically (for example every few minutes, while linked to the Forge), so a replacement can start from it, not from the last branch push, and so unpushed work stops being lost on supersession. That changes "the replacement starts from the branch as pushed" in `events.md` and needs the owner's decision; (c) the winner is always the higher `gen`, with no Nomad-style `reconcile` setting at first. The old Worker's unpushed work is leftovers for the Coordinator, as `events.md` already says; (d) optional, Nomad's `keep_original` in effect: if the Outpost returns while the replacement's start Command is still unclaimed, void it and re-adopt the original Worker under `gen + 1`. This brings the cost of that false positive to zero but adds a transition to model; skip it at first.
- The cost to watch (inference): a false positive supersedes a Worker that was fine, and its Session continues in a new Worker on another Host from the Forge branch (`work.md`: Sessions are not migrated yet). Count `OutpostReturned` events that followed a supersession; if they exceed a few percent, raise `replace_after`.

### 4.9 What is and is not guaranteed

Guaranteed by construction, and checkable in the model:

- no stale Command is executed (claim, or local `gen` refusal);
- at most one *granted* start per `(issue, Role, gen)`;
- the Factory applies no state change from a superseded Worker;
- after `Synced`, no stale Worker is running on that Outpost.

Not guaranteed, because the effect is outside the Factory's database (inference):

- **A stale Agent process acting before it is stopped.** The window runs from supersession until the Outpost learns of it and stops the Agent. With the link down and the machine awake, the Agent may keep editing, committing and (if the Forge is reachable) pushing. Mitigations: the optional Outpost-side `freeze_after` (pause the Agent process, which keeps its state, then stop it on a supersession record; whether the terminal drivers can do this is unverified), and a rule that `replace_after >= freeze_after + margin` so the Factory does not replace what is still running. A suspended laptop cannot act, but on resume its timers may under-count (3.1), so `freeze_after` cannot be the only protection; the first action after any wake-up must be the `Hello`/`Welcome` round trip, and Worker pushes should wait for it.
- **Pushes to the Forge.** The Forge will not check our generation. A Git ref update is a compare-and-set against the old object id, and a non-force push by the second pusher is rejected if the histories diverged, but I did not confirm how each Forge reports this, and a stale Worker pushing first would make the replacement's push fail. Giving each Worker generation its own branch name is a possible fix that I have not evaluated. Unverified.

### 4.10 Invariants for the model checker (Quint, per ADR 0006)

State inputs the model must generate: `LinkDrop`, `LinkUp`, duplicate and reordered messages across `link_session`s, `Tick` with arbitrary and zero deltas (including a frozen Outpost clock), Outpost crash and restart, Factory restart (`Unseen`), a Command delivered at any moment relative to a supersession, and two Outposts.

Safety (must hold in every reachable state):

1. **One current Worker per issue and Role:** at most one Worker with `gen == current_gen(issue, role)` is `placed` in the Factory state.
2. **Generation monotone:** `current_gen(issue, role)` never decreases; no two Workers of one `(issue, role)` share a `gen`.
3. **Atomic supersession:** whenever `current_gen` is above a Command's `gen`, that Command is `void` or terminal. There is no state with the bump committed and the old Command still claimable.
4. **Claim once:** a Command is `Granted` to at most one `link_session`; `Granted` is never given for a `void` Command or a stale `gen`; `Refused` is stable (void is permanent).
5. **No stale effect:** every `Spawn(issue, role, gen)` on an Outpost is preceded by a `Granted` for it, issued when `gen == current_gen`. Equivalently: no `Spawn` with `gen < current_gen` at the moment of the Factory's grant.
6. **Stale facts are inert:** an input from a Worker with `gen < current_gen` leaves every field of the Factory state unchanged except its append-only log.
7. **Reconcile gate:** the Outpost is `Live` only after `Returning` and `Reconciled`; no Claim is granted and no placement is made on an Outpost in `Suspect`, `Lost` or `Returning`.
8. **Capacity:** the Workers physically present on a Host (placed Workers plus stale Workers not yet acknowledged stopped) never exceed its slots at a placement.
9. **Cursor discipline:** per Outpost, cursors are monotone and gap-free; applying a record twice equals applying it once (idempotence under duplicate delivery).
10. **Timers affect timing only:** with `Tick` deltas arbitrary (zero, huge, out of order within bounds), invariants 1 to 9 still hold. Only the false-positive and detection-latency metrics change. This is the property that makes the clock question moot for safety.
11. **Breaker:** `SupersedeWorker` never fires while the mass-loss guard holds, nor during the startup grace.

Liveness (under the fairness assumption that a link that stays up delivers):

12. An unclaimed Command of a `Live` Outpost is eventually `claimed`, `void` or past `start_deadline` and re-placed.
13. A superseded Worker on an Outpost that reconnects is eventually stopped and its refusal recorded.
14. An Outpost that stays unreachable past its `replace_after` is eventually replaced (when the breaker allows), and past `lost_after` is `Lost`.

The model cannot check the Host and Forge effects of 4.9; say so in the spec so the gap stays visible, as ruex's did for its credit bookkeeping (command-delivery.md, section 7).

## 5. Impact on existing documents (not edited here)

- `events.md` currently has one trigger ("stops connecting past the Outpost timeout") for starting replacements; the sketch needs two (suspect and replace) and a Role-level setting.
- `events.md` says the old Outpost "learns it when it reconciles"; the sketch adds that it may not start or restart anything before it has.
- `architecture.md` "Not decided yet": this research bears on "who is authoritative ... beyond supersession" and on whether commands are native calls: a `Claim` is a native irpc request inside a log-based delivery.
- `CONTEXT.md` would need terms for generation, claim and the Outpost's states (checked against the glossary's "Avoid" lists first).

## 6. What I could not verify

- Whether noq's and tokio's timers use a clock that stops during macOS suspend. I verified only that Rust's `Instant` on Apple targets uses `CLOCK_UPTIME_RAW` and that its docs leave suspend unspecified. No test on a laptop was run; the post-wake behaviour of a QUIC connection and of iroh path state is unmeasured.
- The Nomad client path that stops a `lost` allocation when its client returns. The docs say it will "restart"; I read `heartbeatstop.go`, `reconnecting_picker.go` and parts of `client.go`, not the full allocation-runner flow. Nomad docs were read from the `hashicorp/web-unified-docs` repository (v2.1.x), not from the published site.
- Kubernetes' exact kubelet behaviour on a returning node beyond what the docs state (the docs say the kubelet "kills the Pod"); I did not read kubelet code. The 300 s default toleration and the 50 s grace are from docs on 2026-11-21; I added them for "about 6 min" (inference).
- Temporal: what the service does with a heartbeat or completion from a timed-out attempt (rejects it or not) was not found in the pages read.
- ZooKeeper and etcd were read from their documentation repositories, not run. The Chubby text was extracted locally from the paper's PDF (Google-hosted copy); section numbers follow the paper.
- Other systems I looked for and did not use because I found no primary statement of numbers: GitHub Actions self-hosted runners (only issue threads and third-party articles), Buildkite agents (docs say an agent is "lost" when pings stop but give no interval in what I found). A phi-accrual or SWIM-style adaptive detector was not studied.
- Whether a terminal driver (Orca, herdr, Rex) can pause an Agent process tree without killing it, which the optional `freeze_after` needs.
- Whether Git ref updates on GitHub, GitLab and Forgejo reject a stale non-force push in a way an Outpost can distinguish from other failures, and whether a branch name per Worker generation is acceptable to the Forge adapters.
- Real detection times, false-positive rates and the right defaults for Outposts on laptops. The proposed values in 4.7 are reasoned from other systems' defaults and iroh's constants, not measured.
- The cost of the extra `Claim` round trip on a high-latency link and whether it should be folded into the command stream; not measured.
- Whether corroboration from Forge polling (4.3) is available at the needed latency through the `forge` port.

## 7. Sources

Local: `/Users/sergey/Projects/jidoka/CONTEXT.md`, `docs/events.md`, `docs/work.md`, `docs/architecture.md`, `docs/adr/0005` to `0008`, `docs/research/factory-outpost-transport.md`, `docs/research/command-delivery.md`.

Source code, read 2026-11-21: [iroh](https://github.com/n0-computer/iroh) (`iroh/src/socket.rs`, `iroh/src/endpoint/quic.rs`, `iroh/src/endpoint/connection.rs`), [noq](https://github.com/n0-computer/noq) (`noq-proto/src/config/transport.rs`, `noq-proto/src/connection/mod.rs`), [irpc](https://github.com/n0-computer/irpc), [iroh #4319](https://github.com/n0-computer/iroh/issues/4319), [iroh #4644](https://github.com/n0-computer/iroh/issues/4644), [Rust std `Instant`](https://github.com/rust-lang/rust/blob/master/library/std/src/time.rs) and [its Unix clock selection](https://github.com/rust-lang/rust/blob/master/library/std/src/sys/time/unix.rs), [Nomad](https://github.com/hashicorp/nomad) (`client/heartbeatstop.go`, `client/client.go`, `nomad/heartbeat.go`, `scheduler/reconciler/reconnecting_picker.go`), [client-go leader election](https://github.com/kubernetes/client-go/blob/master/tools/leaderelection/leaderelection.go), [etcd v3lock.proto](https://github.com/etcd-io/etcd/blob/main/server/etcdserver/api/v3lock/v3lockpb/v3lock.proto).

Documentation: Kubernetes ([nodes](https://kubernetes.io/docs/concepts/architecture/nodes/), [node status](https://kubernetes.io/docs/reference/node/node-status/), [leases](https://kubernetes.io/docs/concepts/architecture/leases/), [taints and tolerations](https://kubernetes.io/docs/concepts/scheduling-eviction/taint-and-toleration/), [kube-controller-manager](https://kubernetes.io/docs/reference/command-line-tools-reference/kube-controller-manager/), [kubelet config](https://kubernetes.io/docs/reference/config-api/kubelet-config.v1beta1/), [force delete StatefulSet pod](https://kubernetes.io/docs/tasks/run-application/force-delete-stateful-set-pod/), [node shutdown](https://kubernetes.io/docs/concepts/cluster-administration/node-shutdown/)); Nomad ([server](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/configuration/server.mdx), [disconnect](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v2.1.x/content/docs/job-specification/disconnect.mdx), [v1.7 group](https://github.com/hashicorp/web-unified-docs/blob/main/content/nomad/v1.7.x/content/docs/job-specification/group.mdx)); ZooKeeper ([sessions](https://github.com/apache/zookeeper/blob/master/zookeeper-website/app/pages/_docs/docs/_mdx/developer/programmers-guide/sessions.mdx)); etcd ([API](https://etcd.io/docs/v3.6/learning/api/), [why etcd](https://etcd.io/docs/v3.6/learning/why/), [API guarantees](https://etcd.io/docs/v3.6/learning/api_guarantees/)); Temporal ([detecting activity failures](https://docs.temporal.io/encyclopedia/detecting-activity-failures)).

Papers and essays: Burrows, [The Chubby lock service for loosely-coupled distributed systems](https://research.google.com/archive/chubby-osdi06.pdf) (OSDI 2006); Gray and Cheriton, [Leases: An Efficient Fault-Tolerant Mechanism for Distributed File Cache Consistency](https://web.stanford.edu/class/cs240/readings/leases.pdf) (SOSP 1989); Kleppmann, [How to do distributed locking](https://martin.kleppmann.com/2016/02/08/how-to-do-distributed-locking.html) (2016); n0, [irpc 1.0](https://www.iroh.computer/blog/irpc-1-0).
