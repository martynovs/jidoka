//! The layers of the configuration of a Role ([work](../../../docs/work.md#configuration-and-briefs)): what its Brief says it does and which
//! kind of Agent its Workers are. From the lowest layer to the highest: the default in the code, the Factory's global default in the
//! database, the Project's own file in its repository (`.jidoka/roles.toml`) and the Project's override in the database. Each setting is
//! the highest layer's that says anything: a layer need not say all of them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use jidoka_domain::agent::{AgentKind, default_kind};
use jidoka_domain::strategy::{
    Candidate, CandidateOrder, DEFAULT_MAX_UTILIZATION_PCT, SubscriptionId,
};
use jidoka_factory_store::{Error, GLOBAL, RoleCandidate, RoleSetting, Store, project_scope};

use crate::poll::TRIAGE;

/// The files of a Project's repository, as the Factory can read them.
pub trait Files: Send + Sync {
    /// The text of the file at `path` of the Project's repository: `None` when there is no such file, an error when it could not be read at
    /// all (the Forge did not answer), which is not the same thing.
    ///
    /// # Errors
    /// Why the Forge could not be asked.
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String>;

    /// The body text of issue `number` on `project`'s Forge, if available.
    fn issue_body(&self, _project: &str, _number: u64) -> Option<String> {
        None
    }
}

/// No repository can be read: the Factory knows none.
pub struct NoFiles;

impl Files for NoFiles {
    fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

/// What was read of each file of each Project, and when.
type Seen = BTreeMap<(String, String), (Instant, Option<String>)>;

/// Files read through other [`Files`] and remembered for a while: what is asked often is asked of the Forge once in that while. What the
/// Forge did not answer is not remembered, so it is asked again at once.
pub struct Remembered {
    files: Arc<dyn Files>,
    kept: Duration,
    seen: Mutex<Seen>,
}

impl Remembered {
    /// The files of `files`, each remembered for `kept`.
    #[must_use]
    pub fn new(files: Arc<dyn Files>, kept: Duration) -> Self {
        Self {
            files,
            kept,
            seen: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Files for Remembered {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        let key = (project.to_owned(), path.to_owned());
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, text)) = seen.get(&key)
            && at.elapsed() < self.kept
        {
            return Ok(text.clone());
        }
        drop(seen);
        let text = self.files.read(project, path)?;
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, (Instant::now(), text.clone()));
        Ok(text)
    }

    fn issue_body(&self, project: &str, number: u64) -> Option<String> {
        self.files.issue_body(project, number)
    }
}

/// Command paging and claims must not queue behind a Project's Forge. A missing or
/// expired answer withholds just that Project until a later pass observes the refresh.
pub(crate) struct PlacementFiles {
    files: Arc<dyn Files>,
    seen: Mutex<BTreeMap<(String, String), Refresh>>,
}

struct PlacementReader {
    files: Arc<PlacementFiles>,
    outpost: String,
}

#[derive(Default)]
struct Refresh {
    reading: bool,
    success: Option<(Instant, Option<String>)>,
    failure: Option<(Instant, String)>,
    readers: BTreeMap<String, Reader>,
}

enum Reader {
    Waiting,
    Ready,
    Using(Instant),
}

impl PlacementFiles {
    pub(crate) fn new(files: Arc<dyn Files>) -> Arc<Self> {
        Arc::new(Self {
            files,
            seen: Mutex::default(),
        })
    }

    pub(crate) fn reader(self: &Arc<Self>, outpost: &str) -> Arc<dyn Files> {
        Arc::new(PlacementReader {
            files: Arc::clone(self),
            outpost: outpost.to_owned(),
        })
    }
}

impl Files for PlacementReader {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        let key = (project.to_owned(), path.to_owned());
        let mut seen = self
            .files
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let lookup = seen.entry(key.clone()).or_default();
        if let Some(answer) = lookup.answer(&self.outpost, Instant::now()) {
            return answer;
        }
        if !lookup.reading {
            lookup.reading = true;
            let shared = Arc::clone(&self.files);
            tokio::task::spawn_blocking(move || {
                let answer =
                    read_file(&*shared.files, &key.0, &key.1).map_err(|why| why.to_string());
                let mut seen = shared.seen.lock().unwrap_or_else(PoisonError::into_inner);
                let lookup = seen.entry(key).or_default();
                lookup.publish(Instant::now(), answer);
            });
        }
        Err("waiting for Project configuration".to_owned())
    }
}

