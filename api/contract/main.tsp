import "@typespec/http";

using Http;

/**
 * The API of the web UI and of a Manager on another machine: the only HTTP the Factory serves. What each operation means is in `mdbook/`;
 * this file says what crosses.
 */
@service(#{ title: "Jidoka" })
namespace Jidoka.Api;

/** The Factory's id of an Outpost: its endpoint id as text. */
@minLength(1)
@maxLength(128)
scalar OutpostId extends string;

/** A position in a stream of records. */
scalar Seq extends int64;

/** That the Factory answers. */
model Health {
  status: "ok";
}

/** An Outpost registered with the Factory, and how far its Events are held. */
model Outpost {
  id: OutpostId;

  /** The sequence number of the last Event held without a gap; 0 before the first. */
  held: Seq;
}

/** A Command the Factory decided: the start of a Worker for an issue and Role. */
model CommandView {
  /** Its id, which is its place in the stream of Commands. */
  id: Seq;

  issue: string;
  role: string;
  worker: string;
}

/** A recorded change, as the Factory shows it. */
model EventView {
  seq: Seq;

  /** When it happened, in milliseconds since the epoch. */
  at: int64;

  kind: string;

  /** The details as JSON text. */
  body: string;
}

/** Whether the Factory is up. */
@route("/api/health")
@get
op health(): Health;

/** The Outposts registered with the Factory, for a Factory admin. */
@route("/api/outposts")
@get
op listOutposts(): Outpost[] | NotSignedIn | Forbidden;

/** The Commands decided, in order, for a Factory admin. */
@route("/api/commands")
@get
op listCommands(): CommandView[] | NotSignedIn | Forbidden;

/** The Events of an Outpost that the Factory holds, after a cursor, for a Factory admin. */
@route("/api/outposts/{id}/events")
@get
op listOutpostEvents(@path id: OutpostId, @query after?: Seq = 0): EventView[] | NotSignedIn | Forbidden | OutpostNotFound;

/** There is no such Outpost. */
@error
model OutpostNotFound {
  @statusCode _: 404;
  message: string;
}

/** A Message as the Factory shows it. */
model MessageView {
  id: Seq;

  /** `request`, `escalation`, `handoff`, `notice`, `reply`, `input` or `alert`. */
  kind: string;

  /** The Project it belongs to; none for an Outpost's. */
  project?: string;

  /** What it says. */
  body: string;

  /** The Message it is about. */
  refers?: Seq;

  /** The Failure an Alert is about. */
  failure?: Seq;

  /** Whether it awaits a reply. */
  open: boolean;

  /** Whether the caller has write Access to its Project. */
  canAct?: boolean;

  /** Who replied, `coordinator` or `person`, once someone did. */
  repliedBy?: string;

  /** The reply. */
  reply?: string;

  /** The branch head commit SHA a Handoff is bound to, if any. */
  headSha?: string;

  /** The merge request number when this is a Guarded-path Handoff. */
  guardedMergeRequest?: int64;

  /** Non-closing steering follow-up replies recorded on an Escalation or Handoff. */
  followUps?: string[];

  /** Whether the issue's Course has already completed since the Message was created. */
  stale?: boolean;
}

/** A Failure as the Factory shows it. */
model FailureView {
  id: Seq;

  /** The kind of fault. */
  kind: string;

  /** What it is a fault of: `host`, `outpost`, `forge`, `worker` or `coordinator`. */
  thing: string;

  /** The subject's name. */
  name: string;

  /** The Project that sees it, when only one does. */
  seenBy?: string;

  /** How many Events reported it. */
  events: int64;

  /** `open`, `cleared`, `replaced` or `closed`. */
  standing: string;
}

/** The issue and reason for a current merge Wait. */
model MergeWaitView {
  issue: string;
  reason: string;
}

/** What a person says in reply to a Message. */
model Reply {
  body: string;

  /** Branch head commit SHA to enforce head-bound decisions on Handoffs. */
  headSha?: string;
}

/** What a person says in a non-closing follow-up reply on an Escalation or Handoff. */
model FollowUp {
  body: string;
}

/** A non-closing follow-up reply recorded on an Escalation or Handoff. */
model FollowUpRecorded {
  id: Seq;
}

/** The Messages a reply closed, and the Reply it delivered to an Agent. */
model Replied {
  /** The Messages it closed, the one replied to first. */
  closed: Seq[];

  /** The Message delivered to the Agent that asked, when an Agent did. */
  delivered?: Seq;
}

/** The request names no signed-in User. */
@error
model NotSignedIn {
  @statusCode _: 401;
  message: string;
}

/** The signed-in User has not the Access that this needs. */
@error
model Forbidden {
  @statusCode _: 403;
  message: string;
}

/** There is no such Message. */
@error
model MessageNotFound {
  @statusCode _: 404;
  message: string;
}

/** The Message cannot be replied to by this: it awaits no reply, or it is not the User's to answer. */
@error
model MessageRefused {
  @statusCode _: 409;
  message: string;
}

/** IDs of tracked Projects whose human Inboxes the signed-in User may read. */
@route("/api/inbox/projects")
@get
op listInboxProjects(): string[] | NotSignedIn;

/** The current merge Waits in a Project, for a User with read Access to the Project. */
@route("/api/projects/{project}/merge-waits")
@get
op listMergeWaits(@path project: string): MergeWaitView[] | NotSignedIn | Forbidden;

/** The Messages of a Project's `human` or `coordinator` Inbox, after a cursor; for a User with read Access to the Project. */
@route("/api/projects/{project}/inboxes/{inbox}/messages")
@get
op listInbox(
  @path project: string,
  @path inbox: string,
  @query after?: Seq = 0,
  @query open?: boolean = false,
): MessageView[] | NotSignedIn | Forbidden;

/** The Messages of an Outpost's Inbox, after a cursor; for its owner and the Factory admins. */
@route("/api/outposts/{id}/inbox/messages")
@get
op listOutpostInbox(@path id: OutpostId, @query after?: Seq = 0): MessageView[] | NotSignedIn | Forbidden;

/** The Failures that a Project's Inboxes were told of, after a cursor; for a User with read Access to the Project. */
@route("/api/projects/{project}/failures")
@get
op listFailures(
  @path project: string,
  @query after?: Seq = 0,
  @query open?: boolean = true,
): FailureView[] | NotSignedIn | Forbidden;

/** A person replies to a Message: the first reply closes it. For a User with write Access to the Message's Project. */
@route("/api/messages/{id}/reply")
@post
op replyToMessage(@path id: Seq, @body reply: Reply): Replied | NotSignedIn | Forbidden | MessageNotFound | MessageRefused;

/** A person sends a non-closing follow-up reply on an open Escalation or Handoff to steer without closing it. For a User with write Access to the Message's Project. */
@route("/api/messages/{id}/follow-up")
@post
op followUpMessage(@path id: Seq, @body followUp: FollowUp): FollowUpRecorded | NotSignedIn | Forbidden | MessageNotFound | MessageRefused;

/** Whether the optional Step that a Message asks about runs. */
model StepDecision {
  run: boolean;
}

/** A person decides whether the optional Step that a Decision request, or the Escalation that passed it to them, asks about runs: the Pipeline goes on as they decide. For a User with write Access to the Message's Project. */
@route("/api/messages/{id}/decide")
@post
op decideStep(@path id: Seq, @body decision: StepDecision): Replied | NotSignedIn | Forbidden | MessageNotFound | MessageRefused;

/** An explicit Guarded-path decision for the head shown in the Handoff. */
model GuardedHandoffDecision {
  headSha: string;
  approve: boolean;
}

/** Approve or decline the Guarded-path Handoff for the current open merge request head. Requires write Access to the Project. */
@route("/api/messages/{id}/guarded-handoff-decision")
@post
op decideGuardedHandoff(@path id: Seq, @body decision: GuardedHandoffDecision): Replied | NotSignedIn | Forbidden | MessageNotFound | MessageRefused;

model InputResolved {
  @statusCode _: 204;
}

/** Resolve the Input shown in the human Inbox. Requires write Access to the Project. Newer comments in the thread still hold the merge. */
@route("/api/messages/{id}/resolve-input")
@post
op resolveInput(@path id: Seq): InputResolved | NotSignedIn | Forbidden | MessageNotFound | MessageRefused;

/** A Forge a person may sign in with, as the sign-in page lists it. */
model ForgeView {
  /** The name the Factory's configuration gives it. */
  name: string;

  /** `github`, `gitlab`, `forgejo` or `gitea`. */
  kind: string;
}

/** The signed-in User. */
model Me {
  id: Seq;

  /** The username of the Forge account they first signed in with. */
  username: string;

  /** The Forge of that account. */
  forge: string;

  /** Whether the deployment's configuration still names them a Factory admin. */
  factoryAdmin: boolean;
}

/** The browser goes to the Forge to sign in, with a cookie that holds the attempt. */
model SignInStarted {
  @statusCode _: 302;
  @header location: string;
  @header("set-cookie") setCookie: string;
}

/** The Forge's account is a User: the browser goes on to the Factory's page, signed in by a cookie. */
model SignedIn {
  @statusCode _: 302;
  @header location: string;
  @header("set-cookie") setCookie: string;
}

/** The sign-in is ended: the cookie is taken from the browser. */
model SignedOut {
  @statusCode _: 204;
  @header("set-cookie") setCookie: string;
}

/** There is no such Forge. */
@error
model ForgeNotFound {
  @statusCode _: 404;
  message: string;
}

/** The Forge's answer does not make the account a User: it is not invited, it has a passkey, or the attempt was not this browser's. */
@error
model SignInRefused {
  @statusCode _: 403;
  message: string;
}

/** The Forges that a person may sign in with. */
@route("/api/forges")
@get
op listForges(): ForgeView[];

/** The first sign-in begins: the browser is sent to the Forge's authorization page. */
@route("/api/sign-in/{forge}/start")
@get
op startSignIn(@path forge: string): SignInStarted | ForgeNotFound;

/** The Forge sends the browser back with a code: if its account is invited, or is a configured Factory admin, and has no passkey yet, it is signed in. */
@route("/api/sign-in/{forge}/callback")
@get
op finishSignIn(
  @path forge: string,
  @query state?: string,
  @query code?: string,
  @query error?: string,
): SignedIn | SignInRefused | ForgeNotFound;

/** The signed-in User ends their sign-in. */
@route("/api/sign-out")
@post
op signOut(): SignedOut | NotSignedIn;

/** The signed-in User. */
@route("/api/me")
@get
op whoAmI(): Me | NotSignedIn;

/** The relying party of a ceremony: the Factory, at the host of its origin. */
model PasskeyRelyingParty {
  name: string;
  id: string;
}

/** The User a passkey is made for, as `navigator.credentials.create` takes it. */
model PasskeyUser {
  /** An opaque handle, base64url. */
  id: string;
  name: string;
  displayName: string;
}

/** A kind of public key the Factory accepts. */
model PasskeyKeyKind {
  /** `public-key`. */
  type: string;

  /** The COSE algorithm: -7 is ES256, -257 is RS256. */
  alg: int64;
}

/** A credential that a ceremony names: one to leave out of a registration, or one that may answer a sign-in. */
model PasskeyCredentialRef {
  /** `public-key`. */
  type: string;

  /** The credential's id, base64url. */
  id: string;

  /** How the authenticator can be reached: `usb`, `nfc`, `ble`, `internal`, `hybrid`. */
  transports?: string[];
}

/** What kind of authenticator a registration asks for. */
model PasskeyAuthenticatorSelection {
  /** `platform` or `cross-platform`. */
  authenticatorAttachment?: string;

  /** `discouraged`, `preferred` or `required`. */
  residentKey?: string;

  requireResidentKey: boolean;

  /** `discouraged`, `preferred` or `required`. */
  userVerification: string;
}

/** The extensions that a registration asks the authenticator for. */
model PasskeyRegistrationExtensions {
  /** How well the credential is protected: `userVerificationOptional`, `userVerificationOptionalWithCredentialIDList` or `userVerificationRequired`. */
  credentialProtectionPolicy?: string;

  enforceCredentialProtectionPolicy?: boolean;
  uvm?: boolean;
  credProps?: boolean;
  minPinLength?: boolean;
  hmacCreateSecret?: boolean;
}

/** The options of `navigator.credentials.create`. Binary values are base64url. */
model PasskeyCreationOptions {
  rp: PasskeyRelyingParty;
  user: PasskeyUser;

  /** The challenge, base64url. */
  challenge: string;

  pubKeyCredParams: PasskeyKeyKind[];

  /** Milliseconds. */
  timeout?: int32;

  excludeCredentials?: PasskeyCredentialRef[];
  authenticatorSelection?: PasskeyAuthenticatorSelection;
  hints?: string[];

  /** `none`, `indirect` or `direct`. */
  attestation?: string;

  attestationFormats?: string[];
  extensions?: PasskeyRegistrationExtensions;
}

/** What a registration asks of the browser. */
model PasskeyCreation {
  publicKey: PasskeyCreationOptions;

  /** The cookie that names the ceremony. */
  @header("set-cookie") setCookie: string;
}

/** The input of the extension that makes the authenticator keep a secret for the credential. */
model PasskeyHmacInput {
  /** base64url. */
  output1: string;

  /** base64url. */
  output2?: string;
}

/** The extensions that a sign-in asks the authenticator for. */
model PasskeyAssertionExtensions {
  appid?: string;
  uvm?: boolean;
  hmacGetSecret?: PasskeyHmacInput;
}

/** The options of `navigator.credentials.get`. Binary values are base64url. */
model PasskeyRequestOptions {
  /** The challenge, base64url. */
  challenge: string;

  /** Milliseconds. */
  timeout?: int32;

  rpId: string;
  allowCredentials: PasskeyCredentialRef[];

  /** `discouraged`, `preferred` or `required`. */
  userVerification: string;

  hints?: string[];
  extensions?: PasskeyAssertionExtensions;
}

/** What a sign-in asks of the browser. */
model PasskeyRequest {
  publicKey: PasskeyRequestOptions;

  /** `conditional`, if the sign-in is offered in a form. */
  mediation?: string;

  /** The cookie that names the ceremony. */
  @header("set-cookie") setCookie: string;
}

/** What the authenticator made when it registered. Binary values are base64url. */
model PasskeyAttestation {
  attestationObject: string;
  clientDataJSON: string;
  transports?: string[];
}

/** What the extensions of a registration answered. */
model PasskeyRegistrationOutputs {
  appid?: boolean;
  credProps?: PasskeyCredProps;
  hmacSecret?: boolean;
  credProtect?: string;
  minPinLength?: int32;
}

/** Whether the credential is discoverable. */
model PasskeyCredProps {
  rk?: boolean;
}

/** The credential `navigator.credentials.create` made, as `PublicKeyCredential.toJSON()` says it. */
model PasskeyRegistration {
  id: string;

  /** base64url. */
  rawId: string;

  /** `public-key`. */
  type: string;

  response: PasskeyAttestation;
  clientExtensionResults?: PasskeyRegistrationOutputs;
}

/** What the authenticator said when it signed in. Binary values are base64url. */
model PasskeyAssertion {
  authenticatorData: string;
  clientDataJSON: string;
  signature: string;
  userHandle?: string;
}

/** What the extensions of a sign-in answered. */
model PasskeyAssertionOutputs {
  appid?: boolean;
}

/** The credential `navigator.credentials.get` made, as `PublicKeyCredential.toJSON()` says it. */
model PasskeySignIn {
  id: string;

  /** base64url. */
  rawId: string;

  /** `public-key`. */
  type: string;

  response: PasskeyAssertion;
  clientExtensionResults?: PasskeyAssertionOutputs;
}

/** The account whose passkey signs in. */
model PasskeyAccount {
  /** The name the Factory's configuration gives the Forge. */
  forge: string;

  /** The username of the account on it. */
  username: string;
}

/** The authenticator is registered for the signed-in User. */
model PasskeyRegistered {
  @statusCode _: 204;
}

/** The passkey is accepted: the browser is signed in, by a cookie. */
model PasskeySignedIn {
  @statusCode _: 204;
  @header("set-cookie") setCookie: string;
}

/** The ceremony is not completed: the account has no passkey, this browser did not begin it, it took too long, or the answer was not accepted. */
@error
model PasskeyRefused {
  @statusCode _: 403;
  message: string;
}

/** A signed-in User begins to register an authenticator. */
@route("/api/passkeys/register/start")
@post
op startPasskeyRegistration(): PasskeyCreation | NotSignedIn | PasskeyRefused;

/** The authenticator's answer: the passkey is the User's from then on, and the Forge sign-in is closed to them. */
@route("/api/passkeys/register/finish")
@post
op finishPasskeyRegistration(@body credential: PasskeyRegistration): PasskeyRegistered | NotSignedIn | PasskeyRefused;

/** A person begins to sign in with a passkey of the account they name. */
@route("/api/passkeys/sign-in/start")
@post
op startPasskeySignIn(@body account: PasskeyAccount): PasskeyRequest | PasskeyRefused;

/** The authenticator's answer: if it is a passkey of the account's User and it verifies, the browser is signed in. */
@route("/api/passkeys/sign-in/finish")
@post
op finishPasskeySignIn(@body credential: PasskeySignIn): PasskeySignedIn | PasskeyRefused;

/** What a Project's own layer of the configuration says of a Role: each setting absent unless the Project sets it. */
model RoleView {
  /** The section of the Brief that says what the Role does. */
  section?: string;

  /** The kind of Agent its Workers are: `claude-code`, `codex` or `pi`. */
  kind?: string;

  /** Whether Workers of the Role run under driver-enforced read-only restrictions. */
  readOnly?: boolean;

  /** How many minutes without an Event make a Worker of the Role silent, from 1 to a week. */
  silentAfter?: int32;

  /** How many minutes a Worker that asked for a decision waits for the answer before it can be silent, from 1 to a week. */
  wait?: int32;

  /** How many minutes after the fault of a Host new work of the Role is still placed on it, from 1 to a week. */
  fastAfter?: int32;

  /** How many minutes after the fault of a Host a Worker of the Role on it stays before another takes its place, from 1 to a week; not before `fastAfter`. */
  slowAfter?: int32;
}

/** Where an outcome of a Step leads. */
model PipelineRoute {
  /** The outcome a Worker marks the Step done with. */
  outcome: string;

  /** The Step it goes on to, which may be an earlier one; none ends the Pipeline. */
  next?: string;
}

/** A Step of a Pipeline: the Role that performs it and where each of its outcomes leads. */
model PipelineStep {
  /** The Step's name in its Pipeline. */
  name: string;

  /** The Role that performs it. */
  role: string;

  /** Whether the Project's Coordinator decides if it runs; it then has a `not_run` outcome. Not optional when left out. */
  optional?: boolean;

  /** Whether the Factory performs the merge Job without a Worker. */
  factoryMerge?: boolean;

  /** Where each outcome leads. */
  routes: PipelineRoute[];
}

/** A Pipeline as a layer holds it: its Steps, the first being where a Course begins. */
model PipelineBody {
  steps: PipelineStep[];
}

/** The names of the Pipelines a Project's own layer holds. */
model PipelineNames {
  names: string[];
}

/** The layer says nothing more: what it held is removed. */
model Removed {
  @statusCode _: 204;
}

/** There is no Pipeline of that name in the Project's layer. */
@error
model PipelineNotFound {
  @statusCode _: 404;
  message: string;
}

/** What was sent is not a setting or a Pipeline the Factory can use. */
@error
model ConfigRefused {
  @statusCode _: 422;
  message: string;
}

/** What the Project's own layer says of a Role; for a User with read Access to the Project. */
@route("/api/projects/{project}/roles/{role}")
@get
op readRole(@path project: string, @path role: string): RoleView | NotSignedIn | Forbidden;

/** The Project's own layer says this of the Role from now on, replacing what it said; for a User with admin Access to the Project. A body that says nothing removes what the layer said. */
@route("/api/projects/{project}/roles/{role}")
@put
op setRole(@path project: string, @path role: string, @body setting: RoleView): RoleView | NotSignedIn | Forbidden | ConfigRefused;

/** The names of the Pipelines the Project's own layer holds; for a User with read Access to the Project. */
@route("/api/projects/{project}/pipelines")
@get
op listPipelines(@path project: string): PipelineNames | NotSignedIn | Forbidden;

/** A Pipeline of the Project's own layer; for a User with read Access to the Project. */
@route("/api/projects/{project}/pipelines/{name}")
@get
op readPipeline(@path project: string, @path name: string): PipelineBody | NotSignedIn | Forbidden | PipelineNotFound;

/** The Project's own layer holds this Pipeline from now on, replacing one of the name; it must be a Pipeline. For a User with admin Access to the Project. */
@route("/api/projects/{project}/pipelines/{name}")
@put
op setPipeline(@path project: string, @path name: string, @body pipeline: PipelineBody): PipelineBody | NotSignedIn | Forbidden | ConfigRefused;

/** The Project's own layer holds no Pipeline of that name; for a User with admin Access to the Project. */
@route("/api/projects/{project}/pipelines/{name}")
@delete
op clearPipeline(@path project: string, @path name: string): Removed | NotSignedIn | Forbidden | PipelineNotFound;

/** What the Factory's global layer says of a Role: the default under every Project's own; for a Factory admin. */
@route("/api/global/roles/{role}")
@get
op readGlobalRole(@path role: string): RoleView | NotSignedIn | Forbidden;

/** The global layer says this of the Role from now on, replacing what it said; a body that says nothing removes what it said. For a Factory admin. */
@route("/api/global/roles/{role}")
@put
op setGlobalRole(@path role: string, @body setting: RoleView): RoleView | NotSignedIn | Forbidden | ConfigRefused;

/** The names of the Pipelines the global layer holds; for a Factory admin. */
@route("/api/global/pipelines")
@get
op listGlobalPipelines(): PipelineNames | NotSignedIn | Forbidden;

/** A Pipeline of the global layer; for a Factory admin. */
@route("/api/global/pipelines/{name}")
@get
op readGlobalPipeline(@path name: string): PipelineBody | NotSignedIn | Forbidden | PipelineNotFound;

/** The global layer holds this Pipeline from now on, replacing one of the name; it must be a Pipeline. For a Factory admin. */
@route("/api/global/pipelines/{name}")
@put
op setGlobalPipeline(@path name: string, @body pipeline: PipelineBody): PipelineBody | NotSignedIn | Forbidden | ConfigRefused;

/** The global layer holds no Pipeline of that name; for a Factory admin. */
@route("/api/global/pipelines/{name}")
@delete
op clearGlobalPipeline(@path name: string): Removed | NotSignedIn | Forbidden | PipelineNotFound;

/** The SSH endpoint and the host keys a Factory admin has confirmed for a Project. */
model ForgeSshSetting {
  url: string;
  hostKeys: string[];
}

/** A Project the Factory tracks. Its token is never shown, only the last four characters of it. */
model ProjectView {
  /** The Factory's id of the Project. */
  id: string;

  /** The kind of Forge: `forgejo`, `gitea`, `github` or `gitlab`. */
  forge: string;

  /** The address of the Forge's API. */
  url: string;

  /** The repository, `owner/name`; on GitLab the group path may have slashes. */
  repo: string;

  /** Whether the Factory closes an issue on the Forge when its Pipeline completes; the issue is labelled either way. */
  closeOnCompletion: boolean;

  /** The last four characters of the token, or nothing when the Project has none or it is too short to show any of. */
  tokenLastFour: string;

  forgeSsh?: ForgeSshSetting;
}

/** What a Project is told to be. */
model ProjectSetting {
  /** The kind of Forge: `forgejo`, `gitea`, `github` or `gitlab`. */
  forge: string;

  /** The address of the Forge's API: `https`, or `http` to this machine. */
  url: string;

  /** The repository, `owner/name`. */
  repo: string;

  /** Whether the Factory closes an issue on the Forge when its Pipeline completes. True when left out. */
  closeOnCompletion?: boolean;

  /** The token the Factory works on the repository with. It is kept sealed and never read back; left out, the token the Project has is kept. */
  token?: string;

  /** Confirm this SSH endpoint and these host keys. Omit to keep the current confirmation. */
  forgeSsh?: ForgeSshSetting;

  /** Withdraw the SSH confirmation and retire its Forge keys. Mutually exclusive with forgeSsh. */
  clearForgeSsh?: boolean;
}

/** The Projects the Factory tracks. */
model ProjectList {
  projects: ProjectView[];
}

/** There is no such Project. */
@error
model ProjectNotFound {
  @statusCode _: 404;
  message: string;
}

/** The Projects the Factory tracks; for a Factory admin. */
@route("/api/projects")
@get
op listProjects(): ProjectList | NotSignedIn | Forbidden;

/** A Project the Factory tracks; for a Factory admin. */
@route("/api/projects/{project}")
@get
op readProject(@path project: string): ProjectView | NotSignedIn | Forbidden | ProjectNotFound;

/** The Factory tracks the Project as this says from now on, replacing what it was told of it; for a Factory admin. */
@route("/api/projects/{project}")
@put
op setProject(@path project: string, @body setting: ProjectSetting): ProjectView | NotSignedIn | Forbidden | ConfigRefused;

/** The Factory tracks the Project no more, and forgets its token; for a Factory admin. */
@route("/api/projects/{project}")
@delete
op removeProject(@path project: string): Removed | NotSignedIn | Forbidden | ProjectNotFound | ConfigRefused;

/** A Forge a person may sign in with, as a Factory admin sees it. The secret of its application is never shown, only the last four characters. */
model SignInForgeView {
  /** The name the Factory gives it: the `forge` of an invitation and of an account. */
  name: string;

  /** The kind of Forge: `github`, `gitlab`, `forgejo` or `gitea`. */
  kind: string;

  /** Its address. */
  url: string;

  /** The API of a GitHub that is not github.com. */
  api?: string;

  /** The id of the OAuth application registered on the Forge for the Factory. */
  clientId: string;

  /** What the Forge says its ID tokens are issued by, when it is not its address. */
  issuer?: string;

  /** Whether the Forge takes a PKCE challenge. */
  pkce: boolean;

  /** The last four characters of the secret of the application, or nothing when it has none or it is too short to show any of. */
  secretLastFour: string;
}

/** What a Forge to sign in with is told to be. */
model SignInForgeSetting {
  /** The kind of Forge: `github`, `gitlab`, `forgejo` or `gitea`. */
  kind: string;

  /** Its address: `https`, or `http` to this machine. */
  url: string;

  /** The API of a GitHub that is not github.com: `https`. */
  api?: string;

  /** The id of the OAuth application registered on the Forge for the Factory. */
  clientId: string;

  /** What the Forge says its ID tokens are issued by, when it is not its address. */
  issuer?: string;

  /** Whether the Forge takes a PKCE challenge: all do but an Enterprise Server of GitHub. True when left out. */
  pkce?: boolean;

  /** The secret of the application. It is kept sealed and never read back; left out, the secret the Forge has is kept, and a new Forge needs one. */
  clientSecret?: string;
}

/** The Forges a person may sign in with. */
model SignInForgeList {
  forges: SignInForgeView[];
}

/** There is no such Forge to sign in with. */
@error
model SignInForgeNotFound {
  @statusCode _: 404;
  message: string;
}

/** The Forges a person may sign in with, as a Factory admin sees them. */
@route("/api/sign-in-forges")
@get
op listSignInForges(): SignInForgeList | NotSignedIn | Forbidden;

/** A Forge a person may sign in with; for a Factory admin. */
@route("/api/sign-in-forges/{name}")
@get
op readSignInForge(@path name: string): SignInForgeView | NotSignedIn | Forbidden | SignInForgeNotFound;

/** A person may sign in with the Forge as this says from now on, replacing what it was told of it; for a Factory admin. */
@route("/api/sign-in-forges/{name}")
@put
op setSignInForge(@path name: string, @body setting: SignInForgeSetting): SignInForgeView | NotSignedIn | Forbidden | ConfigRefused;

/** A person may sign in with the Forge no more, and its secret is forgotten; for a Factory admin. */
@route("/api/sign-in-forges/{name}")
@delete
op removeSignInForge(@path name: string): Removed | NotSignedIn | Forbidden | SignInForgeNotFound;

/** The approved mise tool and exact version for one kind of Agent on every Host. */
model AgentPin {
  agent: string;
  tool: string;
  version: string;
}

/** What the Factory is set to do. */
model FactorySettings {
  /** Seconds between two polls of the Forges, from 1 to a day. */
  pollSecs: int32;

  /** Replaces all Agent pins when supplied. Omit to keep them, or send an empty list to remove them all. */
  agentPins?: AgentPin[];
}

/** What the Factory is set to do; for a Factory admin. */
@route("/api/settings")
@get
op readSettings(): FactorySettings | NotSignedIn | Forbidden;

/** The Factory is set to do as this says from now on; for a Factory admin. */
@route("/api/settings")
@put
op setSettings(@body settings: FactorySettings): FactorySettings | NotSignedIn | Forbidden | ConfigRefused;

/** The Worker that took the place of the one a person replaced. */
model WorkerReplaced {
  /** The Factory's id of the new Worker. */
  worker: string;
}

/** The Role has no current Worker on the issue. */
@error
model WorkerNotFound {
  @statusCode _: 404;
  message: string;
}

/** A person replaces the current Worker of a Role on an issue, say one that is silent: the new Worker is current from then on, the old one is superseded, and its Failure of silence ends; for a User with write Access to the Project. Number 0 is the Project's Coordinator. */
@route("/api/projects/{project}/issues/{number}/roles/{role}/replace")
@post
op replaceWorker(@path project: string, @path number: Seq, @path role: string): WorkerReplaced | NotSignedIn | Forbidden | WorkerNotFound;

/** An authorization of a Manager that an Outpost asked for, which its owner has not answered. */
model ManagerRequestView {
  id: string;
  outpost: OutpostId;

  /** The Projects the Manager may act on. */
  projects: string[];

  /** How many minutes the authorization lasts from the approval. */
  minutes: int32;

  /** When it was asked, in milliseconds since the epoch. */
  created: Seq;
}

/** There is no such request awaiting an answer from this User: only the owner of the Outpost that asked answers it. */
@error
model ManagerRequestNotFound {
  @statusCode _: 404;
  message: string;
}

/** The authorization requests of Managers that await the answer of the signed-in User, for the Outposts that are theirs. */
@route("/api/manager-requests")
@get
op listManagerRequests(): ManagerRequestView[] | NotSignedIn;

/** The owner begins to approve a request: the browser is asked to touch one of the passkeys of the owner, for this request. */
@route("/api/manager-requests/{id}/approve/start")
@post
op startManagerApproval(@path id: string): PasskeyRequest | NotSignedIn | ManagerRequestNotFound | PasskeyRefused;

/** The authorization is approved: the Outpost that asked can take its token. */
model ManagerApproved {
  @statusCode _: 204;
}

/** The tap of the passkey: if it is the owner's, was asked for this request in this browser, and verifies, the request is approved. */
@route("/api/manager-requests/{id}/approve/finish")
@post
op finishManagerApproval(@path id: string, @body credential: PasskeySignIn): ManagerApproved | NotSignedIn | ManagerRequestNotFound | PasskeyRefused;

/** The request is refused: the Outpost that asked has no token. */
model ManagerDenied {
  @statusCode _: 204;
}

/** The owner refuses a request. */
@route("/api/manager-requests/{id}/deny")
@post
op denyManagerRequest(@path id: string): ManagerDenied | NotSignedIn | ManagerRequestNotFound;

/** An authorization of a Manager that the owner approved and that has neither run out nor been ended. */
model ManagerAuthorizationView {
  id: string;
  outpost: OutpostId;

  /** The Projects the Manager may act on. */
  projects: string[];

  /** When it runs out, in milliseconds since the epoch. */
  until: Seq;
}

/** The authorizations of Managers that the signed-in User approved for their own Outposts and that are still good. */
@route("/api/manager-authorizations")
@get
op listManagerAuthorizations(): ManagerAuthorizationView[] | NotSignedIn;

/** The authorization is ended: its token stands for no Manager from now on. */
model ManagerEnded {
  @statusCode _: 204;
}

/** The owner ends an authorization before its time. */
@route("/api/manager-authorizations/{id}/end")
@post
op endManagerAuthorization(@path id: string): ManagerEnded | NotSignedIn | ManagerRequestNotFound;

/** The Outpost is registered for the signed-in User, its owner: the Factory serves its endpoint id from then on. */
model OutpostRegistered {
  @statusCode _: 204;
}

/** The endpoint id is no endpoint id, or the Outpost is registered already: an endpoint id has one owner. */
@error
model OutpostRefused {
  @statusCode _: 409;
  message: string;
}

/** A person registers the Outpost they run by its endpoint id, which `jidoka-outpost run` says when it starts. */
@route("/api/outposts/{id}")
@put
op registerOutpost(@path id: OutpostId): OutpostRegistered | NotSignedIn | OutpostRefused;

/** The Outpost is no longer registered: the Factory serves it no more. */
model OutpostRemoved {
  @statusCode _: 204;
}

/** The owner of an Outpost, or a Factory admin, removes its registration. */
@route("/api/outposts/{id}")
@delete
op removeOutpost(@path id: OutpostId): OutpostRemoved | NotSignedIn | Forbidden | OutpostNotFound;

/** The Outpost's Event stream was reset to a fresh identity while keeping its prior Events as history. */
model OutpostReregistered {
  @statusCode _: 204;
}

/** A Factory admin re-registers an existing Outpost whose local database was lost, giving it a fresh Event stream identity. */
@route("/api/outposts/{id}/reregister")
@post
op reregisterOutpost(@path id: OutpostId): OutpostReregistered | NotSignedIn | Forbidden | OutpostNotFound;

/** A newly minted one-time Outpost enrolment code, shown once to its creator. */
model EnrolmentCreated {
  @statusCode _: 201;
  id: string;
  code: string;
  expiresAt: int64;
}

/** A pending Outpost enrolment code without its secret. */
model EnrolmentView {
  id: string;
  owner: string;
  createdAt: int64;
  expiresAt: int64;
}

/** Pending enrolment codes visible to the caller, plus last-hour refusal count for Factory admins. */
model EnrolmentList {
  enrolments: EnrolmentView[];
  refusedLastHour?: uint32;
}

/** No pending enrolment code of that id exists. */
@error
model EnrolmentNotFound {
  @statusCode _: 404;
}

/** The pending enrolment code was cancelled. */
model EnrolmentCancelled {
  @statusCode _: 204;
}

/** A signed-in User creates a short-lived, single-use enrolment code for a new Outpost. */
@route("/api/outpost-enrolments")
@post
op createEnrolment(): EnrolmentCreated | NotSignedIn;

/** Pending enrolment codes: a User sees their own, and a Factory admin sees all plus the hourly refused count. */
@route("/api/outpost-enrolments")
@get
op listEnrolments(): EnrolmentList | NotSignedIn;

/** The owner of a pending enrolment code, or a Factory admin, cancels it. */
@route("/api/outpost-enrolments/{id}")
@delete
op cancelEnrolment(@path id: string): EnrolmentCancelled | NotSignedIn | Forbidden | EnrolmentNotFound;

/** Optional body when triggering a Factory or Outpost self-update. */
model UpdateTriggerBody {
  targetVersion?: string;
}

/** A recorded Factory or Outpost self-update request and its current status. */
model UpdateRequestView {
  id: string;
  targetKind: string;
  targetId: string;
  requestedBy: string;
  requestedAt: int64;
  targetVersion?: string;
  status: string;
  fromVersion?: string;
  toVersion?: string;
  error?: string;
  updatedAt: int64;
}

/** Current Factory version, self-update capability, and any active update request. */
model FactoryUpdateInfo {
  version: string;
  buildSha?: string;
  updateConfigured: boolean;
  activeUpdate?: UpdateRequestView;
}

/** Latest advertised version and active update state of a registered Outpost. */
model OutpostVersionView {
  id: OutpostId;
  version?: string;
  buildSha?: string;
  reportedAt?: int64;
  activeUpdate?: UpdateRequestView;
}

/** Overview of Factory and Outpost versions and recent self-update requests. */
model UpdatesOverview {
  factory: FactoryUpdateInfo;
  outposts: OutpostVersionView[];
  recent: UpdateRequestView[];
}

/** A self-update request was refused (not configured or already in progress). */
@error
model UpdateRefused {
  @statusCode _: 409;
  message: string;
}

/** Factory version, Outpost versions, and recent self-update history (Factory admin only). */
@route("/api/updates")
@get
op getUpdates(): UpdatesOverview | NotSignedIn | Forbidden;

/** Trigger a self-update of the Factory itself (Factory admin only). */
@route("/api/updates/factory")
@post
op triggerFactoryUpdate(@body body?: UpdateTriggerBody): UpdateRequestView | NotSignedIn | Forbidden | UpdateRefused;

/** Queue a self-update for a registered Outpost (Factory admin only). */
@route("/api/updates/outposts/{id}")
@post
op triggerOutpostUpdate(@path id: OutpostId, @body body?: UpdateTriggerBody): UpdateRequestView | NotSignedIn | Forbidden | OutpostNotFound | UpdateRefused;
