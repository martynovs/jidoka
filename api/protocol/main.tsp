import "@typespec/http";

using Http;

/**
 * The link between the Factory and one Outpost, as the Outpost sees it: every operation is a call the Outpost makes to the
 * Factory over its registered iroh link, and the Factory has no call of its own to the Outpost ([ADR 0005], [ADR 0009]).
 * What a call means is in `mdbook/`; this file says only what crosses.
 *
 * This is the part the first slice needs, the Command lifecycle: read Commands by cursor, ask for a claim, report Events and
 * reconcile their cursor. The Outpost is identified by its endpoint id on the link, so no message names it.
 */
@service(#{ title: "Jidoka link" })
namespace Jidoka.Link;

/** A position in an Event stream or a Command stream: the sequence number of the last record read or held. 0 is before the first. */
scalar Cursor extends int64;

/** The id the Factory gave a Command when it decided it. */
@minLength(1)
@maxLength(64)
scalar CommandId extends string;

/** The id of a Worker, issued by the Factory when it records the Worker as current. */
@minLength(1)
@maxLength(64)
scalar WorkerId extends string;

/** The Factory's id of an issue (or of a merge request that has none). */
@minLength(1)
@maxLength(64)
scalar IssueId extends string;

/** The name of a Role as the Project's configuration spells it. */
@minLength(1)
@maxLength(64)
scalar RoleName extends string;

/** An Agent kind from the Factory's toolchain. */
@minLength(1)
@maxLength(32)
scalar AgentKind extends string;

/** Start the Agent of a Worker in a slot of a Host. */
model StartWorker {
  kind: "start_worker";
  worker: WorkerId;
  issue: IssueId;
  role: RoleName;
}

/**
 * Stop the Agent of a Worker that is still the current one and release its slot, which is claimed like any Command. A superseded
 * Worker's Agent is not stopped by a Command: its Commands are voided, and the Outpost learns of the supersession by `readSuperseded`.
 */
model StopWorker {
  kind: "stop_worker";
  worker: WorkerId;
}

/** What a Command tells the Outpost to do. */
union CommandBody {
  start_worker: StartWorker,
  stop_worker: StopWorker,
}

/** An instruction the Factory recorded when it decided it. The Outpost applies it only after the Factory grants a claim. */
model Command {
  id: CommandId;

  /** Its place in the stream of Commands for this Outpost, which is what a cursor counts. */
  seq: Cursor;

  body: CommandBody;
}

/** A stretch of the Command stream. */
model CommandPage {
  commands: Command[];

  /** Where to read on: the `seq` of the last Command in `commands`, or the `after` asked for when there is none. */
  next: Cursor;
}

/** The Factory grants the claim: the Outpost may apply the Command, once. Asking again for a granted claim grants it again. */
model ClaimGranted {
  command: Command;
}

/** Why the Factory refuses a claim. */
enum RefusalReason {
  /** The Command was voided, or no longer exists. */
  voided,

  /** The Command's Worker is no longer the current one for its issue and Role. */
  superseded,

  /** The Factory has no such Command for this Outpost. */
  not_found,

  /** The Project Worker cannot claim until this Outpost has a Host with room. */
  no_host,
}

/** The Factory refuses the claim. The Outpost applies nothing and retries if the Host is unavailable. */
@error
model ClaimRefused {
  @statusCode _: 409;
  reason: RefusalReason;
}

/** How a Worker's Agent ended. */
union ExitStatus {
  /** The program's exit code. */
  code: int32,

  /** The signal that ended it. */
  signal: string,
}

/** An Agent was started for a Command. */
model WorkerStarted {
  kind: "worker_started";
  worker: WorkerId;
  command: CommandId;
}

/** The Outpost could not start the Agent of a Worker it holds a granted Command for. It tries again, and says so once for each reason. */
model WorkerStartFailed {
  kind: "worker_start_failed";
  worker: WorkerId;
  reason: string;
}

/** An Agent ended. */
model WorkerExited {
  kind: "worker_exited";
  worker: WorkerId;
  status: ExitStatus;
}

/** The Outpost stopped the Agent of a superseded Worker, which it learned when it reconciled. */
model WorkerStopped {
  kind: "worker_stopped";
  worker: WorkerId;
}

/** The Outpost did not apply a grant, because it had recorded the Command's Worker as superseded. */
model GrantDropped {
  kind: "grant_dropped";
  worker: WorkerId;
  command: CommandId;
}

/** An Agent said, through the Outpost's MCP endpoint, that the work of its Step is done, with the outcome it named. */
model AgentDone {
  kind: "agent_done";
  worker: WorkerId;
  outcome: string;
  /** The commit explicitly named by the Agent. */
  head_sha?: string;
  /** The commit confirmed by the Outpost's push. */
  pushed_head_sha?: string;
  base_head?: string;
  findings_json?: string;
  answers_json?: string;
  post_merge_actions_json?: string;
  evidence_json?: string;
}

/** An Agent asked, through the Outpost's MCP endpoint, for a decision or for data it cannot go on without: a Decision request. */
model AgentAsked {
  kind: "agent_asked";
  worker: WorkerId;
  question: string;
}

/** The Agent of a Worker said in its terminal what it is doing: working, waiting or done. Only a change is reported. */
model WorkerStatus {
  kind: "worker_status";
  worker: WorkerId;
  state: string;

  /** What it said about it, cut to a bounded length: a change of it shows the Agent works. */
  message: string;
}

/**
 * The tokens one model call of an Agent consumed, as the Agent exported them to the Outpost over OpenTelemetry: the Factory can sum them per
 * Worker, and through its Job per issue, Role and Project. A call that was not exported is not an Event, and its Usage is unknown.
 */
model WorkerUsage {
  kind: "worker_usage";
  worker: WorkerId;

  /** The model that answered, as the Agent names it. */
  `model`: string;
  input_tokens: int64;
  output_tokens: int64;

  /** The tokens read from the prompt cache. */
  cache_read_tokens: int64;

  /** The tokens written to the prompt cache. */
  cache_creation_tokens: int64;
}

/** One of the Outpost's Hosts has a fault, as of the time of the Event: the Factory places no new work there past a Role's fast threshold. */
model HostFault {
  kind: "host_fault";
  host: string;
  reason: string;
}

/** One of the Outpost's Hosts has no fault. The Outpost says so when it looks at the Host first, and when its fault ends. */
model HostClear {
  kind: "host_clear";
  host: string;
}

/** A Worker started a `wrq` job via the Outpost proxy or wrapper: exempts the Worker from silence. */
model WrqStarted {
  kind: "wrq_started";
  worker: WorkerId;
  job_id?: string;
  job_name?: string;
}

/** A Worker's `wrq` job finished via the Outpost proxy or wrapper. */
model WrqFinished {
  kind: "wrq_finished";
  worker: WorkerId;
  job_id?: string;
  job_name?: string;
  outcome?: string;
}

/** An Outpost refused a Project's SSH host key while serving a Worker. */
model ForgeHostKeyMismatch {
  kind: "forge_host_key_mismatch";
  worker: WorkerId;
  reason: string;
}

/** A Worker operation verified the Project's configured Forge SSH identity. */
model ForgeHostKeyVerified {
  kind: "forge_host_key_verified";
  worker: WorkerId;
}

/** A tool installation or CLI verification on a Host. Only a Project tool names a Worker. */
model Provisioned {
  kind: "provisioned";
  host: string;
  worker?: string;
  /** Identifies retries of the same preparation, not a Run. */
  attempt?: string;
  /** Opaque identity of the prepared Worktree, never its path. */
  worktree?: string;
  agent: string;
  revision: int64;
  tool: string;
  version: string;
  file?: string;
  flag?: string;
  outcome: string;
  duration_ms: int64;
}

/** What happened. */
union EventBody {
  worker_started: WorkerStarted,
  worker_start_failed: WorkerStartFailed,
  worker_exited: WorkerExited,
  worker_stopped: WorkerStopped,
  grant_dropped: GrantDropped,
  agent_done: AgentDone,
  agent_asked: AgentAsked,
  worker_status: WorkerStatus,
  worker_usage: WorkerUsage,
  host_fault: HostFault,
  host_clear: HostClear,
  wrq_started: WrqStarted,
  wrq_finished: WrqFinished,
  forge_host_key_mismatch: ForgeHostKeyMismatch,
  forge_host_key_verified: ForgeHostKeyVerified,
  provisioned: Provisioned,
}

/** A recorded change the Outpost observed, with the time it happened on the Host. */
model Event {
  /** Its place in this Outpost's own Event stream, counted by the Outpost from 1. */
  seq: Cursor;

  /** When it happened on the Host. */
  at: utcDateTime;

  body: EventBody;
}

/** Events the Outpost sends, in order and each with its own `seq`, which is all the Factory needs to place the batch. */
model EventBatch {
  events: Event[];
}

/** How far the Factory holds this Outpost's Event stream without a gap. */
model Held {
  held: Cursor;

  /** Decision on the requested `agent_done` sequence: true if it advanced a Course, false if gone past without acceptance, absent if undecided or not requested. */
  done_accepted?: boolean;
}

/** Read up to `limit` Commands. Still-offered Project work may replay below the cursor after an Access change; `next` only advances the forward cursor. */
@route("/commands")
@get
op readCommands(@query after: Cursor, @query limit?: int32 = 100): CommandPage;

/** A Worker that a replacement made not current, with its place in the stream of supersessions for this Outpost. */
model Superseded {
  seq: Cursor;
  worker: WorkerId;
}

/** A stretch of the stream of supersessions. */
model SupersededPage {
  superseded: Superseded[];

  /** Where to read on: the `seq` of the last one in `superseded`, or the `after` asked for when there is none. */
  next: Cursor;
}

/** Read the supersessions after a cursor, as the Outpost does when it reconciles: it stops the Agent of each Worker named. */
@route("/superseded")
@get
op readSuperseded(@query after: Cursor, @query limit?: int32 = 100): SupersededPage;

/** Ask for the claim of a Command before applying it. */
// r[verify adr-0009]
@route("/commands/{id}/claim")
@post
op claim(@path id: CommandId): ClaimGranted | ClaimRefused;

/**
 * Send Events. The Factory keeps those that continue its stream and ignores those it already holds, and answers how far it holds
 * the stream, so a batch that is repeated, overlaps or starts after a gap does no harm: the Outpost sends again from `held + 1`.
 */
// r[verify adr-0007]
@route("/events")
@post
op reportEvents(@body batch: EventBatch): Held;

/** Ask how far the Factory holds this Outpost's Event stream and, optionally, for the decision on an exact submitted `agent_done` Event. */
@route("/events/held")
@get
op readHeld(@query done?: Cursor): Held;

/** Lightweight live Host pressure vitals reported by an Outpost alongside its Host slots. */
model HostVitals {
  avail_ram_mb?: uint64;
  free_disk_mb?: uint64;
  cpu_load_pct?: uint32;
}

/** A Host of an Outpost: the name the Outpost gives it, how many Workers it holds at once, and optional live vitals. */
model HostSlots {
  name: string;
  slots: uint32;
  vitals?: HostVitals;
}

/** A `(Host, Agent kind, model, Subscription)` capability advertised by an Outpost. */
model AdvertisedCapability {
  host: string;
  kind: AgentKind;
  `model`: string;
  subscription: string;
}

/** Real quota utilization report for a named Subscription, shared across all Hosts and compatible Agent kinds. */
model QuotaReport {
  subscription: string;
  utilization_pct: uint32;
  window: string;
  resets_at_ms?: int64;
  cooldown_until_ms?: int64;
  reported_at_ms: int64;
}

/** What an Outpost can run and where: the kinds of Agent it can run, the Hosts it has, its model capabilities and real Subscription quota reports. */
model Advertised {
  /** Factory revision whose Agent binaries have been verified on this Outpost. */
  pin_revision?: int64;
  /** An explicit program takes no Factory Agent capabilities. */
  explicit_program?: boolean;
  kinds: AgentKind[];

  /** The Hosts of the Outpost, as it says them on every pass; an Outpost that does not say keeps the Hosts it said before. */
  hosts?: HostSlots[];

  /** The `(Host, Agent kind, model, Subscription)` capabilities this Outpost can run. */
  capabilities?: AdvertisedCapability[];

  /** Real quota utilization reports observed by this Outpost for its Subscriptions. */
  quotas?: QuotaReport[];

  /** Running `jidoka-outpost` package version. */
  version?: string;

  /** Optional git commit SHA baked into this Outpost build. */
  build_sha?: string;
}

/**
 * Say which kinds of Agent this Outpost can run, as the Outpost does when it starts and on every pass. The Factory supports every kind in
 * its rules and sends an Outpost only the Workers of the kinds it advertises. It answers what it recorded.
 */
@route("/advertise")
@post
op advertise(@body advertised: Advertised): Advertised;

/** An exact version and its approved mise identifier. */
model AgentPin {
  agent: string;
  tool: string;
  version: string;
}

model AgentPins {
  revision: int64;
  pins: AgentPin[];
}

@route("/agent-pins")
@get
op readAgentPins(): AgentPins;

/** A single terminal preparation attempt for a claimed Command. */
model Preparation {
  worker: string;
  command: string;
  attempt: string;
  revision: int64;
  agent: string;
  /** begin, authorize, started or abandon. */
  action: string;
}

model PreparationDecision {
  allowed: boolean;
  host: string;
  /** Deadline for launch authorization, in epoch milliseconds. */
  deadline: int64;
}

@route("/prepare-worker")
@post
op prepareWorker(@body preparation: Preparation): PreparationDecision;

/** Where the work of an issue is kept on the Forge: the address to clone the Project's repository from, and the branch of the issue. */
model Repository {
  url: string;
  branch: string;

  /** Whether the Worker replaces one on another Host, and so starts from the branch as pushed, with a conversation of its own: its Worktree is made for it, beside any of the issue and Role that an earlier Worker left on this Host, which stays as it is. */
  fresh?: boolean;
}

/** What an Outpost needs to start the Agent of a Worker whose start it was granted: the kind of Agent, its Brief and the tools of its Role. */
model Brief {
  kind: AgentKind;

  /** The MCP tools the Agent is granted: the Factory decides them per Role, and the Outpost grants those it serves. */
  tools: string[];

  /** The Brief as text: the fixed sections the Factory supplies and the configured ones. */
  text: string;

  /** The Host of the Outpost that the Factory bound the Worker to, when the Outpost said its Hosts and the Worker was placed on one: its Agent works in the directory of that Host. */
  host?: string;

  /** The repository of the Worker's Project and the branch of its issue, when it works on an issue of a Project the Factory tracks: its Agent works in a checkout of it that outlives the Worker. */
  repository?: Repository;

  /** The chosen model identifier for the Worker's Agent, when configured or selected by Strategy. */
  `model`?: string;

  /** The chosen reasoning or thinking effort level for the Worker's Agent, when configured or selected by Strategy. */
  effort?: string;

  /** The chosen Subscription backing the Worker's model, when configured or selected by Strategy. */
  subscription?: string;

  /** Whether the Worker's Role runs under driver-enforced read-only restrictions (no shell, no writes). */
  readOnly?: boolean;

  /** Review the published commit without push or sync, and verify any reported head against the review checkout. */
  verifyHead?: boolean;
}

/** The Factory has no Worker of that id. */
@error
model BriefNotFound {
  @statusCode _: 404;
}

/** Ask for the Brief of a Worker, built when it is asked for from the Factory's state of the issue and its Course. */
@route("/workers/{id}/brief")
@get
op readBrief(@path id: WorkerId): Brief | BriefNotFound;

/** The confirmed SSH destination and known hosts for the Mirror of one Project. */
model MirrorRoute {
  sshUrl: string;
  knownHosts: string;
}

/** A Project's Mirror route is not configured or is not available to this Outpost. */
@error
model MirrorRouteUnavailable {
  @statusCode _: 404;
}

@route("/mirror-routes/{project}")
@get
op readMirrorRoute(@path project: string): MirrorRoute | MirrorRouteUnavailable;

model ForgeKeyOffer {
  publicKey: string;
}

/** The current route, and whether the offered Forge key was registered for it. */
model ForgeKeyStatus {
  route: MirrorRoute;
  ready: boolean;
}

// The Outpost offers only its public key. The Factory registers it through the Forge API.
// r[verify adr-0016]
@route("/mirror-routes/{project}/key")
@put
op offerForgeKey(@path project: string, @body offer: ForgeKeyOffer): ForgeKeyStatus | MirrorRouteUnavailable;

/** A Reply delivered to the Inbox of an Agent: the answer to a Decision request it sent. */
model ReplyView {
  /** Its number, which is what a cursor counts. */
  id: Cursor;

  /** What the answer says. */
  body: string;
}

/** A stretch of an Agent's Inbox. */
model ReplyPage {
  replies: ReplyView[];

  /** Where to read on: the `id` of the last Reply in `replies`, or the `after` asked for when there is none. */
  next: Cursor;
}

/** The Factory has no current Worker of that id. */
@error
model WorkerNotFound {
  @statusCode _: 404;
}

/** Read the Replies in the Inbox of the Agent of a Worker after a cursor, up to `limit`. Only the Worker now current for its Role on the issue has an Inbox. */
@route("/workers/{id}/replies")
@get
op readReplies(@path id: WorkerId, @query after: Cursor, @query limit?: int32 = 100): ReplyPage | WorkerNotFound;

/** A Decision request waiting in the Inbox of the Project's Coordinator. */
model RequestView {
  /** Its number, which is what a cursor counts. */
  id: Cursor;

  /** Who asked: the issue and Role of an Agent, or `factory` for the Factory or an Outpost. */
  from: string;

  /** What is asked. */
  body: string;
}

/** A stretch of the Decision requests that the Coordinator may answer: those no one has answered or passed to a person. */
model RequestPage {
  requests: RequestView[];

  /** Where to read on: the `id` of the last request in `requests`, or the `after` asked for when there is none. */
  next: Cursor;
}

/** What the Coordinator says in a reply, an escalation or a notice. */
model CoordinatorSays {
  body: string;
}

/** The Messages a reply closed, and the Reply delivered to the Agent that asked, if one did. */
model RequestAnswered {
  closed: Cursor[];
  delivered?: Cursor;
}

/** The Escalation that passes a request to the people. */
model RequestEscalated {
  id: Cursor;
}

/** The Notice sent to the people. */
model NoticeSent {
  id: Cursor;
}

/** The Factory has no current Coordinator Worker of that id. */
@error
model NotACoordinator {
  @statusCode _: 404;
}

/** The request is not there, or is not the Coordinator's to answer or escalate (it was, or is). */
@error
model RequestRefused {
  @statusCode _: 409;
}

/** Read the Decision requests that the Project's Coordinator may answer, after a cursor, up to `limit`. */
@route("/workers/{id}/requests")
@get
op readRequests(@path id: WorkerId, @query after: Cursor, @query limit?: int32 = 100): RequestPage | NotACoordinator;

/** The Coordinator answers a Decision request: the first reply closes it, and an Agent that asked finds the Reply in its Inbox. */
@route("/workers/{id}/requests/{message}/reply")
@post
op answerRequest(@path id: WorkerId, @path message: Cursor, @body says: CoordinatorSays): RequestAnswered | NotACoordinator | RequestRefused;

/** The Coordinator passes a Decision request it cannot resolve to the people, with the request attached. */
@route("/workers/{id}/requests/{message}/escalate")
@post
op escalateRequest(@path id: WorkerId, @path message: Cursor, @body says: CoordinatorSays): RequestEscalated | NotACoordinator | RequestRefused;

/** The Coordinator tells the people a decision that really matters: it awaits no reply. */
@route("/workers/{id}/notices")
@post
op sendNotice(@path id: WorkerId, @body says: CoordinatorSays): NoticeSent | NotACoordinator;

/** Whether the optional Step that a request is about runs. */
model CoordinatorDecides {
  run: boolean;
}

/** The Coordinator decides whether the optional Step that a Decision request of the Factory is about runs: the Course follows, and the request is closed. */
@route("/workers/{id}/requests/{message}/decide")
@post
op decideStep(@path id: WorkerId, @path message: Cursor, @body decides: CoordinatorDecides): RequestAnswered | NotACoordinator | RequestRefused;

/** What an Outpost asks for the Manager of its owner: the Projects it may act on and for how many minutes from the owner's approval. */
model ManagerAsk {
  projects: string[];
  minutes: int32;
}

/** The request is kept: its owner is shown it, and the Outpost asks for the token with this id. */
model ManagerAsked {
  id: string;
}

/** The request is not one the Factory takes: it names no Project, too many, or a time that is none or too long. */
@error
model ManagerAskRefused {
  @statusCode _: 409;
  message: string;
}

/** The Outpost asks for the authorization of the Manager of its owner, which the owner approves on the Factory's consent page with a passkey. */
@route("/manager/requests")
@post
op askForManager(@body ask: ManagerAsk): ManagerAsked | ManagerAskRefused;

/** The token of an approved request, given once: the Outpost relays it with every call of the Manager. It is good for the minutes the request asked, counted from the approval. */
model ManagerToken {
  token: string;
}

/** Why there is no token to take. */
enum ManagerTokenWait {
  /** The owner has not answered. */
  pending,

  /** The owner refused. */
  denied,

  /** There is none: it was taken, it has run out, or it is not this Outpost's request. */
  gone,
}

/** There is no token to take. */
@error
model ManagerTokenRefused {
  @statusCode _: 409;
  reason: ManagerTokenWait;
}

/** The Outpost that asked takes the token of its request, once, when the owner has approved it. */
@route("/manager/requests/{id}/token")
@post
op takeManagerToken(@path id: string): ManagerToken | ManagerTokenRefused;

/** What the Manager says, with the token that authorizes it. */
model ManagerSays {
  token: string;
  body: string;
  /** Branch head commit SHA to enforce head-bound decisions on Handoffs. */
  headSha?: string;
}

/** The token is none the Factory knows for this Outpost, or it has run out. */
@error
model ManagerRefused {
  @statusCode _: 403;
}

/** The Manager replies to a Message of one of the Projects it may act on, with the Access of the owner that approved it: the first reply closes it. */
@route("/manager/messages/{message}/reply")
@post
op managerReply(@path message: Cursor, @body says: ManagerSays): RequestAnswered | ManagerRefused | RequestRefused;

/** What the Manager asks to read from a Project's human Inbox, with its authorizing token. */
model ManagerInboxAsk {
  token: string;
  project: string;
  after?: Cursor;
  open?: boolean;
}

/** One Message in a Project's human Inbox, as shown to an authorized Manager. */
model ManagerInboxMessage {
  id: Cursor;
  kind: string;
  body: string;
  answered: boolean;
  headSha?: string;
  /** The merge request number when this is a Guarded-path Handoff. */
  guardedMergeRequest?: int64;
  followUps?: string[];
}

/** A page of Messages from a Project's human Inbox. */
model ManagerInboxPage {
  messages: ManagerInboxMessage[];
}

/** The Manager reads the human Inbox of a Project it may act on, with the Access of the owner that approved it. */
@route("/manager/inbox")
@post
op managerInbox(@body ask: ManagerInboxAsk): ManagerInboxPage | ManagerRefused | RequestRefused;

/** A Manager's decision on whether an optional Step runs, with its authorizing token. */
model ManagerDecides {
  token: string;
  run: boolean;
}

/** The Manager decides an optional-Step Message of one of the Projects it may act on. */
@route("/manager/messages/{message}/decide")
@post
op managerDecide(@path message: Cursor, @body decides: ManagerDecides): RequestAnswered | ManagerRefused | RequestRefused;

/** An explicit Guarded-path decision for the head shown in the Handoff, with the Manager's authorizing token. */
model ManagerGuardedHandoffDecision {
  token: string;
  headSha: string;
  approve: boolean;
}

/** A one-time enrolment code an unregistered Outpost presents to register its endpoint id under the code's owner. */
model EnrolRequest {
  code: string;
}

/** The Outpost's endpoint id was registered under the code's owner. */
model EnrolAnswer {
  outpost: string;
}

/** Why an enrolment redemption was refused. */
enum EnrolRefusal {
  invalid,
  expired,
  spent,
  cancelled,
  already_registered,
  rate_limited,
}

/** The Factory refused to redeem the enrolment code. */
@error
model EnrolRefused {
  @statusCode _: 409;
  reason: EnrolRefusal;
}

/** An unregistered Outpost redeems a one-time enrolment code to register its endpoint id under the code's owner. */
// r[verify adr-0019]
@route("/enrol")
@post
op enrol(@body request: EnrolRequest): EnrolAnswer | EnrolRefused;

/** A pending or in-progress self-update request queued for this Outpost. */
model PendingUpdate {
  id: string;
  status: string;
  target_version?: string;
}

/** Answer to an Outpost polling for a queued self-update. */
model UpdateCheck {
  pending?: PendingUpdate;
}

/** Progress or terminal status reported by an Outpost for a self-update request. */
model UpdateStatusReport {
  id: string;
  status: string;
  from_version?: string;
  to_version?: string;
  error?: string;
}

/** Acknowledgement that the Factory recorded the Outpost's self-update status. */
model UpdateAck {
  recorded: boolean;
}

/** Poll whether a Factory admin queued a self-update for this Outpost. */
@route("/update")
@get
op readPendingUpdate(): UpdateCheck;

/** Report progress, completion, or failure of a self-update for this Outpost. */
@route("/update/status")
@post
op reportUpdateStatus(@body report: UpdateStatusReport): UpdateAck;

// The generated irpc variants are ordered by operation id. Changing existing ids' positions requires a new Link ALPN.
/** Approve or decline a Guarded-path Handoff for the current open merge request head. */
@route("/manager/messages/{message}/guarded-handoff-decision")
@post
op writeGuardedHandoffDecision(@path message: Cursor, @body decides: ManagerGuardedHandoffDecision): RequestAnswered | ManagerRefused | RequestRefused;

/** The authorization of the Manager resolving an Input. */
model ManagerInputResolution {
  token: string;
}

model InputResolved {
  @statusCode _: 204;
}

/** Resolve the Input shown in the human Inbox. Newer comments in the thread still hold the merge. */
@route("/manager/inputs/{message}/resolve")
@post
op writeInputResolution(@path message: Cursor, @body resolution: ManagerInputResolution): InputResolved | ManagerRefused | RequestRefused;