impl Refresh {
    fn publish(&mut self, now: Instant, answer: Result<Option<String>, String>) {
        self.reading = false;
        match answer {
            Ok(text) => {
                self.success = Some((now, text));
                self.failure = None;
            }
            Err(why) => {
                self.failure = Some((now, why));
                return;
            }
        }
        self.readers.retain(|_, reader| {
            if matches!(reader, Reader::Using(_)) {
                return false;
            }
            *reader = Reader::Ready;
            true
        });
    }

    fn answer(&mut self, outpost: &str, now: Instant) -> Option<Result<Option<String>, String>> {
        const KEPT: Duration = Duration::from_secs(5);
        if let Some((at, text)) = &self.success {
            // Every waiting Outpost gets its own chance to use a successful refresh,
            // including the claim immediately following a slow poll or reconnect.
            let reader = self.readers.get(outpost);
            let usable = match reader {
                Some(Reader::Using(first)) => now.duration_since(*first) < KEPT,
                Some(Reader::Ready) => true,
                _ => self.failure.is_none() && now.duration_since(*at) < KEPT,
            };
            if usable {
                if !matches!(reader, Some(Reader::Using(_))) {
                    self.readers.insert(outpost.to_owned(), Reader::Using(now));
                }
                return Some(Ok(text.clone()));
            }
        }
        if let Some((at, why)) = &self.failure
            && now.duration_since(*at) < KEPT
        {
            return Some(Err(why.clone()));
        }
        self.readers.insert(outpost.to_owned(), Reader::Waiting);
        None
    }
}

#[test]
fn a_slow_outpost_can_consume_a_completed_refresh_even_if_another_polled_first() {
    let now = Instant::now();
    let mut role = Refresh::default();
    assert_eq!(role.answer("capable", now), None);
    let answer = Ok(Some("[developer]".to_owned()));
    role.publish(now, answer.clone());
    assert_eq!(
        role.answer("other", now + Duration::from_secs(4)),
        Some(answer.clone())
    );
    let next_pass = now + Duration::from_secs(10);
    assert_eq!(role.answer("other", next_pass), None);
    role.publish(next_pass, Err("offline".to_owned()));
    assert_eq!(
        role.answer("other", next_pass),
        Some(Err("offline".to_owned()))
    );
    assert_eq!(role.answer("capable", next_pass), Some(answer.clone()));
    assert_eq!(
        role.answer("capable", next_pass + Duration::from_secs(1)),
        Some(answer)
    );
    assert_eq!(
        role.answer("capable", next_pass + Duration::from_secs(10)),
        None
    );
    let later = next_pass + Duration::from_secs(10);
    assert_eq!(role.answer("capable", later), None);
    assert_eq!(role.answer("other", later), None);
    role.publish(later, Ok(None));
    assert_eq!(role.answer("other", later), Some(Ok(None)));
}

/// The longest file of a repository that says anything: a longer one is read as no file, so that a repository cannot make the Factory chew on
/// what it likes.
pub const MAX_FILE: usize = 256 * 1024;

/// Why the layers of a configuration could not be laid over each other.
#[derive(Debug)]
pub enum LayerError {
    /// The store failed.
    Store(Error),
    /// A file of a repository could not be read, as opposed to there being none: what it says is not known, and a layer below must not
    /// answer in its place.
    Files(String),
}

impl std::fmt::Display for LayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::Files(why) => write!(f, "a file of the repository could not be read: {why}"),
        }
    }
}

impl From<Error> for LayerError {
    fn from(error: Error) -> Self {
        Self::Store(error)
    }
}

impl From<LayerError> for Error {
    fn from(error: LayerError) -> Self {
        match error {
            LayerError::Store(error) => error,
            other @ LayerError::Files(_) => Self::Storage(other.to_string()),
        }
    }
}

/// A file of a Project's repository, the text of it that counts: nothing when there is none or it is too long.
///
/// # Errors
/// [`LayerError::Files`] when it could not be read.
pub fn read_file(
    files: &dyn Files,
    project: &str,
    path: &str,
) -> Result<Option<String>, LayerError> {
    Ok(files
        .read(project, path)
        .map_err(LayerError::Files)?
        .filter(|text| text.len() <= MAX_FILE))
}

/// Report settings syntax errors without copying repository text into the Inbox or logs.
pub(crate) fn parse_table(text: &str, path: &str) -> Result<toml::Table, String> {
    toml::from_str(text).map_err(|error: toml::de::Error| {
        use std::fmt::Write as _;
        let mut message = format!("{path}: invalid TOML");
        if let Some(span) = error.span() {
            let _written = write!(message, " at byte {}", span.start);
        }
        message
    })
}

