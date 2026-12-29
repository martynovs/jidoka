pub use jidoka_domain::command::{Claim, CommandId, Refusal, Status, WorkerId};
pub use jidoka_domain::failure::{Failure, FailureId, Resolution, Standing, Subject, Thing};
pub use jidoka_domain::message::{
    Inbox, Kind, Message, MessageId, Refusal as MessageRefusal, Replied, Replier, Sender, State,
};

use jidoka_auth::UserId;
use jidoka_domain::pipeline::{Course, Outcome, Pipeline, State as CourseState, StepName};

use crate::{AccessRefusal, Advertisement, AgentPin, AgentPins};
use crate::{
    Admins, Bound, CancelEnrolment, Directory, EnrolRefusal, Enrolment, Enrolments, Failures,
    Fleet, ForgeIdentity, ForgeKey, ForgeKeyReceipt, ForgeRow, ForgeSsh, HostRow, Manager,
    ManagerRequest, Managers, Messages, Pendings, People, ProjectRow, Registry, Sealed, Settings,
    SignIns,
};

/// The issue and Role that one record of Commands is for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    /// The Factory's id of the issue.
    pub issue: String,
    /// The name of the Role.
    pub role: String,
}

/// An issue of a Project on its Forge, as the Factory first sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The Factory's id of the Project.
    pub project: String,
    /// Its number on the Forge.
    pub number: u64,
    /// Its title.
    pub title: String,
}

/// A recorded Command, as an Outpost reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// The Command's id, which is also its place in the stream an Outpost reads by cursor.
    pub id: CommandId,
    /// The issue and Role it is for.
    pub key: Key,
    /// The Worker it starts.
    pub worker: WorkerId,
}

/// The Factory's answer to a claim, with the Command it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Whether the claim is granted, and for which Worker.
    pub claim: Claim,
    /// Where the Command stands after the claim: a refused claim of a voided Command says so.
    pub standing: Status,
    /// The Command claimed.
    pub command: Stored,
}

/// A recorded change: what, when, and the details as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Its place in its stream, counted from 1 without a gap.
    pub seq: u64,
    /// When it happened, in milliseconds since the epoch.
    pub at: i64,
    /// What happened.
    pub kind: String,
    /// The details, as JSON text.
    pub body: String,
}

/// How an issue's Course stands, as the store keeps it: the name of its Pipeline, the Pipeline as it was when the Course began (a layer
/// changing a Pipeline does not change the Courses already begun on it), where the Course stands and the visits so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CourseRow {
    /// The Pipeline's name.
    pub pipeline: String,
    /// The Pipeline the Course follows.
    pub definition: Pipeline,
    /// Where the Course stands.
    pub state: CourseState,
    /// The Steps marked done so far, with their outcomes.
    pub visits: Vec<(StepName, Outcome)>,
    /// Whether this Course was already stored when the Factory took over the merge Step.
    pub legacy: bool,
}

impl CourseRow {
    /// The row of a Course that follows a Pipeline of a name.
    #[must_use]
    pub fn of(pipeline: &str, definition: &Pipeline, course: &Course) -> Self {
        Self {
            pipeline: pipeline.to_owned(),
            definition: definition.clone(),
            state: course.state().clone(),
            visits: course.visits().to_vec(),
            legacy: false,
        }
    }

    /// The Course the row says.
    #[must_use]
    pub fn course(&self) -> Course {
        Course::restore(self.state.clone(), self.visits.clone())
    }
}

/// What one done changes: the Course, and the Worker of the Step it moves to, if that Step has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advance {
    /// The Factory's id of the issue.
    pub issue: String,
    /// The Course after the change.
    pub course: CourseRow,
    /// The Role and the new Worker of the next Step: made the current Worker of that Role on the issue, replacing the one before it.
    pub next: Option<(String, WorkerId)>,
    /// Whether the Course is over: every Worker that is current on the issue, of any Role, is closed, with an Event each, so that its Outpost
    /// stops its Agent when it reconciles.
    pub close: bool,
    /// The Decision request that the Course reaching an optional Step makes, written with it.
    pub decision: Option<Decision>,
}

/// A Decision request that the Factory sends the Project's Coordinator when a Course reaches an optional Step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The Project.
    pub project: String,
    /// The Step.
    pub step: String,
    /// What is asked.
    pub body: String,
}

/// A Worker that is the current one for its Role on an issue, and when the Factory last heard it work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    /// The Worker.
    pub worker: WorkerId,
    /// The issue and Role it is current for.
    pub key: Key,
    /// When an Event last showed it working, as the Factory noted it; none until it has been.
    pub heard: Option<i64>,
    /// Until when a Decision request it asked makes it not silent; none if it asked none.
    pub waiting_until: Option<i64>,
    /// A Wait for confirmed launch; unlike accepted done, this still occupies the Host's slot.
    pub preparation: Option<crate::PreparationWait>,
}

/// When an Outpost called the Factory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact {
    /// The last call.
    pub at: i64,
    /// The first call of the run it is in: the one after the last silence longer than the gap the calls were made with.
    pub since: i64,
}

/// One ordered Strategy candidate configured for a Role in a layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleCandidate {
    /// The Agent kind name (`claude-code`, `codex`, `pi`, `agy`, `opencode`, `freehand`).
    pub kind: String,
    /// The model identifier.
    pub model: String,
    /// Optional reasoning/thinking effort level.
    pub effort: Option<String>,
    /// Optional Subscription identifier constraint.
    pub subscription: Option<String>,
    /// Optional maximum Subscription utilization percentage (`1..=100`).
    pub max_utilization_pct: Option<u8>,
}

/// What a layer of the configuration says of a Role: the text of its Brief section, the kind of its Agent, its model/effort/Subscription
/// preferences, Strategy candidates, and how long its Workers may go unheard and wait for an answer, and how long after the fault of a Host
/// its work goes on there and stays, each absent unless set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleSetting {
    /// The section of the Brief that says what the Role does.
    pub section: Option<String>,
    /// The name of the kind of Agent the Role's Workers are.
    pub kind: Option<String>,
    /// Whether Workers of the Role run under driver-enforced read-only restrictions (no shell, no writes).
    pub read_only: Option<bool>,
    /// The model identifier for the Role's Workers.
    pub model: Option<String>,
    /// The reasoning or thinking effort level for the Role's Workers.
    pub effort: Option<String>,
    /// The preferred Subscription for the Role's Workers.
    pub subscription: Option<String>,
    /// Ordered Strategy candidates for adaptive placement across Agent kinds, models, and Subscriptions.
    pub candidates: Option<Vec<RoleCandidate>>,
    /// How many minutes without an Event make a Worker of the Role silent.
    pub silent_after: Option<u32>,
    /// How many minutes a Worker of the Role that asked for a decision waits for the answer before it can be silent.
    pub wait: Option<u32>,
    /// How many minutes after a fault of a Host new work of the Role is still placed on it.
    pub fast_after: Option<u32>,
    /// How many minutes after a fault of a Host a Worker of the Role on it stays before another takes its place.
    pub slow_after: Option<u32>,
}

/// The layer that holds the defaults for every Project.
pub const GLOBAL: &str = "global";

/// The layer of a Project's own settings in the database, which win over what its repository says.
#[must_use]
pub fn project_scope(project: &str) -> String {
    format!("project/{project}")
}

/// The layer, under the name of the Pipeline, that holds the Pipeline an issue's Course follows.
#[must_use]
pub fn course_scope(issue: &str) -> String {
    format!("course/{issue}")
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The rules refused the change.
    #[error("refused: {0:?}")]
    Refused(Refusal),
    /// The rules of Messages refused the change.
    #[error("refused: {0:?}")]
    Message(jidoka_domain::message::Refusal),
    /// The rules of Failures refused the change.
    #[error("refused: {0:?}")]
    Failure(jidoka_domain::failure::Refusal),
    /// The rules of Access refused the change.
    #[error("refused: {0:?}")]
    Access(jidoka_auth::Refusal),
    /// The User no longer has write or admin Access to the Project of the Guarded-path Handoff.
    #[error("write or admin Access to the Project is required")]
    GuardedAccess,
    /// The Manager has no current authorization to decide the Guarded-path Handoff.
    #[error("the Manager has no current authorization for this Project")]
    GuardedManager,
    /// The rules of sign-ins refused the change.
    #[error("refused: {0:?}")]
    SignIn(jidoka_auth::SignInRefusal),
    /// The rules of pending records refused the change.
    #[error("refused: {0:?}")]
    Pending(jidoka_auth::PendingRefusal),
    /// A batch of Events that is not one stretch of a stream, each Event one after the last.
    #[error("malformed: {0}")]
    Malformed(String),
    /// The Host no longer has room or does not take this Role's work.
    #[error("no eligible Host")]
    NoHost,
    /// A sign-in Forge name cannot identify accounts from another authority.
    #[error(
        "this sign-in Forge name is reserved; use a new name for a different identity endpoint or kind"
    )]
    ForgeAuthority,
    /// A Project id cannot reuse work from another repository.
    #[error("this Project id is reserved; use a new Project id for a different repository")]
    ProjectRepository,
    /// A Project cannot discard its Forge token while it still needs to revoke its keys.
    #[error(
        "clear the Project's SSH route and wait for its Forge keys to be revoked before removing it"
    )]
    ProjectForgeKeys,
    /// The issue's Forge Inputs were withdrawn or Project Access changed after this snapshot began.
    #[error("Forge Input snapshot predates a withdrawal or Project Access change")]
    StaleForgeInputSnapshot,
    /// The database failed.
    #[error("storage: {0}")]
    Storage(String),
}

/// The Agent selected by the Factory when an Outpost claims a Command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimTarget {
    /// The Agent kind selected on the claimed Host.
    pub kind: jidoka_domain::agent::AgentKind,
    /// The selected model, or the Agent's default.
    pub model: Option<String>,
    /// The selected effort, or the Agent's default.
    pub effort: Option<String>,
    /// The selected Subscription, if any.
    pub subscription: Option<String>,
}

/// The Factory's store.
pub trait Store: Send + Sync {
    /// Make `worker` the first current Worker of `key` and record its start, with an Event.
    ///
    /// # Errors
    /// [`Error::Refused`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn place(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error>;

    /// Replace the current Worker of `key`, void its unclaimed Commands and record the start, with an Event.
    /// The replacement inherits the old Worker's named Host unless it already has a placement.
    ///
    /// # Errors
    /// As [`Store::place`].
    fn supersede(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error>;

    /// Answer a claim from the Outpost. `None` when the Command is unknown or not routed to it.
    /// The granting Outpost is recorded with the Command, so it alone can retry an unbound claim.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn claim(&self, outpost: &str, id: CommandId, at: i64) -> Result<Option<Answer>, Error> {
        self.claim_for(outpost, id, None, None, false, at)
    }

    /// Whether this Outpost has Project Access to an offer still awaiting a claim,
    /// even if the offer's route changed after delivery.
    fn current_offered(&self, outpost: &str, id: CommandId) -> Result<bool, Error>;

    /// The claimed Agent selection, unaffected by later quota reports.
    fn claimed_target(&self, worker: &WorkerId) -> Result<Option<ClaimTarget>, Error>;

    /// Claim after resolving the Agent and any Host required by the Strategy.
    /// On a live Link no target means an explicit program. Recheck the advertisement
    /// inside the transaction, even before the first pin has been set.
    fn claim_for(
        &self,
        outpost: &str,
        id: CommandId,
        target: Option<&ClaimTarget>,
        host: Option<&str>,
        require_advertisement: bool,
        at: i64,
    ) -> Result<Option<Answer>, Error>;