/// Where a Project's repository says how its Roles are configured: a TOML table by Role, each with optional `section`, `kind`, `read_only`,
/// `model`, `effort`, `subscription`, `candidates`, `rotation`, `silent_after`, `wait`, `fast_after` and `slow_after`.
pub const ROLES_FILE: &str = ".jidoka/roles.toml";

/// What a Role is, once the layers are laid over each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The section of the Brief that says what the Role does.
    pub section: String,
    /// The kind of Agent its Workers are.
    pub kind: AgentKind,
    /// Whether Workers of the Role run under driver-enforced read-only restrictions.
    pub read_only: bool,
    /// The configured model identifier, if any.
    pub model: Option<String>,
    /// The configured reasoning or thinking effort level, if any.
    pub effort: Option<String>,
    /// The configured Subscription, if any.
    pub subscription: Option<String>,
    /// Ordered Strategy candidates for demand/quota-adaptive placement across Agent kinds, models, and Subscriptions.
    pub candidates: Vec<Candidate>,
    /// How Strategy candidates are ordered (fixed order or rotated per issue).
    pub rotation: CandidateOrder,
    /// How long, in milliseconds, a Worker of the Role may go unheard before it is silent.
    pub silent_after: i64,
    /// How long, in milliseconds, a Worker of the Role that asked for a decision waits for the answer before it can be silent.
    pub wait: i64,
    /// How long, in milliseconds, after the fault of a Host new work of the Role is still placed on it.
    pub fast_after: i64,
    /// How long, in milliseconds, after the fault of a Host a Worker of the Role on it stays: never less than `fast_after`.
    pub slow_after: i64,
}

/// The Project an issue is of, by the Factory's id of the issue (`project#number`).
#[must_use]
pub fn project_of(issue: &str) -> Option<&str> {
    issue.rsplit_once('#').map(|(project, _)| project)
}

/// What the default in the code says of a Role.
fn built_in(role: &str) -> &'static str {
    match role {
        TRIAGE => "Read the issue and decide how the work goes: name the Pipeline it goes through.",
        "planner" => {
            "Plan the work: read the issue and the code it touches, and write a plan that a developer can follow."
        }
        "developer" => {
            "Do the work in your Worktree, following the plan: change the code, add or update tests, commit and push."
        }
        "reviewer" => {
            "Review the work: read the change against the plan and the issue, run what checks it, and approve it or ask for changes."
        }
        crate::coordinator::ROLE => {
            "Answer the Decision requests that Agents and the Factory send your Project: read them, decide what you can from the Project's plans, code and earlier decisions, and answer with what the asker needs. A request that needs a person, or a decision that is not yours, you pass on with an escalation that says what you could not decide and why; a decision that really matters, you also tell the people in a notice."
        }
        _ => "Do the work of your Role on this issue.",
    }
}

/// The longest time, in minutes, a limit of a Role may be: a week.
pub const MAX_MINUTES: u32 = 7 * 24 * 60;

fn parse_candidates(value: Option<&toml::Value>) -> Option<Vec<RoleCandidate>> {
    let entries = value?.as_array()?;
    let mut out = Vec::new();
    for entry in entries {
        let Some(table) = entry.as_table() else {
            continue;
        };
        let Some(kind) = table.get("kind").and_then(toml::Value::as_str) else {
            continue;
        };
        let Some(model) = table.get("model").and_then(toml::Value::as_str) else {
            continue;
        };
        let effort = table
            .get("effort")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let subscription = table
            .get("subscription")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let max_utilization_pct = table
            .get("max_utilization_pct")
            .and_then(toml::Value::as_integer)
            .and_then(|v| u8::try_from(v).ok())
            .filter(|&v| (1..=100).contains(&v));
        out.push(RoleCandidate {
            kind: kind.to_owned(),
            model: model.to_owned(),
            effort,
            subscription,
            max_utilization_pct,
        });
    }
    Some(out)
}