    /// Register an issue that the Factory has no record of, and in the same transaction make `worker` the first current Worker of `role` on
    /// it, with an Event for each. `None` when the issue was registered before: nothing is written.
    ///
    /// # Errors
    /// [`Error::Refused`] when the rules refuse the placement, [`Error::Storage`] when the database fails.
    fn adopt_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: WorkerId,
        at: i64,
    ) -> Result<Option<CommandId>, Error>;

    /// The Commands after a cursor, in order, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn commands_after(&self, after: u64, limit: u32) -> Result<Vec<Stored>, Error>;

    /// The supersessions after a cursor, in order, up to `limit`, each with its place in that stream.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn superseded_after(&self, after: u64, limit: u32) -> Result<Vec<(u64, WorkerId)>, Error>;

    /// Keep the Events of an Outpost that continue its stream and ignore the rest; answers how far the stream is held.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn accept_events(&self, outpost: &str, events: &[Event]) -> Result<u64, Error>;

    /// How far an Outpost's stream is held without a gap.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn held(&self, outpost: &str) -> Result<u64, Error>;

    /// The Events of the Factory's own record after a cursor, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn events(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error>;

    /// The Events kept from an Outpost after a cursor, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn outpost_events(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Event>, Error>;

    /// Advance past the next pending done or its Worker's exit without deciding it or releasing
    /// the slot. Return false for another Event kind or a sequence other than the next one.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn defer_worker_event(&self, outpost: &str, seq: u64) -> Result<bool, Error>;

    /// Deferred done and exit Events, in stream order so a done is decided before its exit.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn deferred_worker_events(&self, outpost: &str) -> Result<Vec<Event>, Error>;

    /// Whether this exact done Event advanced a Course, or `None` while the Event is undecided.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn done_decision(&self, outpost: &str, seq: u64) -> Result<Option<bool>, Error>;

    /// How an issue's Course stands; `None` when it has none.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn course(&self, issue: &str) -> Result<Option<CourseRow>, Error>;

    /// Every Course that has not yet completed, ordered by issue id.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn active_courses(&self) -> Result<Vec<(String, CourseRow)>, Error>;

    /// The issue and Role a Worker was placed for, and whether it is the current Worker there; `None` for a Worker never placed.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn worker_standing(&self, worker: &WorkerId) -> Result<Option<(Key, bool)>, Error>;

    /// The Worker's bound Outpost or, absent a binding, the Outpost granted its start Command.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn worker_outpost(&self, worker: &WorkerId) -> Result<Option<String>, Error>;

    /// How far the Events of an Outpost have been looked at to move Courses: the place of the last one, 0 before any.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn driven(&self, outpost: &str) -> Result<u64, Error>;

    /// Make a layer of the configuration hold a Pipeline of a name, replacing what it held, as columns of its Steps and routes; `None` removes
    /// the Pipeline from the layer.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_pipeline(
        &self,
        scope: &str,
        name: &str,
        pipeline: Option<&Pipeline>,
    ) -> Result<(), Error>;

    /// The Pipeline of a name a layer holds; `None` when it holds none.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pipeline(&self, scope: &str, name: &str) -> Result<Option<Pipeline>, Error>;

    /// The names of the Pipelines a layer holds, sorted.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pipeline_names(&self, scope: &str) -> Result<Vec<String>, Error>;

    /// What a layer of the configuration says of a Role, replacing what it said; a setting with nothing set removes the layer's say.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_role_setting(&self, scope: &str, role: &str, setting: &RoleSetting)
    -> Result<(), Error>;

    /// What a layer of the configuration says of a Role; `None` when it says nothing.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn role_setting(&self, scope: &str, role: &str) -> Result<Option<RoleSetting>, Error>;

    /// The issue the Factory has recorded under its own id (`project#number`); `None` when it has none.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn issue(&self, id: &str) -> Result<Option<Issue>, Error>;

    /// Read all Factory pins and their revision together.
    fn agent_pins(&self) -> Result<AgentPins, Error>;

    /// Replace the pins and withdraw advertisements of obsolete revisions.
    fn set_agent_pins(&self, pins: &[AgentPin], at: i64) -> Result<(), Error>;

    /// Write Factory settings, any supplied pins and the settings Event together.
    fn change_settings(
        &self,
        settings: &Settings,
        pins: Option<&[AgentPin]>,
        body: &str,
        at: i64,
    ) -> Result<AgentPins, Error>;

    /// Publish this Outpost's advertisement atomically. False for an obsolete or invalid advertisement.
    fn advertise(&self, outpost: &str, advertisement: &Advertisement) -> Result<bool, Error>;

    /// Host names on which this Agent is currently available, in placement order.
    /// An empty Agent name selects only Hosts advertising an explicit program.
    fn available_hosts(&self, outpost: &str, agent: &str) -> Result<Vec<String>, Error>;

    /// Record which kinds of Agent an Outpost says it can run, replacing what it said before.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_kinds(&self, outpost: &str, kinds: &[String]) -> Result<(), Error>;

    /// The kinds of Agent an Outpost last said it can run, sorted; none until it says.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn kinds(&self, outpost: &str) -> Result<Vec<String>, Error>;

    /// Record a change of the configuration or of what the Factory holds that no other call records, as an Event of `kind` with `body` as
    /// JSON text.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_change(&self, kind: &str, body: &str, at: i64) -> Result<(), Error>;

    /// An Event showed the Worker working at `at`, and, when it asked for a decision, that it is waiting for the answer until `waiting_until`.
    /// What is noted is never moved back: the later of what was and what is.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn hear(&self, worker: &WorkerId, at: i64, waiting_until: Option<i64>) -> Result<(), Error>;

    /// Clear a Worker's wait for an answer and record it as heard at `at`, unless its done has already been accepted.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn unwait(&self, worker: &WorkerId, at: i64) -> Result<(), Error>;

    /// Advance the attempt under the same lock as claims, Host changes and pins. None denies it.
    /// Read the clock inside the transaction: waiting for the writer can cross the deadline.
    fn prepare_worker(
        &self,
        outpost: &str,
        request: &crate::Preparation<'_>,
        now: &dyn Fn() -> i64,
    ) -> Result<Option<crate::PreparationDecision>, Error>;

    /// Record each outstanding preparation timeout once without releasing its Wait.
    fn expire_preparations(&self, at: i64) -> Result<(), Error>;

    /// Every Worker that is the current one for a Role on an issue, in the order of issue and Role.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn current_workers(&self) -> Result<Vec<Current>, Error>;

    /// An Outpost called the Factory at `at`. A call more than `gap` after the one before it begins a new run of calls.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn touch_outpost(&self, outpost: &str, at: i64, gap: i64) -> Result<(), Error>;

    /// When an Outpost last called the Factory, and when its run of calls began; none if it never has.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn outpost_contact(&self, outpost: &str) -> Result<Option<Contact>, Error>;

    /// Consume the next stored Event or a deferred done without Findings, with the same cursor and Course checks
    /// as [`crate::Findings::advance_with_findings`]. Sequence zero writes an administrative
    /// change without moving the cursor.
    ///
    /// # Errors
    /// [`Error::Refused`] when the rules refuse the Worker, [`Error::Storage`] when the database fails.
    fn advance(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&Advance>,
        at: i64,
    ) -> Result<(), Error>;
}

/// A store of any engine, chosen when the Factory starts: it passes every call to the engine it holds.
pub struct Dynamic(Box<dyn Engine>);

/// What an engine is: a [`Store`] that also keeps the [`Messages`], the [`Failures`], the [`People`], the [`SignIns`], the [`Pendings`], the
/// [`Registry`], the [`Fleet`] and the [`Managers`].
trait Engine:
    Store
    + Messages
    + Failures
    + People
    + SignIns
    + Pendings
    + Registry
    + Fleet
    + Managers
    + Enrolments
    + crate::Quotas
    + crate::Intents
    + crate::Merges
    + crate::Findings
    + crate::Usage
    + crate::Updates
{
}

impl<T> Engine for T where
    T: Store
        + Messages
        + Failures
        + People
        + SignIns
        + Pendings
        + Registry
        + Fleet
        + Managers
        + Enrolments
        + crate::Quotas
        + crate::Intents
        + crate::Merges
        + crate::Findings
        + crate::Usage
        + crate::Updates
{
}

impl Dynamic {
    /// A store that is `engine`.
    #[must_use]
    pub fn new(
        engine: impl Store
        + Messages
        + Failures
        + People
        + SignIns
        + Pendings
        + Registry
        + Fleet
        + Managers
        + Enrolments
        + crate::Quotas
        + crate::Intents
        + crate::Merges
        + crate::Findings
        + crate::Usage
        + crate::Updates
        + 'static,
    ) -> Self {
        Self(Box::new(engine))
    }
}

impl crate::Updates for Dynamic {
    fn record_outpost_version(
        &self,
        outpost: &str,
        version: &str,
        build_sha: Option<&str>,
        at: i64,
    ) -> Result<(), Error> {
        self.0
            .record_outpost_version(outpost, version, build_sha, at)
    }

    fn outpost_versions(&self) -> Result<Vec<crate::OutpostVersionRow>, Error> {
        self.0.outpost_versions()
    }

    fn request_update(&self, req: &crate::NewUpdateRequest) -> Result<crate::UpdateQueued, Error> {
        self.0.request_update(req)
    }

    fn pending_update_for_outpost(
        &self,
        outpost: &str,
    ) -> Result<Option<crate::UpdateRequestRow>, Error> {
        self.0.pending_update_for_outpost(outpost)
    }

    fn pending_update_for_factory(&self) -> Result<Option<crate::UpdateRequestRow>, Error> {
        self.0.pending_update_for_factory()
    }

    fn mark_update_in_progress(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        from_version: Option<&str>,
        at: i64,
    ) -> Result<bool, Error> {
        self.0
            .mark_update_in_progress(id, target_kind, target_id, from_version, at)
    }

    fn complete_update(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        to_version: Option<&str>,
        at: i64,
    ) -> Result<bool, Error> {
        self.0
            .complete_update(id, target_kind, target_id, to_version, at)
    }

    fn fail_update(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        error: &str,
        at: i64,
    ) -> Result<bool, Error> {
        self.0.fail_update(id, target_kind, target_id, error, at)
    }

    fn list_updates(&self, limit: u32) -> Result<Vec<crate::UpdateRequestRow>, Error> {
        self.0.list_updates(limit)
    }
}

impl crate::Usage for Dynamic {
    fn record_usage(
        &self,
        outpost: &str,
        seq: u64,
        record: &jidoka_domain::usage::UsageRecord,
    ) -> Result<(), Error> {
        self.0.record_usage(outpost, seq, record)
    }