/// What a Project's repository says of a Role: nothing when there is no file, or it is not what it should be. A limit that is not a whole
/// number of minutes from 1 to a week is no limit.
fn from_file(text: &str, role: &str) -> (RoleSetting, CandidateOrder) {
    let Ok(roles) = toml::from_str::<toml::Table>(text) else {
        return (RoleSetting::default(), CandidateOrder::Ordered);
    };
    let said = |name: &str| roles.get(role).and_then(|setting| setting.get(name));
    let text_of = |name: &str| said(name).and_then(toml::Value::as_str).map(str::to_owned);
    let minutes_of = |name: &str| {
        said(name)
            .and_then(toml::Value::as_integer)
            .and_then(|minutes| u32::try_from(minutes).ok())
            .filter(|minutes| (1..=MAX_MINUTES).contains(minutes))
    };
    let rotation = said("rotation")
        .and_then(toml::Value::as_str)
        .and_then(CandidateOrder::from_name)
        .unwrap_or_default();
    let setting = RoleSetting {
        section: text_of("section"),
        kind: text_of("kind"),
        read_only: said("read_only").and_then(toml::Value::as_bool),
        model: text_of("model"),
        effort: text_of("effort"),
        subscription: text_of("subscription"),
        candidates: parse_candidates(said("candidates")),
        silent_after: minutes_of("silent_after"),
        wait: minutes_of("wait"),
        fast_after: minutes_of("fast_after"),
        slow_after: minutes_of("slow_after"),
    };
    (setting, rotation)
}

/// The configuration of a Role on an issue: each setting from the highest layer that says it.
///
/// # Errors
/// [`LayerError`] when the store fails or a file of the repository could not be read.
pub fn resolve<S: Store>(
    store: &S,
    files: &dyn Files,
    issue: &str,
    role: &str,
) -> Result<Resolved, LayerError> {
    let project = project_of(issue);
    let mut layers = Vec::new();
    let mut rotation = CandidateOrder::Ordered;
    if let Some(project) = project {
        let project_override = store.role_setting(&project_scope(project), role)?;
        let admin_overrode_candidates = project_override
            .as_ref()
            .is_some_and(|layer| layer.candidates.is_some());
        layers.extend(project_override);
        let (file_setting, file_rotation) = read_file(files, project, ROLES_FILE)?.map_or_else(
            || (RoleSetting::default(), CandidateOrder::Ordered),
            |text| from_file(&text, role),
        );
        if !admin_overrode_candidates {
            rotation = file_rotation;
        }
        layers.push(file_setting);
    }
    layers.extend(store.role_setting(GLOBAL, role)?);
    // A kind a layer names that the Factory does not know is no kind at all: the next layer down says.
    let kind = layers
        .iter()
        .filter_map(|layer| layer.kind.as_deref())
        .find_map(AgentKind::from_name)
        .unwrap_or_else(|| default_kind(role));
    let section = layers
        .iter()
        .find_map(|layer| layer.section.clone().filter(|text| !text.trim().is_empty()))
        .unwrap_or_else(|| built_in(role).to_owned());
    let minutes = |said: fn(&RoleSetting) -> Option<u32>, default: i64| {
        layers
            .iter()
            .filter_map(said)
            .find(|minutes| (1..=MAX_MINUTES).contains(minutes))
            .map_or(default, |minutes| i64::from(minutes) * 60_000)
    };
    let non_empty = |pick: fn(&RoleSetting) -> Option<&str>| {
        layers
            .iter()
            .filter_map(pick)
            .map(str::trim)
            .find(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let candidates = layers
        .iter()
        .find_map(|layer| layer.candidates.as_ref())
        .map(|list| {
            list.iter()
                .filter_map(|c| {
                    let kind = AgentKind::from_name(&c.kind)?;
                    let model = c.model.trim();
                    if model.is_empty() {
                        return None;
                    }
                    Some(Candidate {
                        kind,
                        model: model.to_owned(),
                        effort: c
                            .effort
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        subscription: c
                            .subscription
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(SubscriptionId::new),
                        max_utilization_pct: c
                            .max_utilization_pct
                            .filter(|&v| (1..=100).contains(&v))
                            .unwrap_or(DEFAULT_MAX_UTILIZATION_PCT),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let read_only = layers
        .iter()
        .find_map(|layer| layer.read_only)
        .unwrap_or(false);
    let fast_after = minutes(|layer| layer.fast_after, crate::hosts::FAST);
    Ok(Resolved {
        silent_after: minutes(|layer| layer.silent_after, crate::silence::LIMIT),
        wait: minutes(|layer| layer.wait, crate::silence::WAIT),
        fast_after,
        // A Worker does not stay longer than new work is placed: a slow threshold before the fast one is the fast one.
        slow_after: minutes(|layer| layer.slow_after, crate::hosts::SLOW).max(fast_after),
        section,
        kind,
        read_only,
        model: non_empty(|layer| layer.model.as_deref()),
        effort: non_empty(|layer| layer.effort.as_deref()),
        subscription: non_empty(|layer| layer.subscription.as_deref()),
        candidates,
        rotation,
    })
}