    fn usage_records(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<jidoka_domain::usage::UsageRecord>, Error> {
        self.0.usage_records(project, issue)
    }

    fn placed_workers(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<jidoka_domain::usage::WorkerMeta>, Error> {
        self.0.placed_workers(project, issue)
    }
}

impl Registry for Dynamic {
    fn projects(&self) -> Result<Vec<ProjectRow>, Error> {
        self.0.projects()
    }

    fn set_project(&self, project: &ProjectRow, token: Option<&Sealed>) -> Result<(), Error> {
        self.0.set_project(project, token)
    }

    fn project_ssh(&self, project: &str) -> Result<Option<ForgeSsh>, Error> {
        self.0.project_ssh(project)
    }

    fn project_ssh_for_outpost(
        &self,
        project: &str,
        outpost: &str,
        admins: &Admins,
    ) -> Result<Option<ForgeSsh>, Error> {
        self.0.project_ssh_for_outpost(project, outpost, admins)
    }

    fn set_project_with_ssh(
        &self,
        project: &ProjectRow,
        token: Option<&Sealed>,
        ssh: Option<&ForgeSsh>,
    ) -> Result<(), Error> {
        self.0.set_project_with_ssh(project, token, ssh)
    }

    fn forge_keys(&self, project: &str) -> Result<Vec<ForgeKey>, Error> {
        self.0.forge_keys(project)
    }

    fn offer_forge_key(
        &self,
        project: &str,
        outpost: &str,
        public_key: &str,
        admins: &Admins,
    ) -> Result<Option<ForgeKeyReceipt>, Error> {
        self.0.offer_forge_key(project, outpost, public_key, admins)
    }

    fn record_forge_key(&self, key: &ForgeKey, forge_id: u64) -> Result<(), Error> {
        self.0.record_forge_key(key, forge_id)
    }

    fn retire_forge_key(&self, key: &ForgeKey) -> Result<(), Error> {
        self.0.retire_forge_key(key)
    }

    fn forget_forge_key(&self, key: &ForgeKey) -> Result<(), Error> {
        self.0.forget_forge_key(key)
    }

    fn remove_project(&self, id: &str) -> Result<bool, Error> {
        self.0.remove_project(id)
    }

    fn sign_in_forges(&self) -> Result<Vec<ForgeRow>, Error> {
        self.0.sign_in_forges()
    }

    fn forge_identities(&self) -> Result<Vec<ForgeIdentity>, Error> {
        self.0.forge_identities()
    }

    fn has_sign_in_forge_history(&self) -> Result<bool, Error> {
        self.0.has_sign_in_forge_history()
    }

    fn set_sign_in_forge(&self, forge: &ForgeRow, secret: Option<&Sealed>) -> Result<(), Error> {
        self.0.set_sign_in_forge(forge, secret)
    }

    fn remove_sign_in_forge(&self, name: &str) -> Result<bool, Error> {
        self.0.remove_sign_in_forge(name)
    }

    fn settings(&self) -> Result<Settings, Error> {
        self.0.settings()
    }

    fn set_settings(&self, settings: &Settings) -> Result<(), Error> {
        self.0.set_settings(settings)
    }

    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error> {
        self.0.secret(name)
    }

    fn keep_secret(&self, name: &str, sealed: &Sealed) -> Result<bool, Error> {
        self.0.keep_secret(name, sealed)
    }

    fn rewrap_secrets(
        &self,
        current: &str,
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, jidoka_secrets::Error>,
    ) -> Result<usize, Error> {
        self.0.rewrap_secrets(current, rewrap)
    }
}

impl Pendings for Dynamic {
    fn keep_pending(
        &self,
        id: &jidoka_auth::PendingId,
        pending: &jidoka_auth::Pending,
    ) -> Result<(), Error> {
        self.0.keep_pending(id, pending)
    }

    fn take_pending(
        &self,
        id: &jidoka_auth::PendingId,
        kind: &str,
        at: i64,
    ) -> Result<Option<String>, Error> {
        self.0.take_pending(id, kind, at)
    }

    fn sweep_pendings(&self, at: i64) -> Result<usize, Error> {
        self.0.sweep_pendings(at)
    }
}

impl SignIns for Dynamic {
    fn sign_in(
        &self,
        id: &jidoka_auth::SignInId,
        user: jidoka_auth::UserId,
        method: jidoka_auth::Method,
        at: i64,
    ) -> Result<(), Error> {
        self.0.sign_in(id, user, method, at)
    }

    fn look_up_sign_in(
        &self,
        id: &jidoka_auth::SignInId,
        at: i64,
        life: jidoka_auth::Lifetime,
    ) -> Result<Option<jidoka_auth::UserId>, Error> {
        self.0.look_up_sign_in(id, at, life)
    }

    fn sign_out(&self, id: &jidoka_auth::SignInId, at: i64) -> Result<bool, Error> {
        self.0.sign_out(id, at)
    }

    fn sweep_sign_ins(&self, at: i64, life: jidoka_auth::Lifetime) -> Result<usize, Error> {
        self.0.sweep_sign_ins(at, life)
    }

    fn sign_ins_of(
        &self,
        user: jidoka_auth::UserId,
    ) -> Result<Vec<(jidoka_auth::SignInId, jidoka_auth::SignIn)>, Error> {
        self.0.sign_ins_of(user)
    }
}

impl People for Dynamic {
    fn directory(&self, admins: &Admins) -> Result<Directory, Error> {
        self.0.directory(admins)
    }

    fn change_directory(
        &self,
        admins: &Admins,
        at: i64,
        what: &str,
        change: &mut dyn FnMut(&mut Directory) -> Result<(), AccessRefusal>,
    ) -> Result<(), Error> {
        self.0.change_directory(admins, at, what, change)
    }

    fn register_passkey(
        &self,
        admins: &Admins,
        at: i64,
        user: UserId,
        credential: &[u8],
        record: &str,
    ) -> Result<(), Error> {
        self.0
            .register_passkey(admins, at, user, credential, record)
    }

    fn passkey_records(&self, user: UserId) -> Result<Vec<(Vec<u8>, String)>, Error> {
        self.0.passkey_records(user)
    }

    fn update_passkey_record(&self, credential: &[u8], record: &str) -> Result<(), Error> {
        self.0.update_passkey_record(credential, record)
    }
}

impl Failures for Dynamic {
    fn provisioning_failure(&self, outpost: &str, agent: &str) -> Result<Option<FailureId>, Error> {
        self.0.provisioning_failure(outpost, agent)
    }

    fn report_failure(
        &self,
        kind: &str,
        subject: &Subject,
        projects: &[String],
        body: &str,
        at: i64,
    ) -> Result<jidoka_domain::failure::Reported, Error> {
        self.0.report_failure(kind, subject, projects, body, at)
    }

    fn resolve_failure(&self, id: FailureId, how: Resolution, at: i64) -> Result<(), Error> {
        self.0.resolve_failure(id, how, at)
    }

    fn failure(&self, id: FailureId) -> Result<Option<Failure>, Error> {
        self.0.failure(id)
    }

    fn failures(
        &self,
        kind: Option<&str>,
        open_only: bool,
        after: FailureId,
        limit: u32,
    ) -> Result<Vec<(FailureId, Failure)>, Error> {
        self.0.failures(kind, open_only, after, limit)
    }

    fn project_failures(
        &self,
        project: &str,
        open_only: bool,
        after: FailureId,
        limit: u32,
    ) -> Result<Vec<(FailureId, Failure)>, Error> {
        self.0.project_failures(project, open_only, after, limit)
    }
}

impl Messages for Dynamic {
    fn send_request(
        &self,
        project: &str,
        from: Sender,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.0.send_request(project, from, body, at)
    }

    fn send_handoff(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error> {
        self.0.send_handoff(project, body, at)
    }

    fn send_handoff_for_head(
        &self,
        project: &str,
        head: &str,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.0.send_handoff_for_head(project, head, body, at)
    }

    fn record_checks_awaiting_approval(
        &self,
        project: &str,
        head: &str,
        checks: &[String],
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.0
            .record_checks_awaiting_approval(project, head, checks, body, at)
    }

    fn send_notice(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error> {
        self.0.send_notice(project, body, at)
    }

    fn send_input(
        &self,
        project: &str,
        inbox: Inbox,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.0.send_input(project, inbox, body, at)
    }

    fn send_reply(
        &self,
        project: &str,
        issue: &str,
        role: &str,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.0.send_reply(project, issue, role, body, at)
    }

    fn escalate(&self, id: MessageId, body: &str, at: i64) -> Result<MessageId, Error> {
        self.0.escalate(id, body, at)
    }

    fn follow_up(
        &self,
        id: MessageId,
        user: Option<jidoka_auth::UserId>,
        body: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.0.follow_up(id, user, body, at)
    }

    fn reply(
        &self,
        id: MessageId,
        by: Replier,
        user: Option<jidoka_auth::UserId>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error> {
        self.0.reply(id, by, user, body, at)
    }

    fn reply_for_head(
        &self,
        id: MessageId,
        by: Replier,
        user: Option<jidoka_auth::UserId>,
        current_head: Option<&str>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error> {
        self.0.reply_for_head(id, by, user, current_head, body, at)
    }

    fn decide(
        &self,
        id: MessageId,
        change: &Advance,
        by: Replier,
        user: Option<UserId>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error> {
        self.0.decide(id, change, by, user, body, at)
    }

    fn message(&self, id: MessageId) -> Result<Option<Message>, Error> {
        self.0.message(id)
    }

    fn message_extras(&self, id: MessageId) -> Result<crate::MessageExtras, Error> {
        self.0.message_extras(id)
    }

    fn inbox(
        &self,
        project: Option<&str>,
        inbox: &Inbox,
        awaiting_only: bool,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<(MessageId, Message)>, Error> {
        self.0.inbox(project, inbox, awaiting_only, after, limit)
    }
}

impl Store for Dynamic {
    fn place(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error> {
        self.0.place(key, worker, at)
    }

    fn supersede(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error> {
        self.0.supersede(key, worker, at)
    }

    fn claim_for(
        &self,
        outpost: &str,
        id: CommandId,
        target: Option<&ClaimTarget>,
        host: Option<&str>,
        require_advertisement: bool,
        at: i64,
    ) -> Result<Option<Answer>, Error> {
        self.0
            .claim_for(outpost, id, target, host, require_advertisement, at)
    }

    fn current_offered(&self, outpost: &str, id: CommandId) -> Result<bool, Error> {
        self.0.current_offered(outpost, id)
    }

    fn claimed_target(&self, worker: &WorkerId) -> Result<Option<ClaimTarget>, Error> {
        self.0.claimed_target(worker)
    }

    fn adopt_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: WorkerId,
        at: i64,
    ) -> Result<Option<CommandId>, Error> {
        self.0.adopt_issue(issue, role, worker, at)
    }

    fn commands_after(&self, after: u64, limit: u32) -> Result<Vec<Stored>, Error> {
        self.0.commands_after(after, limit)
    }

    fn superseded_after(&self, after: u64, limit: u32) -> Result<Vec<(u64, WorkerId)>, Error> {
        self.0.superseded_after(after, limit)
    }

    fn accept_events(&self, outpost: &str, events: &[Event]) -> Result<u64, Error> {
        self.0.accept_events(outpost, events)
    }

    fn held(&self, outpost: &str) -> Result<u64, Error> {
        self.0.held(outpost)
    }

    fn events(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        self.0.events(after, limit)
    }

    fn outpost_events(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        self.0.outpost_events(outpost, after, limit)
    }

    fn defer_worker_event(&self, outpost: &str, seq: u64) -> Result<bool, Error> {
        self.0.defer_worker_event(outpost, seq)
    }

    fn deferred_worker_events(&self, outpost: &str) -> Result<Vec<Event>, Error> {
        self.0.deferred_worker_events(outpost)
    }

    fn done_decision(&self, outpost: &str, seq: u64) -> Result<Option<bool>, Error> {
        self.0.done_decision(outpost, seq)
    }

    fn course(&self, issue: &str) -> Result<Option<CourseRow>, Error> {
        self.0.course(issue)
    }

    fn active_courses(&self) -> Result<Vec<(String, CourseRow)>, Error> {
        self.0.active_courses()
    }

    fn worker_standing(&self, worker: &WorkerId) -> Result<Option<(Key, bool)>, Error> {
        self.0.worker_standing(worker)
    }

    fn worker_outpost(&self, worker: &WorkerId) -> Result<Option<String>, Error> {
        self.0.worker_outpost(worker)
    }

    fn driven(&self, outpost: &str) -> Result<u64, Error> {
        self.0.driven(outpost)
    }

    fn set_pipeline(
        &self,
        scope: &str,
        name: &str,
        pipeline: Option<&Pipeline>,
    ) -> Result<(), Error> {
        self.0.set_pipeline(scope, name, pipeline)
    }

    fn pipeline(&self, scope: &str, name: &str) -> Result<Option<Pipeline>, Error> {
        self.0.pipeline(scope, name)
    }

    fn pipeline_names(&self, scope: &str) -> Result<Vec<String>, Error> {
        self.0.pipeline_names(scope)
    }

    fn set_role_setting(
        &self,
        scope: &str,
        role: &str,
        setting: &RoleSetting,
    ) -> Result<(), Error> {
        self.0.set_role_setting(scope, role, setting)
    }

    fn role_setting(&self, scope: &str, role: &str) -> Result<Option<RoleSetting>, Error> {
        self.0.role_setting(scope, role)
    }

    fn issue(&self, id: &str) -> Result<Option<Issue>, Error> {
        self.0.issue(id)
    }

    fn agent_pins(&self) -> Result<AgentPins, Error> {
        self.0.agent_pins()
    }

    fn set_agent_pins(&self, pins: &[AgentPin], at: i64) -> Result<(), Error> {
        self.0.set_agent_pins(pins, at)
    }

    fn change_settings(
        &self,
        settings: &Settings,
        pins: Option<&[AgentPin]>,
        body: &str,
        at: i64,
    ) -> Result<AgentPins, Error> {
        self.0.change_settings(settings, pins, body, at)
    }

    fn advertise(&self, outpost: &str, advertisement: &Advertisement) -> Result<bool, Error> {
        self.0.advertise(outpost, advertisement)
    }

    fn available_hosts(&self, outpost: &str, agent: &str) -> Result<Vec<String>, Error> {
        self.0.available_hosts(outpost, agent)
    }

    fn set_kinds(&self, outpost: &str, kinds: &[String]) -> Result<(), Error> {
        self.0.set_kinds(outpost, kinds)
    }

    fn kinds(&self, outpost: &str) -> Result<Vec<String>, Error> {
        self.0.kinds(outpost)
    }

    fn record_change(&self, kind: &str, body: &str, at: i64) -> Result<(), Error> {
        self.0.record_change(kind, body, at)
    }

    fn hear(&self, worker: &WorkerId, at: i64, waiting_until: Option<i64>) -> Result<(), Error> {
        self.0.hear(worker, at, waiting_until)
    }
    fn unwait(&self, worker: &WorkerId, at: i64) -> Result<(), Error> {
        self.0.unwait(worker, at)
    }

    fn prepare_worker(
        &self,
        outpost: &str,
        request: &crate::Preparation<'_>,
        now: &dyn Fn() -> i64,
    ) -> Result<Option<crate::PreparationDecision>, Error> {
        self.0.prepare_worker(outpost, request, now)
    }

    fn expire_preparations(&self, at: i64) -> Result<(), Error> {
        self.0.expire_preparations(at)
    }

    fn current_workers(&self) -> Result<Vec<Current>, Error> {
        self.0.current_workers()
    }

    fn touch_outpost(&self, outpost: &str, at: i64, gap: i64) -> Result<(), Error> {
        self.0.touch_outpost(outpost, at, gap)
    }

    fn outpost_contact(&self, outpost: &str) -> Result<Option<Contact>, Error> {
        self.0.outpost_contact(outpost)
    }

    fn advance(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&Advance>,
        at: i64,
    ) -> Result<(), Error> {
        self.0.advance(outpost, upto, change, at)
    }
}

impl Fleet for Dynamic {
    fn set_hosts(&self, outpost: &str, hosts: &[(String, u32)]) -> Result<(), Error> {
        self.0.set_hosts(outpost, hosts)
    }

    fn hosts(&self) -> Result<Vec<HostRow>, Error> {
        self.0.hosts()
    }

    fn set_hosts_with_vitals(
        &self,
        outpost: &str,
        hosts: &[(String, u32, Option<crate::HostVitals>)],
    ) -> Result<(), Error> {
        self.0.set_hosts_with_vitals(outpost, hosts)
    }

    fn set_fault(&self, outpost: &str, host: &str, since: Option<i64>) -> Result<bool, Error> {
        self.0.set_fault(outpost, host, since)
    }

    fn bind(&self, worker: &WorkerId, outpost: &str, host: &str) -> Result<(), Error> {
        self.0.bind(worker, outpost, host)
    }

    fn adopt_placed_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: &WorkerId,
        placement: crate::HostPlacement<'_>,
        at: i64,
    ) -> Result<Option<CommandId>, Error> {
        self.0
            .adopt_placed_issue(issue, role, worker, placement, at)
    }

    fn replace_on_host(
        &self,
        key: &Key,
        current: &WorkerId,
        worker: &WorkerId,
        placement: crate::HostPlacement<'_>,
        at: i64,
    ) -> Result<bool, Error> {
        self.0.replace_on_host(key, current, worker, placement, at)
    }

    fn refresh_worker(
        &self,
        key: &Key,
        current: &WorkerId,
        worker: &WorkerId,
        course: &CourseRow,
        placement: crate::OutpostPlacement<'_>,
        at: i64,
    ) -> Result<bool, Error> {
        self.0
            .refresh_worker(key, current, worker, course, placement, at)
    }

    fn bound(&self) -> Result<Vec<Bound>, Error> {
        self.0.bound()
    }

    fn commands_for(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Stored>, Error> {
        self.0.commands_for(outpost, after, limit)
    }

    fn pending_project_commands(
        &self,
        outpost: Option<&str>,
        after: u64,
        through: u64,
        limit: u32,
    ) -> Result<Vec<Stored>, Error> {
        self.0
            .pending_project_commands(outpost, after, through, limit)
    }

    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error> {
        self.0.routed_to(command)
    }
}

impl Managers for Dynamic {
    fn open_request(&self, request: &ManagerRequest) -> Result<(), Error> {
        self.0.open_request(request)
    }

    fn manager_request(&self, id: &str) -> Result<Option<ManagerRequest>, Error> {
        self.0.manager_request(id)
    }

    fn pending_requests(&self) -> Result<Vec<ManagerRequest>, Error> {
        self.0.pending_requests()
    }

    fn answer_request(&self, id: &str, by: Option<UserId>, at: i64) -> Result<bool, Error> {
        self.0.answer_request(id, by, at)
    }

    fn issue_token(&self, id: &str, outpost: &str, hash: &str, at: i64) -> Result<bool, Error> {
        self.0.issue_token(id, outpost, hash, at)
    }

    fn live_requests(&self, at: i64) -> Result<Vec<ManagerRequest>, Error> {
        self.0.live_requests(at)
    }

    fn end_request(&self, id: &str) -> Result<bool, Error> {
        self.0.end_request(id)
    }

    fn manager_of(&self, hash: &str, outpost: &str, at: i64) -> Result<Option<Manager>, Error> {
        self.0.manager_of(hash, outpost, at)
    }
}

impl Enrolments for Dynamic {
    fn create_enrolment(
        &self,
        id: &str,
        owner: UserId,
        code_hash: &[u8; 32],
        at: i64,
        expires_at: i64,
    ) -> Result<(), Error> {
        self.0
            .create_enrolment(id, owner, code_hash, at, expires_at)
    }

    fn list_enrolments(&self, owner: Option<UserId>, at: i64) -> Result<Vec<Enrolment>, Error> {
        self.0.list_enrolments(owner, at)
    }

    fn cancel_enrolment(
        &self,
        id: &str,
        actor: UserId,
        is_admin: bool,
        at: i64,
    ) -> Result<CancelEnrolment, Error> {
        self.0.cancel_enrolment(id, actor, is_admin, at)
    }

    fn redeem_enrolment(
        &self,
        admins: &Admins,
        outpost: &str,
        code_hash: &[u8; 32],
        at: i64,
    ) -> Result<Result<UserId, EnrolRefusal>, Error> {
        self.0.redeem_enrolment(admins, outpost, code_hash, at)
    }

    fn record_enrolment_refusal(&self, outpost: &str, reason: &str, at: i64) -> Result<(), Error> {
        self.0.record_enrolment_refusal(outpost, reason, at)
    }

    fn count_enrolment_refusals(&self, since: i64) -> Result<u32, Error> {
        self.0.count_enrolment_refusals(since)
    }

    fn reregister_outpost(&self, outpost: &str, at: i64) -> Result<u64, Error> {
        self.0.reregister_outpost(outpost, at)
    }
}

impl crate::Quotas for Dynamic {
    fn set_capabilities(
        &self,
        outpost: &str,
        capabilities: &[jidoka_domain::strategy::Capability],
    ) -> Result<(), Error> {
        self.0.set_capabilities(outpost, capabilities)
    }

    fn capabilities(&self) -> Result<Vec<jidoka_domain::strategy::Capability>, Error> {
        self.0.capabilities()
    }

    fn upsert_quotas(&self, reports: &[jidoka_domain::strategy::QuotaReport]) -> Result<(), Error> {
        self.0.upsert_quotas(reports)
    }

    fn quotas(
        &self,
    ) -> Result<
        std::collections::BTreeMap<
            jidoka_domain::strategy::SubscriptionId,
            jidoka_domain::strategy::QuotaReport,
        >,
        Error,
    > {
        self.0.quotas()
    }
}

impl crate::Intents for Dynamic {
    fn record_intent(&self, intent: &crate::ForgeIntent) -> Result<(), Error> {
        self.0.record_intent(intent)
    }

    fn intent_by_id(&self, id: &str) -> Result<Option<crate::ForgeIntent>, Error> {
        self.0.intent_by_id(id)
    }

    fn pending_intents(&self, project: &str) -> Result<Vec<crate::ForgeIntent>, Error> {
        self.0.pending_intents(project)
    }

    fn complete_intent(&self, id: &str, completed_at: i64) -> Result<(), Error> {
        self.0.complete_intent(id, completed_at)
    }
}

impl crate::Merges for Dynamic {
    fn try_lock_merge(&self, issue: &str) -> Result<Option<Box<dyn crate::MergeLock + '_>>, Error> {
        self.0.try_lock_merge(issue)
    }

    fn merge_progress(&self, issue: &str) -> Result<crate::MergeProgress, Error> {
        self.0.merge_progress(issue)
    }

    fn unfinished_merges(&self, project: &str) -> Result<Vec<String>, Error> {
        self.0.unfinished_merges(project)
    }

    fn merge_waits(&self, project: &str) -> Result<Vec<(String, String)>, Error> {
        self.0.merge_waits(project)
    }

    fn save_merge(
        &self,
        issue: &str,
        next: &crate::MergeProgress,
        effect: crate::MergeEffect<'_>,
        at: i64,
    ) -> Result<bool, Error> {
        self.0.save_merge(issue, next, effect, at)
    }

    fn ensure_check_handoff(
        &self,
        project: &str,
        number: u64,
        head: &str,
        check: &str,
        body: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.0
            .ensure_check_handoff(project, number, head, check, body, at)
    }

    fn retire_check_handoffs(
        &self,
        project: &str,
        number: u64,
        head: Option<&str>,
        awaiting: Option<&[String]>,
        at: i64,
    ) -> Result<(), Error> {
        self.0
            .retire_check_handoffs(project, number, head, awaiting, at)
    }

    fn ensure_merge_handoff(
        &self,
        issue: &str,
        subject: &str,
        body: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.0.ensure_merge_handoff(issue, subject, body, at)
    }

    fn has_merge_handoff(&self, issue: &str, subject: &str) -> Result<bool, Error> {
        self.0.has_merge_handoff(issue, subject)
    }

    fn ensure_guarded_handoff(
        &self,
        project: &str,
        issue: &str,
        number: u64,
        head: &str,
        paths: &[String],
        body: &str,
        at: i64,
    ) -> Result<crate::GuardedHandoff, Error> {
        self.0
            .ensure_guarded_handoff(project, issue, number, head, paths, body, at)
    }

    fn clear_guarded_handoff(
        &self,
        project: &str,
        number: u64,
        head: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.0.clear_guarded_handoff(project, number, head, at)
    }

    fn retire_guarded_heads(
        &self,
        project: &str,
        number: u64,
        current_head: Option<&str>,
        at: i64,
    ) -> Result<(), Error> {
        self.0
            .retire_guarded_heads(project, number, current_head, at)
    }

    fn guarded_handoff(&self, message: MessageId) -> Result<Option<crate::GuardedHandoff>, Error> {
        self.0.guarded_handoff(message)
    }

    fn decide_guarded_handoff_as(
        &self,
        message: MessageId,
        expected_head: &str,
        actor: &crate::GuardedActor,
        approve: bool,
        at: i64,
    ) -> Result<Replied, Error> {
        self.0
            .decide_guarded_handoff_as(message, expected_head, actor, approve, at)
    }

    fn forge_input_epoch(&self, issue: &str) -> Result<u64, Error> {
        self.0.forge_input_epoch(issue)
    }

    fn deliver_forge_input(
        &self,
        project: &str,
        issue: &str,
        source: &str,
        comment: &crate::ForgeInputComment,
        earlier: &[crate::ForgeInputComment],
        inboxes: &[Inbox],
        body: &str,
        at: i64,
        epoch: u64,
    ) -> Result<bool, Error> {
        self.0.deliver_forge_input(
            project, issue, source, comment, earlier, inboxes, body, at, epoch,
        )
    }

    fn forge_input_resolved(
        &self,
        issue: &str,
        source: &str,
        comment: &crate::ForgeInputComment,
    ) -> Result<bool, Error> {
        self.0.forge_input_resolved(issue, source, comment)
    }

    fn retire_missing_forge_inputs(
        &self,
        project: &str,
        issue: &str,
        prefix: &str,
        present: &std::collections::BTreeMap<String, std::collections::BTreeSet<u64>>,
        at: i64,
        epoch: u64,
    ) -> Result<(), Error> {
        self.0
            .retire_missing_forge_inputs(project, issue, prefix, present, at, epoch)
    }

    fn withdraw_forge_inputs(&self, project: &str, issue: &str, at: i64) -> Result<(), Error> {
        self.0.withdraw_forge_inputs(project, issue, at)
    }

    fn resolve_native_forge_input(
        &self,
        project: &str,
        issue: &str,
        source: &str,
        comments: &[u64],
        at: i64,
        epoch: u64,
    ) -> Result<(), Error> {
        self.0
            .resolve_native_forge_input(project, issue, source, comments, at, epoch)
    }

    fn resolve_forge_input(
        &self,
        message: MessageId,
        actor: &crate::GuardedActor,
        at: i64,
    ) -> Result<(), Error> {
        self.0.resolve_forge_input(message, actor, at)
    }
}

impl crate::Findings for Dynamic {
    fn record_finding(&self, finding: &crate::NewFinding, at: i64) -> Result<u64, Error> {
        self.0.record_finding(finding, at)
    }

    fn open_findings(
        &self,
        issue: &str,
        role: Option<&str>,
    ) -> Result<Vec<crate::StoredFinding>, Error> {
        self.0.open_findings(issue, role)
    }

    fn update_finding(
        &self,
        id: u64,
        status: jidoka_domain::finding::FindingStatus,
        bounce_count: u32,
        at: i64,
    ) -> Result<bool, Error> {
        self.0.update_finding(id, status, bounce_count, at)
    }

    fn close_non_blocking(&self, issue: &str, step: &str, at: i64) -> Result<usize, Error> {
        self.0.close_non_blocking(issue, step, at)
    }

    fn set_review_head(
        &self,
        issue: &str,
        role: &str,
        head: &str,
        base_head: Option<&str>,
        at: i64,
    ) -> Result<(), Error> {
        self.0.set_review_head(issue, role, head, base_head, at)
    }

    fn review_head(&self, issue: &str, role: &str) -> Result<Option<crate::ReviewHead>, Error> {
        self.0.review_head(issue, role)
    }

    fn accepted_head(
        &self,
        issue: &str,
        visit: usize,
    ) -> Result<Option<crate::AcceptedHead>, Error> {
        self.0.accepted_head(issue, visit)
    }

    fn record_post_merge_actions(
        &self,
        issue: &str,
        actions: &[jidoka_domain::finding::PostMergeAction],
        at: i64,
    ) -> Result<(), Error> {
        self.0.record_post_merge_actions(issue, actions, at)
    }

    fn post_merge_actions(
        &self,
        issue: &str,
    ) -> Result<Vec<jidoka_domain::finding::PostMergeAction>, Error> {
        self.0.post_merge_actions(issue)
    }

    fn advance_with_findings(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&Advance>,
        findings: Option<&crate::FindingsCommit>,
        placement: Option<crate::OutpostPlacement<'_>>,
        at: i64,
    ) -> Result<bool, Error> {
        self.0
            .advance_with_findings(outpost, upto, change, findings, placement, at)
    }
}
