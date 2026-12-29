//! One pass of an Outpost against the Factory: read the Commands by cursor, ask for a claim of each before applying it, learn the
//! supersessions, watch the Agents and report the Events by cursor. The Factory has no call of its own to the Outpost, so every pass is the
//! Outpost's ([ADR 0009](../../../docs/adr/0009-commands-are-recorded-and-claimed-before-any-effect.md)).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use jidoka_domain::agent::AgentKind;
use jidoka_domain::command::{Claim, CommandId, Outcome, WorkerId};
use jidoka_outpost_driver::{
    Change, Driver, Error as DriverError, Exit, Open, Terminal, TerminalId,
};
use jidoka_outpost_store::{Known, OutpostStore, Sessions};
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{
    Api, advertise, ask_for_manager, claim, manager_reply, read_brief, read_commands, read_held,
    read_pending_update, read_superseded, report_events, report_update_status, take_manager_token,
};
use jidoka_protocol::types as wire;

use crate::agent::{self, Launch};
use crate::hosts::{Host, Probe};
use crate::mcp::{Tokens, WorkerBinding, WorkerGit};
use crate::mirror::{MirrorError, Mirrors, PreparedHeads};
use crate::quota::{CapabilitySpec, QuotaProbeSpec, run_probe_with_bin_as};
use crate::watchdogs::{SessionDelta, SessionDiscard};
use crate::worktree::{CheckedWorktree, Worktrees};
use crate::{agent_files, clock, clone_routes, events};

mod admission;
mod pins;

/// The Outpost's MCP endpoint as an Agent is told of it: where it is, and the tools every Agent started is granted.
#[derive(Debug, Clone)]
pub struct Mcp {
    /// The bearers that are good now, shared with the endpoint.
    pub tokens: Arc<Tokens>,
    /// The URL at which an Agent reaches the endpoint on its Host.
    pub url: String,
    /// The tools a bearer is minted for.
    pub tools: Vec<String>,
}

/// What the Outpost starts an Agent with, and how it pages.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The program of an Agent and its arguments.
    pub agent: Vec<String>,
    /// The directory under which each Worker gets a directory of its own.
    pub work_dir: PathBuf,
    /// How many records one call reads or sends.
    pub page: u32,
    /// The MCP endpoint of this Outpost, when it serves one: each Agent started gets a bearer for it.
    pub mcp: Option<Mcp>,
}

/// Why a pass failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The link to the Factory failed or the Factory refused.
    #[error("link: {0}")]
    Link(String),
    /// The Outpost's own store failed.
    #[error("store: {0}")]
    Store(String),
    /// The terminal driver failed.
    #[error("driver: {0}")]
    Driver(String),
    /// The Worker must wait for its assigned Host before opening.
    #[error("waiting for the Worker's assigned Host")]
    WaitingForHost,
    /// A Command or an Event was not what the contract says.
    #[error("contract: {0}")]
    Contract(String),
}

fn link<R: std::fmt::Debug>(error: &LinkError<R>) -> Error {
    Error::Link(error.to_string())
}

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Commands received, including reoffered starts.
    pub read: usize,
    /// Agents started.
    pub started: usize,
    /// Claims the Factory refused.
    pub refused: usize,
    /// Agents stopped because their Worker was superseded.
    pub stopped: usize,
    /// How far the Factory holds the Outpost's Event stream.
    pub held: u64,
    /// Whether a self-update succeeded and the Outpost loop should exit cleanly for restart.
    pub restart_requested: bool,
}

/// What the Outpost finds when it asks for the token of its request for a Manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// The token, which is not given again: the Outpost relays it with every call of the Manager.
    Given(String),
    /// The owner has not answered.
    Pending,
    /// The owner refused.
    Denied,
    /// There is none to take: it was taken, it has run out, or it is not this Outpost's request.
    Gone,
}

/// How long to give an Agent to finish speaking after reporting a done the Factory accepts, in milliseconds from the report.
const CLOSE_AFTER: i64 = 15_000;

/// The Worker that an Event names, when its details say one.
fn worker_named(body: &str) -> Option<WorkerId> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()?
        .get("worker")?
        .as_str()
        .map(|worker| WorkerId(worker.to_owned()))
}

/// The longest state or message of a status that an Event carries, in bytes: a program says what it likes, and an Event travels in a message
/// of bounded size.
const MAX_STATUS: usize = 256;

/// `text` cut to at most `longest` bytes, at a character.
fn cut(text: &str, longest: usize) -> &str {
    let mut end = longest.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

fn check_mcp_clash(
    kind: AgentKind,
    directory: &std::path::Path,
    user: Option<&str>,
    codex_home: Option<&Path>,
) -> Result<(), Error> {
    if kind == AgentKind::Codex {
        let mut files = agent::codex_config_files_as(user, directory);
        if let Some(home) = codex_home {
            files.push(directory.join(home).join("config.toml"));
        }
        if let Some(file) = agent::defines_jidoka_as(user, &files) {
            return Err(Error::Driver(format!(
                "{} defines the `jidoka` MCP server, which Codex would merge with the Outpost's: the Agent is not started",
                file.display()
            )));
        }
    }
    if kind == AgentKind::Agy
        && let Some(file) = agent::defines_agy_jidoka_as(user, directory)
    {
        return Err(Error::Driver(format!(
            "{} defines the `jidoka` MCP server, which Antigravity would load alongside the Outpost's: the Agent is not started",
            file.display()
        )));
    }
    Ok(())
}

fn verify_checkout(brief: &wire::Brief) -> bool {
    brief.read_only == Some(true) || brief.verify_head == Some(true)
}

fn project_of(known: &Known) -> &str {
    known
        .issue
        .rsplit_once('#')
        .map_or(known.issue.as_str(), |(project, _)| project)
}

fn worker_binding(
    known: &Known,
    repo: &wire::Repository,
    directory: PathBuf,
    url: String,
) -> WorkerBinding {
    WorkerBinding {
        project: project_of(known).to_owned(),
        issue: known.issue.clone(),
        url,
        worktree: directory,
        branch: repo.branch.clone(),
    }
}

/// What an Agent is started with: the program and its environment, and the tools the Factory says its Role has, when the Outpost read them.
#[derive(serde::Serialize, serde::Deserialize)]
struct Launched {
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    tools: Option<Vec<String>>,
    /// The Agent kind when started by kind (rather than an explicit program after `--`).
    kind: Option<String>,
    review_head: Option<String>,
    /// Where its Agent works: its Worktree when the Factory named a repository, and a directory of its own otherwise.
    directory: PathBuf,
    /// Whether that directory is a Worktree, which an Agent that has run in leaves a conversation in.
    worktree: bool,
    /// Upstream Forge binding for MCP `push` / `sync`, when the Brief named a repository.
    binding: Option<WorkerBinding>,
    /// Whether MCP may verify the checkout but not publish from it.
    verify_checkout: bool,
}

/// Per-Worker Outpost watchdog state kept in memory for the current Run.
struct WatchdogEntry {
    spin: crate::watchdogs::SpinLoopDetector,
    state: jidoka_domain::run_watchdogs::RunWatchdogs,
    started_at: std::time::SystemTime,
    session_path: Option<PathBuf>,
    session_offset: u64,
    session_discard: Option<SessionDiscard>,
    session_repair_at: Option<u64>,
    seen_working: bool,
    startup_reported: bool,
    failure_reported: bool,
    pending_nudges: std::collections::VecDeque<String>,
}

impl Default for WatchdogEntry {
    fn default() -> Self {
        Self {
            spin: crate::watchdogs::SpinLoopDetector::default(),
            state: jidoka_domain::run_watchdogs::RunWatchdogs::default(),
            started_at: std::time::SystemTime::now(),
            session_path: None,
            session_offset: 0,
            session_discard: None,
            session_repair_at: None,
            seen_working: false,
            startup_reported: false,
            failure_reported: false,
            pending_nudges: std::collections::VecDeque::new(),
        }
    }
}

#[derive(Default)]
struct Done {
    /// Undecided Events in ledger order, with their report timestamps.
    pending: VecDeque<(u64, i64)>,
    /// Refusals cannot undo an acceptance; keep only the latest accepted report's timestamp.
    accepted_at: Option<i64>,
}

/// What lives only as long as the process: claims already refused wait for a new offer, and the driver's changes are read once.
#[derive(Default)]
struct Local {
    pins: pins::Pins,
    retry_after: BTreeMap<WorkerId, i64>,
    refused: BTreeSet<CommandId>,
    observed: u64,
    /// Why the start of each Worker's Agent last failed, as the Factory was told: the same reason is not told again.
    start_failed: BTreeMap<WorkerId, String>,
    done: BTreeMap<WorkerId, Done>,
    /// The last `agent_done` read from the local Event ledger; rebuilt after restart.
    done_scanned: u64,
    /// Whether each Host had a fault when it was last looked at, as the Factory was told: a Host is told of when it is first looked at and
    /// when that changes.
    faulty: BTreeMap<String, bool>,
    /// Last epoch millisecond when Subscription quota probes were refreshed.
    last_quota_probe_ms: Option<i64>,
    /// Last epoch millisecond when stale Worktrees were reconciled and cleaned.
    last_worktree_sweep_ms: Option<i64>,
    /// Cached real quota reports from the most recent probe refresh.
    cached_quotas: Vec<wire::QuotaReport>,
    /// Per-Worker Run watchdog state (spin-loop detector, session offset, startup dialog flag).
    watchdogs: BTreeMap<WorkerId, WatchdogEntry>,
}

/// The Hosts of the Outpost and what looks at them.
struct Provided {
    hosts: Vec<Host>,
    probe: Arc<dyn Probe>,
    vitals: Arc<dyn crate::hosts::VitalsProbe>,
}

/// An Outpost: the link to the Factory, its own store, a terminal driver, and what it runs.
pub struct Outpost<A, S, D> {
    link: A,
    store: Arc<S>,
    driver: Arc<D>,
    settings: Settings,
    advertised: Vec<AgentKind>,
    capabilities: Vec<CapabilitySpec>,
    quota_probes: Vec<QuotaProbeSpec>,
    local: Mutex<Local>,
    provided: Option<Provided>,
    worktrees: Option<Worktrees>,
    git: Option<Arc<WorkerGit>>,
    agent_user: Option<String>,
    agent_state: Option<PathBuf>,
    pass_lock: tokio::sync::Mutex<()>,
    wrq_activity: Arc<crate::wrq_proxy::WrqActivity>,
    wrq_proxy_enabled: bool,
    update_command: Option<Vec<String>>,
    manager_only: bool,
    close_after: i64,
}

/// The name of a Worker's terminal: lower case letters, digits, `-` and `_` from the Worker's id, then a hash of the whole id, at most 32
/// characters in all, as a driver may insist. Two Workers never share a name by sharing a prefix; the Worker of a terminal is read from its
/// `worker` label, which holds the id as it is.
#[must_use]
pub fn terminal_name(worker: &WorkerId) -> String {
    let readable: String = worker
        .0
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '-' | '_') => c,
            _ => '-',
        })
        .take(12)
        .collect();
    format!("w-{readable}-{:016x}", fnv1a(worker.0.as_bytes()))
}

/// FNV-1a, 64 bits: a hash that is the same on every run and every Rust version, since a name must be.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The Worker whose Agent a terminal holds, from its `worker` label.
fn worker_of(terminal: &Terminal) -> Option<WorkerId> {
    terminal.labels.get("worker").cloned().map(WorkerId)
}

struct WorktreeRequest {
    project: String,
    clone: PathBuf,
    dir: PathBuf,
    legacy_url: String,
    branch: String,
    worker: WorkerId,
    role: String,
    fresh: bool,
    verify_checkout: bool,
}

struct PreparedWorktree {
    tree: PathBuf,
    default: Option<String>,
    warning: Option<String>,
}

#[derive(Default)]
struct WorktreeHolds {
    current: BTreeSet<String>,
    finished: BTreeSet<String>,
}

impl WorktreeHolds {
    fn protects(&self, route: &clone_routes::WorktreeRoute) -> bool {
        route
            .preparing_worker
            .as_ref()
            .is_some_and(|worker| !self.finished.contains(worker))
            || route
                .started_worker
                .as_ref()
                .is_some_and(|worker| self.current.contains(worker))
    }
}

fn active_legacy_clone(
    mirror: &Mirrors,
    work: &WorktreeRequest,
    active: &BTreeSet<PathBuf>,
) -> bool {
    active.iter().any(|cwd| {
        if cwd.starts_with(&work.clone) {
            return true;
        }
        let Some((root, name)) = work.dir.parent().and_then(|root| {
            let relative = cwd.strip_prefix(root).ok()?;
            Some((root, relative.components().next()?))
        }) else {
            return false;
        };
        crate::teardown::parent_git_repo(&root.join(name), mirror.agent_user())
            .is_none_or(|clone| same_directory(&clone, &work.clone))
    })
}

fn clone_preparation(
    state: &Path,
    mirror: &Mirrors,
    work: &WorktreeRequest,
    active: &BTreeSet<PathBuf>,
) -> Result<(bool, bool), MirrorError> {
    let recorded = clone_routes::project(state, &work.clone)?;
    if recorded.as_deref().is_some_and(|id| id != work.project) {
        return Err(MirrorError::Git(
            "this Clone is already mapped to a different Project".to_owned(),
        ));
    }
    let isolated = mirror.isolated_clone(&work.project, &work.clone)?;
    if isolated || !work.clone.try_exists()? {
        return Ok((isolated, false));
    }
    let convert = needs_legacy_conversion(mirror, work, recorded.is_some())?;
    if convert && active_legacy_clone(mirror, work, active) {
        return Err(MirrorError::Git(
            "the legacy Clone may have an active Worktree; stop its terminals before conversion"
                .to_owned(),
        ));
    }
    Ok((false, convert))
}

/// A conversion can lose its origin before it finishes. Trust its proof only for a Clone already bound to this Project.
fn needs_legacy_conversion(
    mirror: &Mirrors,
    work: &WorktreeRequest,
    bound: bool,
) -> Result<bool, MirrorError> {
    let origin = mirror
        .legacy_origin(&work.clone)
        .map_err(MirrorError::Git)?;
    let identified = bound && mirror.legacy_migration_started(&work.project, &work.clone)?;
    if origin.as_deref() == Some(&work.legacy_url) || identified {
        return Ok(true);
    }
    if bound && mirror.new_clone_started(&work.project, &work.clone)? {
        return Ok(false);
    }
    if !bound || origin.is_some() {
        return Err(MirrorError::Git(
            "the existing Clone cannot be identified for safe conversion".to_owned(),
        ));
    }
    Ok(false)
}

fn prepare_worktree(
    state: &Path,
    git: &WorkerGit,
    trees: &Worktrees,
    work: &WorktreeRequest,
    active: &BTreeSet<PathBuf>,
) -> Result<PreparedWorktree, MirrorError> {
    git.with_clone(&work.clone, || {
        let mirror = git.mirrors();
        let (isolated, allow_legacy) = clone_preparation(state, mirror, work, active)?;
        clone_routes::bind(state, &work.clone, &work.project)?;
        let result = git.with_route(&work.project, |url| {
            mirror.prepare_clone(&work.project, url, &work.clone, &work.branch, allow_legacy)
        });
        let (heads, warning) = match result {
            Ok(heads) => (Some(heads), None),
            Err(error)
                if isolated
                    && !matches!(error, MirrorError::HostKeyMismatch(_))
                    && mirror
                        .isolated_clone(&work.project, &work.clone)
                        .is_ok_and(|yes| yes) =>
            {
                (None, Some(format!("cannot refresh the Mirror: {error}")))
            }
            Err(error) => return Err(error),
        };
        let worker_name = terminal_name(&work.worker);
        let published = heads
            .as_ref()
            .map(|heads| heads.branch.as_deref().unwrap_or(&heads.default));
        let local = format!("{}-{}", work.branch, work.role);
        let tree = if work.verify_checkout {
            trees.ready_read_only(
                &work.clone,
                &work.dir,
                published,
                &worker_name,
                work.fresh,
                active,
            )
        } else {
            trees.ready(
                &work.clone,
                &work.dir,
                published,
                &local,
                work.fresh.then_some(worker_name.as_str()),
                active,
            )
        }
        .map_err(|error| {
            MirrorError::Git(
                warning
                    .as_ref()
                    .map_or_else(|| error.clone(), |why| format!("{why}; {error}")),
            )
        })?;
        let git_dir = trees
            .checkout_metadata(&work.clone, &tree)
            .map_err(MirrorError::Git)?
            .ok_or_else(|| {
                MirrorError::Git("the prepared Worktree is not registered in its Clone".to_owned())
            })?;
        let branch = (!work.verify_checkout).then(|| {
            tree.file_name()
                .and_then(std::ffi::OsStr::to_str)
                .zip(work.dir.file_name().and_then(std::ffi::OsStr::to_str))
                .and_then(|(chosen, base)| chosen.strip_prefix(base)?.strip_prefix('.'))
                .map_or_else(|| local.clone(), |suffix| format!("{local}-{suffix}"))
        });
        clone_routes::bind_worktree(
            state,
            clone_routes::WorktreeRoute {
                clone: work.clone.clone(),
                worktree: tree.clone(),
                git_dir: git_dir.clone(),
                branch,
                started_worker: None,
                preparing_worker: Some(work.worker.0.clone()),
            },
        )?;
        prepare_worktree_lease(
            state,
            mirror,
            work,
            &tree,
            &git_dir,
            heads.as_ref(),
            warning.as_deref(),
        )?;
        Ok(PreparedWorktree {
            tree,
            default: heads.map(|heads| heads.default),
            warning,
        })
    })
}

fn prepare_worktree_lease(
    state: &Path,
    mirror: &Mirrors,
    work: &WorktreeRequest,
    tree: &Path,
    git_dir: &Path,
    heads: Option<&PreparedHeads>,
    warning: Option<&str>,
) -> Result<(), MirrorError> {
    let prior = clone_routes::worktree(state, tree)?;
    let previous = prior
        .as_ref()
        .filter(|route| route.clone == work.clone && route.git_dir == git_dir)
        .and_then(|route| route.started_worker.as_deref());
    if let Some(reason) = warning
        && (previous.is_none() || (work.fresh && previous != Some(work.worker.0.as_str())))
    {
        return Err(MirrorError::Git(format!(
            "{reason}; a new Worktree requires a verified Forge tip"
        )));
    }
    if work.verify_checkout {
        return Ok(());
    }
    if previous == Some(work.worker.0.as_str()) {
        mirror.require_lease(&work.project, &work.worker, tree, &work.branch)?;
    } else if let Some(heads) = heads {
        mirror.record_initial_lease(
            &work.project,
            &work.worker,
            tree,
            &work.branch,
            heads.branch.as_deref(),
        )?;
    } else if let Some(previous) = previous {
        mirror.inherit_lease(
            &work.project,
            &work.worker,
            &WorkerId(previous.to_owned()),
            tree,
            &work.branch,
        )?;
    }
    Ok(())
}

fn same_directory(left: &Path, right: &Path) -> bool {
    left == right
        || std::fs::canonicalize(left)
            .ok()
            .zip(std::fs::canonicalize(right).ok())
            .is_some_and(|(left, right)| left == right)
}

fn open_review(
    driver: &impl Driver,
    open: &Open,
    user: Option<&str>,
) -> Result<TerminalId, DriverError> {
    let new_pin =
        Worktrees::pin_review(&open.cwd, &open.name, user).map_err(DriverError::Driver)?;
    let opened = driver.open(open);
    let (Err(error), Some(pin)) = (&opened, new_pin) else {
        return opened;
    };
    match error {
        DriverError::OpenNotStarted(_) => {}
        DriverError::UnconfirmedOpen(_) => return opened,
        DriverError::Driver(_) | DriverError::NoTerminal(_) => {
            // Ordinary errors can still lose the reply. Only an authoritative listing can release this pin.
            let terminals = driver.list().map_err(|listing| {
                DriverError::UnconfirmedOpen(format!(
                    "{error}; could not list terminals: {listing}"
                ))
            })?;
            if let Some(terminal) = terminals.into_iter().find(|terminal| {
                terminal.name == open.name
                    && terminal.labels.get("worker") == open.labels.get("worker")
                    && same_directory(&terminal.cwd, &open.cwd)
            }) {
                return Ok(terminal.id);
            }
        }
    }
    if let Err(error) = agent_files::remove(user, &pin) {
        tracing::warn!(pin = %pin.display(), %error, "could not unpin the review Worktree");
    }
    opened
}

/// Holds a launch until the driver's listing can establish a trusted terminal identity.
#[derive(serde::Serialize, serde::Deserialize)]
struct PendingOpen {
    worker: String,
    cwd: PathBuf,
    worktree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preparation: Option<Box<admission::Preparation>>,
}

fn launch_env(
    user: Option<&str>,
    worker: &WorkerId,
    known: Option<&Known>,
) -> Result<BTreeMap<String, String>, Error> {
    let mut env = BTreeMap::from([("JIDOKA_WORKER".to_owned(), worker.0.clone())]);
    if let Some(user) = user {
        env.insert(
            "PATH".to_owned(),
            agent_files::path(Some(user)).map_err(|why| Error::Driver(why.to_string()))?,
        );
    }
    if let Some(known) = known {
        env.insert("JIDOKA_ISSUE".to_owned(), known.issue.clone());
        env.insert("JIDOKA_ROLE".to_owned(), known.role.clone());
    }
    Ok(env)
}

fn launch_file_error(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::Driver(format!("{}: {error}", path.display()))
}

impl<A: Api, S: OutpostStore + Sessions + 'static, D: Driver + 'static> Outpost<A, S, D> {
    /// An Outpost that talks to the Factory through `link`.
    #[must_use]
    pub fn new(link: A, store: Arc<S>, driver: Arc<D>, settings: Settings) -> Self {
        Self {
            link,
            store,
            driver,
            settings,
            advertised: AgentKind::ALL.to_vec(),
            capabilities: Vec::new(),
            quota_probes: Vec::new(),
            local: Mutex::new(Local::default()),
            provided: None,
            worktrees: None,
            git: None,
            agent_user: None,
            agent_state: None,
            pass_lock: tokio::sync::Mutex::new(()),
            wrq_activity: Arc::new(crate::wrq_proxy::WrqActivity::default()),
            wrq_proxy_enabled: false,
            update_command: None,
            manager_only: false,
            close_after: CLOSE_AFTER,
        }
    }

    /// Run this Outpost in Manager-only mode: serve the Manager MCP/OAuth endpoint and self-update
    /// checks without advertising Hosts, Capabilities, or Agent kinds, and without claiming or
    /// starting Workers.
    #[must_use]
    pub fn with_manager_only(mut self, manager_only: bool) -> Self {
        self.manager_only = manager_only;
        self
    }

    /// Configure the shell-free command argv run when a Factory admin triggers an Outpost self-update.
    #[must_use]
    pub fn with_update_command(mut self, command: Option<Vec<String>>) -> Self {
        self.update_command = command.filter(|argv| !argv.is_empty());
        self
    }

    /// Attach a shared [`crate::wrq_proxy::WrqActivity`] tracker so `RunWatchdogs` pauses during `wrq` waits,
    /// and record whether an upstream `wrq` HTTP proxy is configured for `WRQ_URL` injection.
    #[must_use]
    pub fn with_wrq_activity(
        mut self,
        activity: Arc<crate::wrq_proxy::WrqActivity>,
        proxy_enabled: bool,
    ) -> Self {
        self.wrq_activity = activity;
        self.wrq_proxy_enabled = proxy_enabled;
        self
    }

    /// Wire the Outpost's Mirror git bindings so MCP `push`, `sync`, and auto-push on `done` operate on each Worker's Worktree.
    #[must_use]
    pub fn with_git(mut self, git: Arc<WorkerGit>) -> Self {
        self.git = Some(git);
        self
    }

    /// Limit the Agent kinds advertised to the Factory.
    #[must_use]
    pub fn with_agents(mut self, kinds: Vec<AgentKind>) -> Self {
        self.advertised = kinds;
        self
    }

    /// Advertise these `(host, kind, model, subscription)` capabilities and periodically run these real Subscription quota probes.
    #[must_use]
    pub fn with_capabilities_and_quotas(
        mut self,
        capabilities: Vec<CapabilitySpec>,
        quota_probes: Vec<QuotaProbeSpec>,
    ) -> Self {
        self.capabilities = capabilities;
        self.quota_probes = quota_probes;
        self
    }

    /// Give an Agent `milliseconds` to finish speaking after its done report, leaving it open until the Factory accepts the Event.
    #[must_use]
    pub fn closing_after(mut self, milliseconds: i64) -> Self {
        self.close_after = milliseconds;
        self
    }

    /// Provision from Factory pins and prepare Runs using the Agents' state directory.
    /// A separate user is required by the CLI; an embedded Outpost may already run as that user.
    #[must_use]
    pub fn with_agent_state(mut self, user: Option<String>, state: PathBuf) -> Self {
        self.agent_user = user;
        self.agent_state = Some(state);
        self
    }

    /// The Agents of the Workers work in Worktrees, checkouts of the repository the Factory names in the Brief, which `worktrees` makes.
    #[must_use]
    pub fn with_worktrees(mut self, worktrees: Worktrees) -> Self {
        self.worktrees = Some(worktrees);
        self
    }

    /// The Outpost provides these Hosts, and `probe` says which of them have a fault: the Factory is told of the Hosts and, as each pass
    /// looks at them, of a fault when it begins and when it ends.
    #[must_use]
    pub fn with_hosts(mut self, hosts: Vec<Host>, probe: Arc<dyn Probe>) -> Self {
        self.provided = Some(Provided {
            hosts,
            probe,
            vitals: Arc::new(crate::hosts::SystemVitals),
        });
        self
    }

    /// Override the live Host vitals sampler (useful in tests).
    #[must_use]
    pub fn with_vitals_probe(mut self, vitals: Arc<dyn crate::hosts::VitalsProbe>) -> Self {
        if let Some(provided) = &mut self.provided {
            provided.vitals = vitals;
        }
        self
    }

    async fn store<T: Send + 'static>(
        &self,
        body: impl FnOnce(&S) -> Result<T, jidoka_outpost_store::Error> + Send + 'static,
    ) -> Result<T, Error> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || body(&store))
            .await
            .map_err(|error| Error::Store(error.to_string()))?
            .map_err(|error| Error::Store(error.to_string()))
    }

    async fn driver<T: Send + 'static>(
        &self,
        body: impl FnOnce(&D) -> Result<T, jidoka_outpost_driver::Error> + Send + 'static,
    ) -> Result<T, Error> {
        let driver = Arc::clone(&self.driver);
        tokio::task::spawn_blocking(move || body(&driver))
            .await
            .map_err(|error| Error::Driver(error.to_string()))?
            .map_err(|error| Error::Driver(error.to_string()))
    }

    /// One pass: learn the supersessions, record the Agents that ended, stop the superseded ones, adopt, read, claim and apply, report. Reconciling comes first, so
    /// a Worker that was superseded is never reopened and a grant for it is not applied.
    ///
    /// # Errors
    /// [`Error`] when the link, the store or the driver fails; what was done before stays done, and the next pass goes on from it.
    pub async fn pass(&self) -> Result<Report, Error> {
        let _pass = self.pass_lock.lock().await;
        let mut report = Report::default();
        // A terminal that will not open is the driver's trouble, and does not stop the Commands, the Events and the other Agents.
        let mut late = None;
        let outcome = self.steps(&mut report, &mut late).await;
        if !self.manager_only
            && (matches!(outcome, Err(Error::Link(_) | Error::Driver(_)))
                || matches!(late, Some(Error::Link(_))))
        {
            // New starts require a complete journal and Link. Independent receipts and
            // fenced cleanup can still progress when either is unavailable.
            if let Ok(mut pending) = self.pending_batch(&mut late) {
                self.record_offline(&pending).await;
                drop(self.watch(&mut pending, &mut late).await);
                drop(self.retry_cleanup());
            }
            if matches!(outcome, Err(Error::Driver(_))) {
                // A broken local journal blocks new launches, not delivery of other Workers' receipts.
                drop(self.report().await);
            }
        }
        outcome?;
        late.map_or(Ok(report), Err)
    }

    async fn steps(&self, report: &mut Report, late: &mut Option<Error>) -> Result<(), Error> {
        self.check_continuity().await?;
        self.refresh_pins().await?;
        self.advertise().await?;
        if self.manager_only {
            report.held = self.report().await?;
            report.restart_requested = self.check_self_update().await?;
            return Ok(());
        }
        keep(late, self.check_hosts().await)?;
        let mut pending = self.pending_opens()?;
        report.started = self.advance_preparations(&mut pending, late).await?;
        // Before the supersessions are learned and any terminal is closed: an Agent that ended and was superseded since the last pass is
        // recorded as ended, and not stopped as well.
        let watched = self.watch(&mut pending, late).await;
        keep(late, watched)?;
        self.reconcile().await?;
        report.stopped = keep(late, self.stop_superseded(&pending).await)?.unwrap_or(0);
        keep(late, self.retry_cleanup())?;
        keep(late, self.adopt(&pending).await)?;
        keep(late, self.refresh_bearers(&pending).await)?;
        self.dispatch_and_report(report, late).await
    }

    async fn dispatch_and_report(
        &self,
        report: &mut Report,
        late: &mut Option<Error>,
    ) -> Result<(), Error> {
        report.read = self.read_commands().await?;
        let (started, refused) = self.apply(late).await?;
        report.started += started;
        report.refused = refused;
        keep(late, self.run_watchdogs_pass().await)?;
        report.held = self.report().await?;
        keep(late, self.close_finished(report.held).await)?;
        self.sweep_stale_worktrees().await;
        if late.is_none() {
            report.restart_requested = self.check_self_update().await?;
        }
        Ok(())
    }

    async fn send_update_status(&self, body: wire::UpdateStatusReport) -> Result<(), Error> {
        self.link
            .report_update_status(report_update_status::Request { body })
            .await
            .map(|_| ())
            .map_err(|error| link(&error))
    }

    async fn check_self_update(&self) -> Result<bool, Error> {
        if let Some(done_id) = crate::update::read_marker(&self.settings.work_dir) {
            self.send_update_status(wire::UpdateStatusReport {
                id: done_id,
                status: "completed".to_owned(),
                from_version: None,
                to_version: Some(crate::update::outpost_version().to_owned()),
                error: None,
            })
            .await?;
            crate::update::clear_marker(&self.settings.work_dir);
        }
        let check = self
            .link
            .read_pending_update(read_pending_update::Request {})
            .await
            .map_err(|error| link(&error))?;
        let Some(pending) = check.pending else {
            return Ok(false);
        };
        // No marker on disk yet the Factory still sees `in_progress`: a prior update was
        // interrupted mid-flight; mark it failed so future updates are not wedged.
        if pending.status == "in_progress" {
            self.send_update_status(wire::UpdateStatusReport {
                id: pending.id,
                status: "failed".to_owned(),
                from_version: Some(crate::update::outpost_version().to_owned()),
                to_version: None,
                error: Some(
                    "previous Outpost self-update was interrupted before completing".to_owned(),
                ),
            })
            .await?;
            return Ok(false);
        }
        if pending.status != "pending" {
            return Ok(false);
        }
        let Some(argv) = self.update_command.as_deref() else {
            self.send_update_status(wire::UpdateStatusReport {
                id: pending.id,
                status: "failed".to_owned(),
                from_version: Some(crate::update::outpost_version().to_owned()),
                to_version: None,
                error: Some(
                    "Outpost self-update is not configured (set --update-command / JIDOKA_OUTPOST_UPDATE_COMMAND)"
                        .to_owned(),
                ),
            })
            .await?;
            return Ok(false);
        };
        self.send_update_status(wire::UpdateStatusReport {
            id: pending.id.clone(),
            status: "in_progress".to_owned(),
            from_version: Some(crate::update::outpost_version().to_owned()),
            to_version: None,
            error: None,
        })
        .await?;
        match crate::update::run_update_command(
            argv,
            &pending.id,
            pending.target_version.as_deref(),
        )
        .await
        {
            Ok(()) => {
                let wrote = crate::update::write_marker(&self.settings.work_dir, &pending.id);
                if let Err(err) = wrote {
                    self.report_update_failed(pending.id, format!("write update marker: {err}"))
                        .await?;
                    return Ok(false);
                }
                Ok(true)
            }
            Err(err) => {
                self.report_update_failed(pending.id, err).await?;
                Ok(false)
            }
        }
    }

    async fn report_update_failed(&self, id: String, error: String) -> Result<(), Error> {
        self.send_update_status(wire::UpdateStatusReport {
            id,
            status: "failed".to_owned(),
            from_version: Some(crate::update::outpost_version().to_owned()),
            to_version: None,
            error: Some(error),
        })
        .await
    }

    /// Run Outpost-local watchdogs for every active terminal: pre-first-turn startup-dialog detection,
    /// Worktree activity observation, incremental Session JSONL tailing (`RunWatchdogs` + active
    /// spin-loop breaker), and retryable steering nudge delivery via `Driver::send`.
    async fn run_watchdogs_pass(&self) -> Result<(), Error> {
        let terminals = self.driver(Driver::list).await?;
        let pending = self.pending_opens()?;
        for terminal in terminals {
            let Some(worker) = worker_of(&terminal) else {
                continue;
            };
            if pending.contains_key(&worker) {
                continue;
            }
            {
                let mut local = self.local();
                let entry = local.watchdogs.entry(worker.clone()).or_default();
                entry.state.set_wrq(self.wrq_activity.is_busy(&worker));
            }
            self.check_startup_dialog(&terminal, &worker).await?;
            self.process_session_watchdogs(&terminal, &worker).await?;
            self.flush_watchdog_nudges(&terminal.id, &worker).await;
        }
        Ok(())
    }

    async fn check_startup_dialog(
        &self,
        terminal: &jidoka_outpost_driver::Terminal,
        worker: &WorkerId,
    ) -> Result<(), Error> {
        let check_startup = {
            let mut local = self.local();
            let entry = local.watchdogs.entry(worker.clone()).or_default();
            !entry.seen_working && !entry.startup_reported
        };
        if !check_startup {
            return Ok(());
        }
        let tid = terminal.id.clone();
        if let Ok(tail) = self.driver(move |driver| driver.read(&tid, 40)).await
            && crate::watchdogs::detect_startup_dialog(&tail).is_some()
        {
            self.report_asked(worker, "startup dialog waiting for human input")
                .await?;
            self.local()
                .watchdogs
                .entry(worker.clone())
                .or_default()
                .startup_reported = true;
        }
        Ok(())
    }

    async fn process_session_watchdogs(
        &self,
        terminal: &jidoka_outpost_driver::Terminal,
        worker: &WorkerId,
    ) -> Result<(), Error> {
        let Some(session_path) =
            crate::watchdogs::find_session_file_as(self.agent_user.as_deref(), &terminal.cwd)
        else {
            let started_at = {
                let mut local = self.local();
                let entry = local.watchdogs.entry(worker.clone()).or_default();
                (!entry.seen_working).then_some(entry.started_at)
            };
            if let Some(at) = started_at {
                let active = crate::watchdogs::worktree_active_since(
                    &terminal.cwd,
                    at,
                    std::time::SystemTime::now(),
                );
                self.local()
                    .watchdogs
                    .entry(worker.clone())
                    .or_default()
                    .seen_working |= active;
            }
            return Ok(());
        };
        let mut offset = self.session_offset_for(worker, &session_path).await;
        let mut discard = self
            .local()
            .watchdogs
            .get(worker)
            .and_then(|entry| entry.session_discard);
        let delta = crate::watchdogs::read_complete_jsonl_delta_as(
            self.agent_user.as_deref(),
            &session_path,
            &mut offset,
            &mut discard,
        );
        self.local()
            .watchdogs
            .entry(worker.clone())
            .or_default()
            .session_discard = discard;
        if let Some(SessionDelta::Chunk(chunk)) = delta {
            let events = crate::watchdogs::parse_session_events(&chunk);
            let persisted = self
                .persist_session_chunk(worker, &session_path, offset, chunk)
                .await;
            let mut local = self.local();
            let entry = local.watchdogs.entry(worker.clone()).or_default();
            if persisted {
                entry.session_offset = offset;
            }
            if apply_session_events(entry, events) {
                entry.session_repair_at = Some(offset);
            }
        } else if delta.is_none() {
            self.repair_session_if_due(worker, &session_path, offset)
                .await;
        }
        let unreported_failure = self.local().watchdogs.get(worker).and_then(|entry| {
            (!entry.failure_reported)
                .then_some(entry.state.failure)
                .flatten()
                .map(|cause| {
                    format!(
                        "run watchdog stopped after provider failure: {}",
                        cause.as_str()
                    )
                })
        });
        if let Some(question) = unreported_failure {
            self.report_asked(worker, &question).await?;
            self.local()
                .watchdogs
                .entry(worker.clone())
                .or_default()
                .failure_reported = true;
        }
        Ok(())
    }

    async fn repair_session_if_due(&self, worker: &WorkerId, session_path: &Path, offset: u64) {
        let ready = self.local().watchdogs.get(worker).is_some_and(|entry| {
            entry.session_path.as_deref() == Some(session_path)
                && entry
                    .session_repair_at
                    .is_some_and(|failed_at| offset >= failed_at)
        });
        if !ready {
            return;
        }
        let path = session_path.to_path_buf();
        let user = self.agent_user.clone();
        let repaired = tokio::task::spawn_blocking(move || {
            crate::watchdogs::strip_pi_failed_thinking_as(user.as_deref(), &path, offset)
        })
        .await;
        if matches!(&repaired, Ok(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock) {
            return;
        }
        let offset = repaired.ok().and_then(Result::ok).flatten();
        {
            let mut local = self.local();
            let entry = local.watchdogs.entry(worker.clone()).or_default();
            entry.session_repair_at = None;
            if let Some(offset) = offset {
                entry.session_offset = offset;
                entry.session_discard = None;
            }
        }
        if let Some(offset) = offset {
            self.persist_session_chunk(worker, session_path, offset, String::new())
                .await;
        }
    }

    async fn flush_watchdog_nudges(&self, tid: &TerminalId, worker: &WorkerId) {
        loop {
            let next = self
                .local()
                .watchdogs
                .get(worker)
                .and_then(|entry| entry.pending_nudges.front().cloned());
            let Some(nudge) = next else {
                break;
            };
            let tid_clone = tid.clone();
            let input = jidoka_outpost_driver::Input::Text(nudge);
            if self
                .driver(move |driver| driver.send(&tid_clone, &input))
                .await
                .is_ok()
            {
                if let Some(entry) = self.local().watchdogs.get_mut(worker) {
                    entry.pending_nudges.pop_front();
                }
            } else {
                break;
            }
        }
    }

    /// Read new attempts from the local ledger, including Events the Factory already held before a restart.
    async fn track_done(&self) -> Result<(), Error> {
        let mut after = self.local().done_scanned;
        let page = self.settings.page;
        let mut agents = None;
        loop {
            let events = self
                .store(move |store| store.done_events_after(after, page))
                .await?;
            let Some(last) = events.last() else {
                return Ok(());
            };
            after = last.seq;
            let agents = match &mut agents {
                Some(agents) => agents,
                slot @ None => slot.insert(self.store(S::agents).await?),
            };
            let mut local = self.local();
            for event in events {
                if let Some(worker) =
                    worker_named(&event.body).filter(|worker| agents.contains(worker))
                {
                    local
                        .done
                        .entry(worker)
                        .or_default()
                        .pending
                        .push_back((event.seq, event.at));
                }
            }
            local.done_scanned = after;
        }
    }

    async fn resolve_done(&self, worker: &WorkerId, held: u64) -> Result<(), Error> {
        loop {
            let next = self
                .local()
                .done
                .get(worker)
                .and_then(|done| done.pending.front().copied());
            let Some((seq, at)) = next.filter(|(seq, _)| *seq <= held) else {
                return Ok(());
            };
            let decision = self
                .link
                .read_held(read_held::Request {
                    done: Some(seq.to_string()),
                })
                .await
                .map_err(|error| link(&error))?;
            let Some(accepted) = decision
                .done_accepted
                .filter(|_| u64::try_from(decision.held.0).is_ok_and(|held| held >= seq))
            else {
                // The Factory decides Events in sequence, so newer attempts cannot be decided yet.
                return Ok(());
            };
            if let Some(done) = self.local().done.get_mut(worker) {
                done.pending.pop_front();
                if accepted {
                    done.accepted_at = Some(at);
                }
            }
        }
    }

    async fn accepted_done(&self, held: u64) -> Result<BTreeSet<WorkerId>, Error> {
        let workers: Vec<_> = self
            .local()
            .done
            .iter()
            .filter(|(_, done)| !done.pending.is_empty())
            .map(|(worker, _)| worker.clone())
            .collect();
        for worker in workers {
            self.resolve_done(&worker, held).await?;
        }
        let now = clock::now_ms();
        let mut closing = BTreeSet::new();
        self.local().done.retain(|worker, done| {
            if !done.pending.is_empty() {
                return true;
            }
            let Some(at) = done.accepted_at else {
                return false;
            };
            if now.saturating_sub(at) >= self.close_after {
                closing.insert(worker.clone());
            }
            true
        });
        Ok(closing)
    }

    /// Close an accepted Agent only when all its attempts have been decided.
    async fn close_finished(&self, held: u64) -> Result<(), Error> {
        self.track_done().await?;
        let mut closing = self.accepted_done(held).await?;
        if closing.is_empty() {
            return Ok(());
        }
        // The Agent could have submitted a new attempt while the link was in flight.
        self.track_done().await?;
        {
            let local = self.local();
            closing.retain(|worker| {
                local
                    .done
                    .get(worker)
                    .is_some_and(|done| done.pending.is_empty())
            });
        }
        if closing.is_empty() {
            return Ok(());
        }
        let (closed, failure) = self
            .driver(move |driver| {
                let mut closed = Vec::new();
                let mut failure = None;
                for terminal in driver.list()? {
                    if let Some(worker) =
                        worker_of(&terminal).filter(|worker| closing.contains(worker))
                    {
                        match driver.close(&terminal.id) {
                            Ok(()) => closed.push((terminal.id, worker, terminal.cwd)),
                            Err(error) => {
                                failure.get_or_insert(error);
                            }
                        }
                    }
                }
                Ok((closed, failure))
            })
            .await?;
        // Its Agent has ended, which the Outpost records as it records any end: or it would open the terminal of a Worker whose start it holds
        // and whose terminal is not there.
        for (terminal, worker, cwd) in closed {
            self.flush_session(&worker, &cwd).await;
            let body = serde_json::json!({"worker": worker.0, "status": 0}).to_string();
            let at = clock::now_ms();
            let (terminal, worker) = self
                .store(move |store| {
                    store.record_exit(&terminal.0, &worker, &body, at)?;
                    Ok((terminal, worker))
                })
                .await?;
            self.revoke(&worker);
            self.local().done.remove(&worker);
            self.driver(move |driver| driver.acknowledge_exit(&terminal))
                .await?;
        }
        failure.map_or(Ok(()), |error| Err(Error::Driver(error.to_string())))
    }

    async fn session_offset_for(&self, worker: &WorkerId, session_path: &std::path::Path) -> u64 {
        let cached = {
            let local = self.local();
            local
                .watchdogs
                .get(worker)
                .filter(|e| e.session_path.as_ref().is_some_and(|p| p == session_path))
                .map(|e| e.session_offset)
        };
        if let Some(offset) = cached {
            return offset;
        }
        let w = worker.clone();
        let path_str = session_path.display().to_string();
        let persisted = self
            .store(move |store| store.session_offset(&w, &path_str))
            .await
            .unwrap_or(0);
        let mut local = self.local();
        let entry = local.watchdogs.entry(worker.clone()).or_default();
        entry.session_path = Some(session_path.to_path_buf());
        entry.session_offset = persisted;
        entry.session_discard = None;
        entry.session_repair_at = None;
        persisted
    }

    async fn persist_session_chunk(
        &self,
        worker: &WorkerId,
        session_path: &std::path::Path,
        offset: u64,
        chunk: String,
    ) -> bool {
        let w = worker.clone();
        let path_str = session_path.display().to_string();
        let at = clock::now_ms();
        self.store(move |store| {
            let (issue, role) = store
                .running()
                .ok()
                .and_then(|list| list.into_iter().find(|k| k.worker == w))
                .map_or_else(|| (String::new(), String::new()), |k| (k.issue, k.role));
            store.append_session_chunk(&w, &issue, &role, &path_str, offset, &chunk, at)
        })
        .await
        .is_ok()
    }

    async fn flush_session(&self, worker: &WorkerId, cwd: &std::path::Path) {
        let Some(session_path) =
            crate::watchdogs::find_session_file_as(self.agent_user.as_deref(), cwd)
        else {
            return;
        };
        let w = worker.clone();
        let path_str = session_path.display().to_string();
        let Ok(mut offset) = self
            .store(move |store| store.session_offset(&w, &path_str))
            .await
        else {
            return;
        };
        let mut discard = self
            .local()
            .watchdogs
            .get(worker)
            .filter(|entry| {
                entry.session_path.as_ref() == Some(&session_path) && entry.session_offset == offset
            })
            .and_then(|entry| entry.session_discard);
        while let Some(delta) = crate::watchdogs::read_complete_jsonl_delta_as(
            self.agent_user.as_deref(),
            &session_path,
            &mut offset,
            &mut discard,
        ) {
            if let SessionDelta::Chunk(chunk) = delta
                && !self
                    .persist_session_chunk(worker, &session_path, offset, chunk)
                    .await
            {
                return;
            }
        }
        self.repair_session_if_due(worker, &session_path, offset)
            .await;
    }

    fn pending_open_dir(&self) -> PathBuf {
        self.settings.work_dir.join("pending-opens")
    }

    fn pending_open_path(&self, worker: &WorkerId) -> PathBuf {
        self.pending_open_dir()
            .join(format!("{}.json", terminal_name(worker)))
    }

    fn pending_opens(&self) -> Result<BTreeMap<WorkerId, PendingOpen>, Error> {
        // Never retire a Worktree from an incomplete snapshot of pending opens.
        let mut failure = None;
        let pending = self.pending_batch(&mut failure)?;
        failure.map_or(Ok(pending), Err)
    }

    fn pending_batch(
        &self,
        late: &mut Option<Error>,
    ) -> Result<BTreeMap<WorkerId, PendingOpen>, Error> {
        Ok(self
            .open_records("json", late)?
            .into_iter()
            .map(|entry| (WorkerId(entry.worker.clone()), entry))
            .collect())
    }

    fn open_records(
        &self,
        extension: &str,
        late: &mut Option<Error>,
    ) -> Result<Vec<PendingOpen>, Error> {
        let dir = self.pending_open_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(error) => return Err(launch_file_error(&dir, error)),
        };
        let mut pending = Vec::new();
        for entry in entries {
            let path = entry
                .map_err(|error| launch_file_error(&dir, error))?
                .path();
            if path.extension().is_none_or(|ext| ext != extension) {
                continue;
            }
            let record = std::fs::read(&path)
                .and_then(|bytes| Ok(serde_json::from_slice::<PendingOpen>(&bytes)?));
            match record {
                Ok(entry) if extension == "json" || entry.preparation.is_some() => {
                    pending.push(entry);
                }
                Ok(_) => {
                    late.get_or_insert_with(|| launch_file_error(&path, "missing preparation"));
                }
                Err(why) => {
                    late.get_or_insert_with(|| launch_file_error(&path, why));
                }
            }
        }
        Ok(pending)
    }

    fn record_pending_open(&self, worker: &WorkerId, pending: &PendingOpen) -> Result<(), Error> {
        let dir = self.pending_open_dir();
        std::fs::create_dir_all(&dir).map_err(|error| launch_file_error(&dir, error))?;
        let path = self.pending_open_path(worker);
        let text =
            serde_json::to_string(pending).map_err(|error| launch_file_error(&path, error))?;
        let tmp = path.with_extension("tmp");
        write_private(&tmp, &text).map_err(|error| launch_file_error(&tmp, error))?;
        std::fs::rename(&tmp, &path).map_err(|error| launch_file_error(&path, error))
    }

    fn forget_pending_open(&self, worker: &WorkerId) -> Result<(), Error> {
        let path = self.pending_open_path(worker);
        std::fs::remove_file(&path).map_err(|error| launch_file_error(&path, error))
    }

    fn open_held(&self, worker: &WorkerId, why: &str) -> Error {
        Error::Driver(format!(
            "opening Worker {} could not be confirmed ({why}); inspect its terminal on this Host. \
             Remove {} only after verifying the terminal did not start or has been closed",
            worker.0,
            self.pending_open_path(worker).display()
        ))
    }

    async fn list_confirming_opens(
        &self,
        pending: &mut BTreeMap<WorkerId, PendingOpen>,
        late: &mut Option<Error>,
    ) -> Result<Vec<Terminal>, Error> {
        let terminals = self.driver(D::list).await.map_err(|error| {
            if let Some(worker) = pending.keys().next() {
                self.open_held(worker, &error.to_string())
            } else {
                error
            }
        })?;
        if pending.is_empty() {
            return Ok(terminals);
        }
        // Discover exits even offline; only refresh_bearers restores authority after reconciling with the Factory.
        for terminal in &terminals {
            let Some(worker) = worker_of(terminal) else {
                continue;
            };
            let Some(entry) = pending.get(&worker) else {
                continue;
            };
            if entry.preparation.is_some()
                || terminal.name != terminal_name(&worker)
                || !same_directory(&terminal.cwd, &entry.cwd)
            {
                continue;
            }
            if entry.worktree {
                self.confirm_worktree(&worker, &entry.cwd)?;
            }
            self.forget_pending_open(&worker)?;
            pending.remove(&worker);
        }
        if let Some((worker, _)) = pending
            .iter()
            .find(|(_, entry)| entry.preparation.is_none())
        {
            late.get_or_insert_with(|| {
                self.open_held(worker, "no terminal with a trusted identity")
            });
        }
        Ok(terminals)
    }

    /// Open Workers whose start was recorded but whose terminal is absent, unless a launch remains unconfirmed.
    async fn adopt(&self, pending: &BTreeMap<WorkerId, PendingOpen>) -> Result<(), Error> {
        let running = self.store(S::running).await?;
        if running.is_empty() {
            return Ok(());
        }
        let exited = self.store(S::exited).await?;
        let user = self.agent_user.clone();
        let preparing: BTreeSet<_> = pending.keys().cloned().collect();
        let present: BTreeSet<WorkerId> = self
            .driver(move |driver| {
                Ok(driver
                    .list()?
                    .iter()
                    .filter_map(|terminal| {
                        let worker = worker_of(terminal)?;
                        if !preparing.contains(&worker)
                            && !Worktrees::resumable(&terminal.cwd)
                            && Worktrees::review_pinned(
                                &terminal.cwd,
                                &terminal.name,
                                user.as_deref(),
                            ) == Ok(true)
                        {
                            drop(Worktrees::started_as(&terminal.cwd, user.as_deref()));
                        }
                        Some(worker)
                    })
                    .collect())
            })
            .await?;
        let mut first = None;
        for known in running {
            if !pending.contains_key(&known.worker)
                && !exited.contains(&known.worker)
                && !present.contains(&known.worker)
                && !self
                    .pending_open_path(&known.worker)
                    .with_extension("run")
                    .try_exists()
                    .map_err(|why| Error::Store(why.to_string()))?
                && self.retry_due(&known.worker)
            {
                self.revoke(&known.worker);
                if let Err(error) = self.start(&known.worker, Some(&known)).await
                    && !matches!(error, Error::WaitingForHost)
                {
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Report a failure to confirm the Worker's launch once per reason. An ordinary failure can be retried; an unconfirmed open is held.
    async fn start(&self, worker: &WorkerId, known: Option<&Known>) -> Result<TerminalId, Error> {
        let opened = self.open(worker, known).await;
        match &opened {
            Ok(_) => {
                self.local().start_failed.remove(worker);
            }
            Err(Error::Driver(why)) => self.report_start_failure(worker, why).await?,
            Err(_) => {}
        }
        opened
    }

    async fn report_start_failure(&self, worker: &WorkerId, reason: &str) -> Result<(), Error> {
        if self
            .local()
            .start_failed
            .get(worker)
            .is_some_and(|last| last == reason)
        {
            return Ok(());
        }
        let body = serde_json::json!({"worker": worker.0, "reason": reason}).to_string();
        let at = clock::now_ms();
        self.store(move |store| store.record_event("worker_start_failed", &body, at))
            .await?;
        self.local()
            .start_failed
            .insert(worker.clone(), reason.to_owned());
        Ok(())
    }

    async fn open(&self, worker: &WorkerId, known: Option<&Known>) -> Result<TerminalId, Error> {
        let path = self.pending_open_path(worker);
        if path
            .try_exists()
            .map_err(|error| launch_file_error(&path, error))?
        {
            return Err(self.open_held(worker, "no terminal with a trusted identity"));
        }
        let mut launched = self.launch(worker, known).await?;
        agent_files::create_dir_all(self.agent_user.as_deref(), &launched.directory)
            .map_err(|error| launch_file_error(&launched.directory, error))?;
        if self.agent_state.is_some()
            && let Some(known) = known
        {
            self.begin_preparation(known, launched).await?;
            return Err(Error::WaitingForHost);
        }
        let mut open = self.agent_open(worker, known, &mut launched)?;
        let pending = PendingOpen {
            worker: worker.0.clone(),
            cwd: open.cwd.clone(),
            worktree: launched.worktree,
            preparation: None,
        };
        let review = launched.verify_checkout && launched.worktree;
        self.grant_launch(worker, known, &mut open, &launched)
            .await?;
        let binding = launched.binding.filter(|_| pending.worktree);
        self.open_prepared(worker, open, &pending, binding, review)
            .await
    }

    fn agent_open(
        &self,
        worker: &WorkerId,
        known: Option<&Known>,
        launched: &mut Launched,
    ) -> Result<Open, Error> {
        let mut env = launch_env(self.agent_user.as_deref(), worker, known)?;
        let mut labels = BTreeMap::from([("worker".to_owned(), worker.0.clone())]);
        if let Some(known) = known {
            labels.insert("command".to_owned(), known.id.0.to_string());
        }
        let argv = std::mem::take(&mut launched.argv);
        env.append(&mut launched.env);
        if launched.kind.is_none() {
            labels.insert("custom-program".to_owned(), "true".to_owned());
        }
        labels.insert(
            "mcp-read-only".to_owned(),
            launched.verify_checkout.to_string(),
        );
        Ok(Open {
            name: terminal_name(worker),
            argv,
            cwd: launched.directory.clone(),
            env,
            labels,
        })
    }

    async fn grant_launch(
        &self,
        worker: &WorkerId,
        known: Option<&Known>,
        open: &mut Open,
        launched: &Launched,
    ) -> Result<(), Error> {
        if let Some(mcp) = &self.settings.mcp {
            // Each run of an Agent has a bearer of its own: those of an earlier run are over with it.
            mcp.tokens.revoke(worker);
            let tools = match &launched.tools {
                Some(said) => served(said.clone(), mcp),
                None => by_role(known, mcp),
            };
            let checkout = if let Some(binding) = &launched.binding
                && launched.worktree
                && (launched.verify_checkout || self.git.is_some())
            {
                self.checked_worktree(worker, &open.cwd, &binding.project)
                    .await?
            } else {
                None
            };
            let file = self.give_bearer(worker, mcp, &tools, launched.verify_checkout, checkout)?;
            let kind = launched.kind.as_deref().and_then(AgentKind::from_name);
            if matches!(kind, Some(AgentKind::Agy | AgentKind::Freehand)) {
                let bearer = self.read_agent_text(&file, 4096)?;
                let token = bearer.trim();
                if kind == Some(AgentKind::Agy) {
                    if let Err(error) = agent::prepare_agy_plugin_as(
                        self.agent_user.as_deref(),
                        &open.cwd,
                        &mcp.url,
                        token,
                        &tools,
                    ) {
                        self.revoke(worker);
                        return Err(Error::Driver(format!("{}: {error}", open.cwd.display())));
                    }
                    let plugin_dir = open.cwd.join(".agents").join("plugins").join("jidoka");
                    drop(std::fs::write(
                        self.agy_plugin_record(worker),
                        plugin_dir.display().to_string(),
                    ));
                } else {
                    let home = self.freehand_home(worker);
                    let host = agent_files::home(self.agent_user.as_deref())
                        .ok()
                        .map(|dir| dir.join(".freehand"));
                    agent::prepare_freehand_home_as(
                        self.agent_user.as_deref(),
                        &home,
                        host.as_deref(),
                        &mcp.url,
                        token,
                    )
                    .map_err(|error| Error::Driver(format!("{}: {error}", home.display())))?;
                }
            }
            open.env
                .insert("JIDOKA_MCP_URL".to_owned(), mcp.url.clone());
            open.env
                .insert("JIDOKA_BEARER_FILE".to_owned(), file.display().to_string());
            self.attach_wrq_env(open, worker, &mcp.url, &file);
        }
        Ok(())
    }

    async fn open_prepared(
        &self,
        worker: &WorkerId,
        open: Open,
        pending: &PendingOpen,
        binding: Option<WorkerBinding>,
        review: bool,
    ) -> Result<TerminalId, Error> {
        // The Agent can start before its terminal identity is recoverable after a restart.
        if let Err(error) = self.record_pending_open(worker, pending) {
            self.revoke(worker);
            return Err(error);
        }
        if let (Some(git), Some(binding)) = (&self.git, binding) {
            git.bind(worker.clone(), binding);
        }
        let driver = Arc::clone(&self.driver);
        let user = self.agent_user.clone();
        let opened = tokio::task::spawn_blocking(move || {
            if review {
                open_review(driver.as_ref(), &open, user.as_deref())
            } else {
                driver.open(&open)
            }
        })
        .await
        .unwrap_or_else(|error| Err(DriverError::UnconfirmedOpen(error.to_string())));
        match opened {
            Ok(terminal) if pending.preparation.is_some() => Ok(terminal),
            Ok(terminal) => {
                if pending.worktree {
                    self.confirm_worktree(worker, &pending.cwd)?;
                }
                self.forget_pending_open(worker)?;
                Ok(terminal)
            }
            Err(DriverError::UnconfirmedOpen(_)) if pending.preparation.is_some() => {
                Err(Error::WaitingForHost)
            }
            Err(error @ DriverError::UnconfirmedOpen(_)) => {
                Err(self.open_held(worker, &error.to_string()))
            }
            Err(error) => {
                if let Some(prep) = &pending.preparation {
                    self.abandon(worker, prep, None).await?;
                } else {
                    self.forget_pending_open(worker)?;
                    self.revoke(worker);
                }
                Err(Error::Driver(error.to_string()))
            }
        }
    }

    fn confirm_worktree(&self, worker: &WorkerId, path: &Path) -> Result<(), Error> {
        Worktrees::started_as(path, self.agent_user.as_deref())
            .and_then(|()| clone_routes::confirm_worktree(&self.settings.work_dir, path, worker))
            .map_err(|error| launch_file_error(path, error))
    }

    fn attach_wrq_env(
        &self,
        open: &mut Open,
        worker: &WorkerId,
        mcp_url: &str,
        bearer_file: &std::path::Path,
    ) {
        if let Some(loopback_base) = mcp_url.strip_suffix("/mcp") {
            let bin_dir = self.wrq_bin_dir(worker);
            let user = self.agent_user.as_deref();
            let real_wrq = agent_files::which(user, "wrq");
            crate::wrq_proxy::install_wrq_env_as(
                user,
                &mut open.env,
                &bin_dir,
                loopback_base,
                bearer_file,
                real_wrq.as_deref(),
                self.wrq_proxy_enabled,
            );
        }
    }

    async fn write_launch_brief(
        &self,
        worker: &WorkerId,
        mut text: String,
        review_worktree: Option<&std::path::Path>,
    ) -> Result<(PathBuf, Option<String>), Error> {
        let mut review_head = None;
        if let (Some(directory), Some(worktrees)) = (review_worktree, self.worktrees.as_ref()) {
            let directory = directory.to_owned();
            let worktrees = worktrees.clone();
            let head = tokio::task::spawn_blocking(move || worktrees.head(&directory))
                .await
                .map_err(|error| Error::Driver(error.to_string()))?
                .map_err(Error::Driver)?;
            text.push_str("\n\n## Worktree commit\n\nThe Outpost opened this Worktree at `");
            text.push_str(&head);
            text.push_str("`. If you report a review of this commit with `done`, copy the full SHA into `head_sha`.\n");
            review_head = Some(head);
        }
        let file = self.brief_file(worker);
        agent_files::create_dir_all(self.agent_user.as_deref(), self.agent_asset_dir())
            .map_err(|error| launch_file_error(self.agent_asset_dir(), error))?;
        agent_files::write(self.agent_user.as_deref(), &file, text.as_bytes(), false)
            .map_err(|error| Error::Driver(format!("{}: {error}", file.display())))?;
        Ok((file, review_head))
    }

    async fn launch_program(
        &self,
        worker: &WorkerId,
        known: Option<&Known>,
    ) -> Result<Launched, Error> {
        let brief = self.program_brief(worker).await?;
        if brief.as_ref().is_some_and(verify_checkout) {
            return Err(Error::Driver(
                "a program after `--` cannot enforce a read_only Role or review checkout"
                    .to_owned(),
            ));
        }
        let (directory, binding, _) = self.directory(worker, known, brief.as_ref()).await?;
        Ok(Launched {
            argv: self.settings.agent.clone(),
            env: BTreeMap::new(),
            tools: None,
            kind: None,
            review_head: None,
            directory,
            worktree: binding.is_some(),
            binding,
            verify_checkout: false,
        })
    }

    /// The program of the Agent of a Worker, with its arguments and environment: the program the Outpost was given, or, when it was given
    /// none, the Agent of the kind the Factory says the Worker is, started with its Brief and the Outpost's MCP endpoint.
    async fn launch(&self, worker: &WorkerId, known: Option<&Known>) -> Result<Launched, Error> {
        if !self.settings.agent.is_empty() {
            return self.launch_program(worker, known).await;
        }
        let Some(mcp) = &self.settings.mcp else {
            return Err(Error::Driver(
                "an Agent of a kind needs the MCP endpoint of the Outpost (--mcp-bind), or a program after `--`".to_owned(),
            ));
        };
        let brief = self
            .link
            .read_brief(read_brief::Request {
                id: worker.0.clone(),
            })
            .await
            .map_err(|error| link(&error))?;
        let kind = AgentKind::from_name(&brief.kind.0)
            .ok_or_else(|| Error::Driver(format!("this Outpost cannot run {}", brief.kind.0)))?;
        let read_only = brief.read_only.unwrap_or(false);
        if read_only && !agent::supports_read_only(kind) {
            return Err(Error::Driver(format!(
                "{} cannot enforce read_only",
                kind.name()
            )));
        }
        if self.agent_state.is_some() && self.local().pins.path(kind).is_none() {
            return Err(Error::WaitingForHost);
        }
        let (directory, binding, default) = self.directory(worker, known, Some(&brief)).await?;
        let worktree = binding.is_some();
        check_mcp_clash(kind, &directory, self.agent_user.as_deref(), None)?;
        let verify_checkout = verify_checkout(&brief);
        let review_worktree = (verify_checkout && worktree).then_some(directory.as_path());
        let (file, review_head) = self
            .write_launch_brief(worker, brief.text, review_worktree)
            .await?;
        let program = agent_files::helper()
            .map_err(|error| Error::Driver(format!("the Outpost's own program: {error}")))?;
        let helper = format!(
            "{} header --file {}",
            quoted(&program.display().to_string()),
            quoted(&self.bearer_file(worker).display().to_string())
        );
        // Pi is given the endpoint by a file it loads for this one run, and its Session is the one of the issue and Role.
        let extension = self
            .agent_asset_dir()
            .join(format!("{}.pi.mjs", terminal_name(worker)));
        if kind == AgentKind::Pi {
            let content = agent::pi_extension(&mcp.url, &format!("{helper} --raw"));
            agent_files::write(
                self.agent_user.as_deref(),
                &extension,
                content.as_bytes(),
                false,
            )
            .map_err(|error| Error::Driver(format!("{}: {error}", extension.display())))?;
        }
        let session = known.map_or_else(
            || terminal_name(worker),
            |known| terminal_name(&WorkerId(format!("{}-{}", known.issue, known.role))),
        );
        let (bearer_file, freehand_home) = (self.bearer_file(worker), self.freehand_home(worker));
        let hooks_dir = self.trailer_hooks_dir(binding.as_ref(), default);
        let hooks_dir = hooks_dir.await;
        let (argv, env) = agent::command(
            kind,
            &Launch {
                mcp_url: &mcp.url,
                bearer_helper: &helper,
                bearer_file: &bearer_file,
                brief: &file,
                resume: worktree && Worktrees::resumable(&directory),
                session: &session,
                extension: &extension,
                freehand_home: &freehand_home,
                directory: &directory,
                telemetry: mcp.url.strip_suffix("/mcp"),
                worker: &worker.0,
                model: brief.model.as_deref(),
                effort: brief.effort.as_deref(),
                subscription: brief.subscription.as_deref(),
                read_only,
                git_hooks_dir: hooks_dir.as_deref(),
            },
        );
        Ok(Launched {
            argv,
            env,
            tools: Some(brief.tools),
            kind: Some(kind.name().to_owned()),
            review_head,
            directory,
            worktree,
            binding,
            verify_checkout,
        })
    }

    async fn trailer_hooks_dir(
        &self,
        binding: Option<&WorkerBinding>,
        default: Option<String>,
    ) -> Option<PathBuf> {
        let (git, binding, tip) = (Arc::clone(self.git.as_ref()?), binding?, default?);
        let project = binding.project.clone();
        let hooks_root = self.agent_asset_dir().join("hooks");
        let user = self.agent_user.clone();
        tokio::task::spawn_blocking(move || {
            let strip = git
                .mirrors()
                .read_snapshot_file(&project, &tip, crate::teardown::TEARDOWN_FILE)
                .ok()
                .flatten()
                .is_some_and(|raw| crate::teardown::parse_config(&raw).strip_ai_trailers);
            if strip {
                crate::teardown::ensure_trailer_hook_dir_as(&hooks_root, user.as_deref()).ok()
            } else {
                None
            }
        })
        .await
        .ok()
        .flatten()
    }

    fn retiring(&self, worker: &WorkerId) -> Option<WorkerBinding> {
        self.git.as_ref()?.binding(worker)
    }

    async fn active_worktrees(
        &self,
        pending: impl Iterator<Item = PathBuf>,
    ) -> Result<BTreeSet<PathBuf>, Error> {
        let mut active: BTreeSet<PathBuf> = self
            .driver(|driver| {
                Ok(driver
                    .list()?
                    .into_iter()
                    .filter(|terminal| terminal.state == jidoka_outpost_driver::State::Running)
                    .map(|terminal| terminal.cwd)
                    .collect())
            })
            .await?;
        active.extend(pending);
        if let Some(git) = &self.git {
            active.extend(git.bound_worktrees());
        }
        let canonical: Vec<_> = active
            .iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect();
        active.extend(canonical);
        Ok(active)
    }

    async fn retire_binding(&self, binding: WorkerBinding) {
        if let Err(error) = self
            .retire_worktree(
                &binding.worktree,
                Some(&binding.project),
                &WorktreeHolds::default(),
                &mut BTreeMap::new(),
            )
            .await
        {
            tracing::warn!(worktree = %binding.worktree.display(), %error, "leaving the Worktree in place");
        }
    }

    async fn worktree_is_active(&self, worktree: &Path) -> Result<bool, Error> {
        let pending = self.pending_opens()?;
        let active = self
            .active_worktrees(pending.into_values().map(|pending| pending.cwd))
            .await?;
        let canonical = worktree.canonicalize().ok();
        Ok(active.iter().any(|cwd| {
            cwd.starts_with(worktree)
                || canonical.as_ref().is_some_and(|path| cwd.starts_with(path))
        }))
    }

    async fn retire_worktree(
        &self,
        worktree: &Path,
        worker_project: Option<&str>,
        held: &WorktreeHolds,
        defaults: &mut BTreeMap<PathBuf, Option<String>>,
    ) -> Result<bool, Error> {
        let (Some(git), Some(trees)) = (&self.git, &self.worktrees) else {
            return Ok(false);
        };
        let state = &self.settings.work_dir;
        let Some(route) = clone_routes::worktree(state, worktree)
            .map_err(|why| launch_file_error(worktree, why))?
        else {
            return Ok(false);
        };
        let Some(project) = clone_routes::project(state, &route.clone)
            .map_err(|why| launch_file_error(worktree, why))?
        else {
            return Ok(false);
        };
        if (route.started_worker.is_none() && route.preparing_worker.is_none())
            || held.protects(&route)
            || worker_project.is_some_and(|expected| expected != project)
        {
            return Ok(false);
        }
        if self.worktree_is_active(worktree).await? {
            return Ok(false);
        }
        let tip = if let Some(known) = defaults.get(&route.clone) {
            known.clone()
        } else {
            let result = self
                .refresh_retirement_tip(git, trees, &route, &project)
                .await;
            defaults.insert(route.clone.clone(), result.as_ref().ok().cloned());
            Some(result?)
        };
        let Some(tip) = tip else { return Ok(false) };
        let git = Arc::clone(git);
        let trees = trees.clone();
        let state = state.clone();
        let swept = worker_project.is_none();
        if self.worktree_is_active(worktree).await? {
            return Ok(false);
        }
        tokio::task::spawn_blocking(move || git.with_clone(&route.clone, || {
            let matches = || trees.checkout_metadata(&route.clone, &route.worktree)
                .is_ok_and(|checked| checked.as_ref() == Some(&route.git_dir));
            if !matches() || git.is_worktree_bound(&route.worktree) {
                return Ok(false);
            }
            let mirror = git.mirrors();
            let program = mirror.git_program();
            let user = mirror.agent_user();
            if swept && (crate::teardown::worktree_has_holders(&route.worktree, user)?
                || crate::teardown::inspect_leftovers_as(program, &route.worktree, &tip, user, Some(&route.git_dir))?
                    != crate::teardown::Leftovers::Clean)
            {
                return Ok(false);
            }
            let config = mirror.read_snapshot_file(&project, &tip, crate::teardown::TEARDOWN_FILE)
                .map_err(|error| error.to_string())?
                .map(|raw| crate::teardown::parse_config(&raw)).unwrap_or_default();
            let report = crate::teardown::retire_in(program, &route.worktree, &config, user, &tip, Some(&route.git_dir));
            if report.has_warnings() {
                tracing::warn!(worktree = %route.worktree.display(), ?report, "leaving Worktree with cleanup warnings");
                return Ok(false);
            }
            if !matches() || git.is_worktree_bound(&route.worktree) {
                return Ok(false);
            }
            let removed = crate::teardown::remove_from_repo(program, &route.clone, &route.worktree, &tip,
                user, Some(&route.git_dir), route.branch.as_deref())?;
            if removed {
                clone_routes::forget_worktree(&state, &route.worktree).map_err(|error| error.to_string())?;
            }
            Ok(removed)
        })).await.map_err(|error| Error::Driver(error.to_string()))?.map_err(Error::Driver)
    }

    async fn refresh_retirement_tip(
        &self,
        git: &Arc<WorkerGit>,
        trees: &Worktrees,
        route: &clone_routes::WorktreeRoute,
        project: &str,
    ) -> Result<String, Error> {
        let url = self.mirror_route(project).await?;
        let ssh = url.starts_with("ssh://");
        let (git, trees) = (Arc::clone(git), trees.clone());
        let (clone, path, metadata) = (
            route.clone.clone(),
            route.worktree.clone(),
            route.git_dir.clone(),
        );
        let project = project.to_owned();
        let result = tokio::task::spawn_blocking(move || {
            git.with_clone(&clone, || {
                if trees
                    .checkout_metadata(&clone, &path)
                    .map_err(MirrorError::Git)?
                    .as_ref()
                    != Some(&metadata)
                    || !git.mirrors().isolated_clone(&project, &clone)?
                {
                    return Err(MirrorError::Git(
                        "Worktree or Clone identity changed".to_owned(),
                    ));
                }
                git.with_route(&project, |url| {
                    git.mirrors()
                        .refresh_default(&project, url, &path, &metadata)
                })
            })
        })
        .await
        .map_err(|error| Error::Driver(error.to_string()))?;
        if ssh && let Some(worker) = &route.started_worker {
            let worker = WorkerId(worker.clone());
            match &result {
                Ok(_) => self.report_forge_host_key(&worker, None).await?,
                Err(error @ MirrorError::HostKeyMismatch(_)) => {
                    self.report_forge_host_key(&worker, Some(&error.to_string()))
                        .await?;
                }
                Err(_) => {}
            }
        }
        result.map_err(|error| Error::Driver(error.to_string()))
    }

    /// The Host of this Outpost with this name, if the Factory named one and this Outpost has it.
    fn known_host(&self, name: Option<&str>) -> Option<&Host> {
        let name = name?;
        self.provided
            .as_ref()?
            .hosts
            .iter()
            .find(|host| host.name == name)
    }

    async fn reclaim_host(&self, known: &Known) -> Result<&Host, Error> {
        match self
            .link
            .claim(claim::Request {
                id: known.id.0.to_string(),
            })
            .await
        {
            Ok(_) => {}
            Err(LinkError::Refused(claim::Refusal::Status409(wire::Anon1 {
                reason: wire::RefusalReason::NoHost,
            }))) => return Err(Error::WaitingForHost),
            Err(LinkError::Refused(_)) => {
                return Err(Error::Driver(
                    "the Factory refused to reassign this Worker's Host".to_owned(),
                ));
            }
            Err(error) => return Err(link(&error)),
        }
        let brief = self.program_brief(&known.worker).await?;
        self.known_host(brief.as_ref().and_then(|brief| brief.host.as_deref()))
            .ok_or(Error::WaitingForHost)
    }

    async fn mirror_route(&self, project: &str) -> Result<String, Error> {
        let git = self
            .git
            .as_ref()
            .ok_or_else(|| Error::Driver("this Outpost has no Mirror configured".to_owned()))?;
        git.refresh_route(&self.link, project)
            .await
            .map(|route| route.ssh_url)
            .map_err(|error| Error::Driver(error.to_string()))
    }

    async fn worktree_base(&self, known: &Known, host: Option<&Host>) -> Result<PathBuf, Error> {
        let host = if self.agent_user.is_some() && host.is_none() {
            Some(self.reclaim_host(known).await?)
        } else {
            host
        };
        let base = host.map_or(self.agent_asset_dir(), |host| host.dir.as_path());
        std::path::absolute(base).map_err(|error| Error::Driver(error.to_string()))
    }

    fn check_pending_worktree(
        &self,
        pending: &BTreeMap<WorkerId, PendingOpen>,
        worktrees_dir: &Path,
        name: &str,
    ) -> Result<(), Error> {
        for (owner, pending) in pending {
            if pending.worktree
                && pending
                    .cwd
                    .parent()
                    .is_some_and(|parent| same_directory(parent, worktrees_dir))
                && pending
                    .cwd
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|file| file.split('.').next() == Some(name))
            {
                return Err(self.open_held(owner, "its Worktree may still be in use"));
            }
        }
        Ok(())
    }

    async fn directory(
        &self,
        worker: &WorkerId,
        known: Option<&Known>,
        brief: Option<&wire::Brief>,
    ) -> Result<(PathBuf, Option<WorkerBinding>, Option<String>), Error> {
        let host = self.known_host(brief.and_then(|brief| brief.host.as_deref()));
        let (Some(worktrees), Some(known), Some(repository)) = (
            &self.worktrees,
            known,
            brief.and_then(|brief| brief.repository.as_ref()),
        ) else {
            if self.agent_user.is_some()
                && self.worktrees.is_some()
                && known.is_some_and(|known| !is_coordinator(known))
            {
                return Err(Error::Driver(
                    "the Factory did not provide the Project's Worktree binding".to_owned(),
                ));
            }
            let base = host.map_or(self.agent_asset_dir(), |host| host.dir.as_path());
            return Ok((base.join(terminal_name(worker)), None, None));
        };
        let base = self.worktree_base(known, host).await?;
        let name = terminal_name(&WorkerId(format!("{}-{}", known.issue, known.role)));
        let worktrees_dir = base.join("worktrees");
        let dir = worktrees_dir.join(&name);
        let pending = self.pending_opens()?;
        self.check_pending_worktree(&pending, &worktrees_dir, &name)?;
        let project = project_of(known);
        let url = self.mirror_route(project).await?;
        let (clone, alternate) = clone_path(
            worktrees,
            &self.settings.work_dir,
            &base,
            &dir,
            project,
            &repository.url,
        )?;
        let git =
            Arc::clone(self.git.as_ref().ok_or_else(|| {
                Error::Driver("this Outpost has no Mirror configured".to_owned())
            })?);
        let active = self
            .active_worktrees(pending.into_values().map(|pending| pending.cwd))
            .await?;
        let trees = worktrees.clone();
        let state = self.settings.work_dir.clone();
        let request = WorktreeRequest {
            project: project.to_owned(),
            clone,
            dir: alternate.unwrap_or(dir),
            legacy_url: repository.url.clone(),
            branch: repository.branch.clone(),
            worker: worker.clone(),
            role: known.role.clone(),
            fresh: repository.fresh == Some(true),
            verify_checkout: brief.is_some_and(verify_checkout),
        };
        let result = tokio::task::spawn_blocking(move || {
            prepare_worktree(&state, &git, &trees, &request, &active)
        })
        .await
        .map_err(|error| Error::Driver(error.to_string()))?;
        let prepared = self
            .report_worktree_preparation(worker, &url, result)
            .await?;
        let binding = worker_binding(known, repository, prepared.tree.clone(), url);
        Ok((prepared.tree, Some(binding), prepared.default))
    }

    async fn report_worktree_preparation(
        &self,
        worker: &WorkerId,
        url: &str,
        result: Result<PreparedWorktree, MirrorError>,
    ) -> Result<PreparedWorktree, Error> {
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error @ MirrorError::HostKeyMismatch(_)) => {
                let reason = error.to_string();
                self.report_forge_host_key(worker, Some(&reason)).await?;
                return Err(Error::Driver(reason));
            }
            Err(error) => return Err(Error::Driver(error.to_string())),
        };
        if prepared.default.is_some() && url.starts_with("ssh://") {
            self.report_forge_host_key(worker, None).await?;
        }
        if let Some(reason) = &prepared.warning {
            let body = serde_json::json!({"worker":worker.0, "reason":reason}).to_string();
            self.store(move |store| {
                store.record_event("worker_start_failed", &body, clock::now_ms())
            })
            .await?;
        }
        Ok(prepared)
    }

    async fn report_forge_host_key(
        &self,
        worker: &WorkerId,
        reason: Option<&str>,
    ) -> Result<(), Error> {
        let (kind, body) = if let Some(reason) = reason {
            (
                "forge_host_key_mismatch",
                serde_json::json!({"worker": worker.0, "reason": reason}),
            )
        } else {
            (
                "forge_host_key_verified",
                serde_json::json!({"worker": worker.0}),
            )
        };
        self.store(move |store| store.record_event(kind, &body.to_string(), clock::now_ms()))
            .await
            .map(drop)
    }

    /// The Brief of a Worker, asked for when the Outpost was given a program of its own and so does not read it to start an Agent, but has Hosts
    /// or makes Worktrees, which the Brief says where. A Worker with no Brief has none.
    async fn program_brief(&self, worker: &WorkerId) -> Result<Option<wire::Brief>, Error> {
        if self.provided.is_none() && self.worktrees.is_none() {
            return Ok(None);
        }
        match self
            .link
            .read_brief(read_brief::Request {
                id: worker.0.clone(),
            })
            .await
        {
            Ok(brief) => Ok(Some(brief)),
            Err(LinkError::Refused(_)) => Ok(None),
            Err(error) => Err(link(&error)),
        }
    }

    /// Ask the Factory for the authorization of the Manager of this Outpost's owner on `projects` for `minutes` from the owner's approval on
    /// the Factory's consent page. The request's id is what the token is asked for with.
    ///
    /// # Errors
    /// [`Error::Link`] when the Factory cannot be reached, [`Error::Contract`] when it does not take the request.
    pub async fn ask_for_manager(
        &self,
        projects: Vec<String>,
        minutes: u32,
    ) -> Result<String, Error> {
        let minutes =
            i32::try_from(minutes).map_err(|error| Error::Contract(format!("minutes: {error}")))?;
        match self
            .link
            .ask_for_manager(ask_for_manager::Request {
                body: wire::ManagerAsk { projects, minutes },
            })
            .await
        {
            Ok(asked) => Ok(asked.id),
            Err(LinkError::Refused(ask_for_manager::Refusal::Status409(refused))) => {
                Err(Error::Contract(refused.message))
            }
            Err(error) => Err(link(&error)),
        }
    }

    /// Take the token of an approved request, once.
    ///
    /// # Errors
    /// [`Error::Link`] when the Factory cannot be reached.
    pub async fn take_manager_token(&self, id: &str) -> Result<Token, Error> {
        match self
            .link
            .take_manager_token(take_manager_token::Request { id: id.to_owned() })
            .await
        {
            Ok(given) => Ok(Token::Given(given.token)),
            Err(LinkError::Refused(take_manager_token::Refusal::Status409(refused))) => {
                Ok(match refused.reason {
                    wire::ManagerTokenWait::Pending => Token::Pending,
                    wire::ManagerTokenWait::Denied => Token::Denied,
                    wire::ManagerTokenWait::Gone => Token::Gone,
                })
            }
            Err(error) => Err(link(&error)),
        }
    }

    /// The Manager replies to the Message with the number `message`, with the token that authorizes it: the Factory checks it on this call.
    ///
    /// # Errors
    /// [`Error::Link`] when the Factory cannot be reached, [`Error::Contract`] when it refuses the token or the reply.
    pub async fn manager_reply(
        &self,
        token: &str,
        message: u64,
        body: &str,
    ) -> Result<wire::RequestAnswered, Error> {
        match self
            .link
            .manager_reply(manager_reply::Request {
                message: message.to_string(),
                body: wire::ManagerSays {
                    token: token.to_owned(),
                    body: body.to_owned(),
                    head_sha: None,
                },
            })
            .await
        {
            Ok(answered) => Ok(answered),
            Err(LinkError::Refused(manager_reply::Refusal::Status403)) => Err(Error::Contract(
                "the Factory knows no such token for this Outpost, or it has run out".to_owned(),
            )),
            Err(LinkError::Refused(manager_reply::Refusal::Status409)) => Err(Error::Contract(
                "the Message is not one the Manager may reply to".to_owned(),
            )),
            Err(error) => Err(link(&error)),
        }
    }

    /// Say which kinds of Agent, model capabilities, and real Subscription quota reports this Outpost provides.
    async fn advertise(&self) -> Result<(), Error> {
        const QUOTA_PROBE_INTERVAL_MS: i64 = 60_000;
        let revision = self.local().pins.revision;
        let (kinds, hosts, capabilities, quotas) = if self.manager_only {
            (Vec::new(), Some(Vec::new()), Some(Vec::new()), None)
        } else {
            let kinds: Vec<_> = {
                let local = self.local();
                self.advertised
                    .iter()
                    .filter(|kind| self.agent_state.is_none() || local.pins.path(**kind).is_some())
                    .map(|kind| wire::AgentKind(kind.name().to_owned()))
                    .collect()
            };
            let capabilities =
                (self.agent_state.is_some() || !self.capabilities.is_empty()).then(|| {
                    self.capabilities
                        .iter()
                        .filter(|cap| kinds.iter().any(|k| k.0 == cap.kind.name()))
                        .map(|cap| wire::AdvertisedCapability {
                            host: cap.host.clone(),
                            kind: wire::AgentKind(cap.kind.name().to_owned()),
                            model: cap.model.clone(),
                            subscription: cap.subscription.clone(),
                        })
                        .collect()
                });
            let quotas = if self.quota_probes.is_empty() {
                None
            } else {
                let now = clock::now_ms();
                let needs_refresh = self
                    .local()
                    .last_quota_probe_ms
                    .is_none_or(|last| now.saturating_sub(last) >= QUOTA_PROBE_INTERVAL_MS);
                if needs_refresh {
                    let probes = self.quota_probes.clone();
                    let agy = self.local().pins.path(AgentKind::Agy).map(str::to_owned);
                    let user = self.agent_user.clone();
                    let reports = tokio::task::spawn_blocking(move || {
                        probes
                            .iter()
                            .filter_map(|spec| {
                                run_probe_with_bin_as(spec, now, agy.as_deref(), user.as_deref())
                            })
                            .map(|report| wire::QuotaReport {
                                subscription: report.subscription.0,
                                utilization_pct: u32::from(report.utilization_pct),
                                window: report.window,
                                resets_at_ms: report.resets_at_ms,
                                cooldown_until_ms: report.cooldown_until_ms,
                                reported_at_ms: report.reported_at_ms,
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                    .map_err(|error| Error::Driver(error.to_string()))?;
                    let mut local = self.local();
                    local.last_quota_probe_ms = Some(now);
                    local.cached_quotas = reports;
                }
                let cached = self.local().cached_quotas.clone();
                (!cached.is_empty()).then_some(cached)
            };
            let hosts = self.sample_hosts().await?;
            (kinds, hosts, capabilities, quotas)
        };
        self.link
            .advertise(advertise::Request {
                body: wire::Advertised {
                    pin_revision: revision,
                    explicit_program: revision.map(|_| !self.settings.agent.is_empty()),
                    kinds,
                    hosts,
                    capabilities,
                    quotas,
                    version: Some(crate::update::outpost_version().to_owned()),
                    build_sha: crate::update::outpost_build_sha().map(str::to_owned),
                },
            })
            .await
            .map_err(|error| link(&error))?;
        self.local().pins.advertised(revision);
        Ok(())
    }

    async fn sample_hosts(&self) -> Result<Option<Vec<wire::HostSlots>>, Error> {
        let Some(provided) = &self.provided else {
            return Ok(self.agent_user.as_ref().map(|_| Vec::new()));
        };
        let host_list = provided.hosts.clone();
        let vitals_probe = Arc::clone(&provided.vitals);
        let sampled = tokio::task::spawn_blocking(move || {
            host_list
                .into_iter()
                .map(|host| {
                    let v = vitals_probe.sample(&host);
                    let vitals = (v.avail_ram_mb.is_some()
                        || v.free_disk_mb.is_some()
                        || v.cpu_load_pct.is_some())
                    .then_some(wire::HostVitals {
                        avail_ram_mb: v.avail_ram_mb,
                        free_disk_mb: v.free_disk_mb,
                        cpu_load_pct: v.cpu_load_pct,
                    });
                    wire::HostSlots {
                        name: host.name,
                        slots: host.slots,
                        vitals,
                    }
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|error| Error::Driver(format!("vitals probe task failed: {error}")))?;
        Ok(Some(sampled))
    }

    /// Look at each Host: one that has a fault it did not, or none it did, or that is looked at for the first time, is an Event, `host_fault`
    /// with the reason or `host_clear`. A restart tells the Factory again, so that a Host that was mended while the Outpost was down is open
    /// to work again.
    async fn check_hosts(&self) -> Result<(), Error> {
        let Some(provided) = &self.provided else {
            return Ok(());
        };
        for host in &provided.hosts {
            let (probe, looked) = (Arc::clone(&provided.probe), host.clone());
            let fault = tokio::task::spawn_blocking(move || probe.fault(&looked))
                .await
                .map_err(|error| Error::Driver(error.to_string()))?;
            let told = self.local().faulty.get(&host.name).copied();
            if told == Some(fault.is_some()) {
                continue;
            }
            let (kind, body) = match &fault {
                Some(reason) => (
                    "host_fault",
                    serde_json::json!({"host": host.name, "reason": cut(reason, MAX_STATUS)}),
                ),
                None => ("host_clear", serde_json::json!({"host": host.name})),
            };
            let body = body.to_string();
            let at = clock::now_ms();
            self.store(move |store| store.record_event(kind, &body, at))
                .await?;
            self.local()
                .faulty
                .insert(host.name.clone(), fault.is_some());
        }
        Ok(())
    }

    async fn read_commands(&self) -> Result<usize, Error> {
        let mut after = self.store(S::commands_cursor).await?;
        let mut read = 0;
        loop {
            let page = self
                .link
                .read_commands(read_commands::Request {
                    after: Some(after.to_string()),
                    limit: Some(self.settings.page.to_string()),
                })
                .await
                .map_err(|error| link(&error))?;
            let known = page
                .commands
                .iter()
                .map(known_of)
                .collect::<Result<Vec<_>, _>>()?;
            let next = u64::try_from(page.next.0)
                .map_err(|error| Error::Contract(format!("next {}: {error}", page.next.0)))?;
            let empty = known.is_empty();
            // Below or at `after`, the Factory only reoffers still-pending unbound starts.
            // Access may have changed since a refused claim.
            for command in known.iter().take_while(|command| command.id.0 <= after) {
                self.local().refused.remove(&command.id);
            }
            read += known.len();
            if !empty || next > after {
                self.store(move |store| store.record_commands(&known, next))
                    .await?;
            }
            if empty || next <= after {
                return Ok(read);
            }
            after = next;
        }
    }

    fn retry_due(&self, worker: &WorkerId) -> bool {
        let mut local = self.local();
        if local
            .retry_after
            .get(worker)
            .is_some_and(|t| clock::now_ms() < *t)
        {
            return false;
        }
        local.retry_after.remove(worker);
        true
    }

    /// A managed start stays unapplied until the terminal confirms exec.
    async fn apply(&self, late: &mut Option<Error>) -> Result<(usize, usize), Error> {
        let (mut started, mut refused) = (0, 0);
        let unapplied = self.store(S::unapplied).await?;
        let seen = if self.agent_state.is_some() && !unapplied.is_empty() {
            self.store(S::seen).await?
        } else {
            BTreeSet::new()
        };
        for known in unapplied {
            if seen.contains(&known.worker)
                || self.local().refused.contains(&known.id)
                || !self.retry_due(&known.worker)
                || self
                    .pending_open_path(&known.worker)
                    .try_exists()
                    .map_err(|why| Error::Store(why.to_string()))?
            {
                continue;
            }
            let answer = self
                .link
                .claim(claim::Request {
                    id: known.id.0.to_string(),
                })
                .await;
            let granted = match answer {
                Ok(granted) => granted,
                Err(LinkError::Refused(claim::Refusal::Status409(wire::Anon1 {
                    reason: wire::RefusalReason::NoHost,
                }))) => continue,
                Err(LinkError::Refused(_)) => {
                    self.local().refused.insert(known.id);
                    refused += 1;
                    continue;
                }
                Err(error) => return Err(link(&error)),
            };
            let worker = match &granted.command.body {
                wire::CommandBody::StartWorker(start) => WorkerId(start.worker.0.clone()),
                wire::CommandBody::StopWorker(stop) => WorkerId(stop.worker.0.clone()),
            };
            started += usize::from(self.start_granted(&worker, &known, late).await?);
        }
        Ok((started, refused))
    }

    async fn start_granted(
        &self,
        worker: &WorkerId,
        known: &Known,
        late: &mut Option<Error>,
    ) -> Result<bool, Error> {
        let managed = self.agent_state.is_some();
        if !managed {
            let decided = Claim {
                id: known.id,
                worker: worker.clone(),
                granted: true,
            };
            let at = clock::now_ms();
            let outcome = self.store(move |store| store.receive(&decided, at)).await?;
            if outcome != Outcome::Started {
                return Ok(false);
            }
        }
        match self.start(worker, Some(known)).await {
            Ok(_) => Ok(!managed),
            Err(Error::WaitingForHost) => Ok(false),
            Err(error) => {
                late.get_or_insert(error);
                Ok(false)
            }
        }
    }

    /// Learn the supersessions and record them with an Event each.
    async fn reconcile(&self) -> Result<(), Error> {
        let mut after = self.store(S::superseded_cursor).await?;
        loop {
            let page = self
                .link
                .read_superseded(read_superseded::Request {
                    after: Some(after.to_string()),
                    limit: Some(self.settings.page.to_string()),
                })
                .await
                .map_err(|error| link(&error))?;
            let rows = page
                .superseded
                .iter()
                .map(|row| {
                    let seq = u64::try_from(row.seq.0)
                        .map_err(|error| Error::Contract(format!("seq {}: {error}", row.seq.0)))?;
                    Ok((seq, WorkerId(row.worker.0.clone())))
                })
                .collect::<Result<Vec<_>, Error>>()?;
            let next = u64::try_from(page.next.0)
                .map_err(|error| Error::Contract(format!("next {}: {error}", page.next.0)))?;
            if rows.is_empty() || next <= after {
                return Ok(());
            }
            let at = clock::now_ms();
            self.store(move |store| store.reconcile(&rows, at)).await?;
            after = next;
        }
    }

    /// Stop the Agent of every Worker whose supersession is recorded and whose terminal is still there. It is a state to reach, not a step
    /// after the record: a stop that failed, or a process that died after the record, is made good by the next pass.
    async fn stop_superseded(
        &self,
        pending: &BTreeMap<WorkerId, PendingOpen>,
    ) -> Result<usize, Error> {
        let mut seen = self.store(S::seen).await?;
        for worker in &seen {
            self.local().retry_after.remove(worker);
            if let Some(prep) = pending
                .get(worker)
                .and_then(|entry| entry.preparation.as_deref())
            {
                self.stop_preparation(worker, prep).await?;
            }
        }
        seen.retain(|worker| {
            if !pending.contains_key(worker) {
                return true;
            }
            if let Some(mcp) = &self.settings.mcp {
                mcp.tokens.revoke(worker);
            }
            false
        });
        let mut to_retire = Vec::new();
        for worker in &seen {
            if let Some(binding) = self.retiring(worker) {
                to_retire.push(binding);
            }
            self.revoke_access(worker);
            self.local().done.remove(worker);
        }
        if seen.is_empty() {
            return Ok(0);
        }
        let seen_for_driver = seen.clone();
        let closed = self
            .driver(move |driver| {
                let (mut closed, mut failure) = (Vec::new(), None);
                for terminal in driver.list()? {
                    if let Some(worker) =
                        worker_of(&terminal).filter(|worker| seen_for_driver.contains(worker))
                    {
                        // One terminal that will not close does not keep the others open.
                        match driver.close(&terminal.id) {
                            Ok(()) => closed.push((worker, terminal.cwd, terminal.id)),
                            Err(error) => failure = failure.or(Some(error)),
                        }
                    }
                }
                Ok((closed, failure))
            })
            .await;
        let result = match closed {
            Ok((closed_list, mut failure)) => {
                for (worker, cwd, _) in &closed_list {
                    self.flush_session(worker, cwd).await;
                    self.local().watchdogs.remove(worker);
                    self.cleanup_worker_dir(worker, cwd);
                }
                if failure.is_none() {
                    self.local()
                        .watchdogs
                        .retain(|worker, _| !seen.contains(worker));
                }
                self.driver(move |driver| {
                    let count = closed_list.len();
                    for (_, _, terminal) in closed_list {
                        if let Err(error) = driver.acknowledge_exit(&terminal) {
                            failure.get_or_insert(error);
                        }
                    }
                    failure.map_or(Ok(count), Err)
                })
                .await
            }
            Err(error) => Err(error),
        };
        for binding in to_retire {
            self.retire_binding(binding).await;
        }
        result
    }

    /// Remove a superseded non-Worktree Worker's dedicated directory (such as a Coordinator dir)
    /// only when `cwd` exactly matches `<base>/<terminal_name(worker)>` under `work_dir` or a
    /// configured Host directory and is not a Worktree or Git repository.
    fn cleanup_worker_dir(&self, worker: &WorkerId, cwd: &std::path::Path) {
        let expected = terminal_name(worker);
        let mut bases = std::iter::once(self.agent_asset_dir()).chain(
            self.provided
                .iter()
                .flat_map(|p| p.hosts.iter().map(|h| h.dir.as_path())),
        );
        if !cwd.join(".git").exists() && bases.any(|base| cwd == base.join(&expected)) {
            drop(agent_files::shell(self.agent_user.as_deref(),
                r#"if [ ! -e "$1/.git" ] && [ ! -L "$1/.git" ]; then exec /bin/rm -rf "$1"; fi"#)
                .arg(cwd).status());
        }
    }

    /// Periodically reconcile and remove clean Worktrees left behind across restarts or completed
    /// Courses, skipping any directory currently held by a terminal or bound Worker.
    async fn sweep_stale_worktrees(&self) {
        const WORKTREE_SWEEP_INTERVAL_MS: i64 = 10 * 60 * 1_000;
        let now = clock::now_ms();
        let should_sweep = {
            let mut local = self.local();
            let due = local
                .last_worktree_sweep_ms
                .is_none_or(|last| now.saturating_sub(last) >= WORKTREE_SWEEP_INTERVAL_MS);
            if due {
                local.last_worktree_sweep_ms = Some(now);
            }
            due
        };
        if !should_sweep {
            return;
        }
        let (Some(_), Ok(pending)) = (&self.git, self.pending_opens()) else {
            return;
        };
        let Ok(active) = self
            .active_worktrees(pending.into_values().map(|pending| pending.cwd))
            .await
        else {
            return;
        };
        let mut bases = vec![self.settings.work_dir.clone()];
        if let Some(provided) = &self.provided {
            for host in &provided.hosts {
                if !bases.contains(&host.dir) {
                    bases.push(host.dir.clone());
                }
            }
        }
        let user = self.agent_user.clone();
        let candidates = tokio::task::spawn_blocking(move || {
            crate::teardown::sweep_candidates(&bases, &active, user.as_deref())
        })
        .await
        .unwrap_or_default();
        if candidates.is_empty() {
            return;
        }
        let Ok(held) = self
            .store(|store| {
                let finished: BTreeSet<_> = store
                    .seen()?
                    .into_iter()
                    .chain(store.exited()?)
                    .map(|worker| worker.0)
                    .collect();
                let current = store
                    .running()?
                    .into_iter()
                    .chain(store.unapplied()?)
                    .map(|known| known.worker.0)
                    .filter(|worker| !finished.contains(worker))
                    .collect();
                Ok(WorktreeHolds { current, finished })
            })
            .await
        else {
            return;
        };
        let mut defaults = BTreeMap::new();
        let mut removed = 0;
        for (tree, _) in candidates {
            match self
                .retire_worktree(&tree, None, &held, &mut defaults)
                .await
            {
                Ok(true) => removed += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(worktree = %tree.display(), %error, "leaving the Worktree in place");
                }
            }
        }
        if removed > 0 {
            tracing::info!(removed, "reconciled and cleaned stale worktrees");
        }
    }

    /// Record how the Agents ended as Events, each ending once: what was recorded before a restart is not recorded again.
    async fn watch(
        &self,
        pending: &mut BTreeMap<WorkerId, PendingOpen>,
        late: &mut Option<Error>,
    ) -> Result<(), Error> {
        let runs = self.reconcile_runs(late).await;
        keep(late, runs)?;
        let terminals = self.list_confirming_opens(pending, late).await?;
        let workers: BTreeMap<TerminalId, (WorkerId, PathBuf, bool)> = terminals
            .into_iter()
            .filter_map(|terminal| {
                let worker = worker_of(&terminal)?;
                Some((
                    terminal.id,
                    (
                        worker,
                        terminal.cwd,
                        terminal.labels.contains_key("preparation"),
                    ),
                ))
            })
            .collect();
        let after = self.local().observed;
        let observations = self.driver(move |driver| driver.observe(after)).await?;
        for observation in observations {
            let terminal = observation.terminal;
            if let Some((worker, cwd, managed)) = workers.get(&terminal)
                && pending.get(worker).is_none_or(|p| p.preparation.is_none())
                // The durable helper receipt, not the driver's synthetic exit, owns this status.
                && !(*managed && matches!(observation.change, Change::Exited(_)))
            {
                match observation.change {
                    Change::Exited(exit) => {
                        self.flush_session(worker, cwd).await;
                        let status = match exit {
                            Exit::Code(code) => serde_json::json!(code),
                            Exit::Signal(signal) => serde_json::json!(signal),
                        };
                        let body =
                            serde_json::json!({"worker": worker.0, "status": status}).to_string();
                        let handle = terminal.0.clone();
                        let id = worker.clone();
                        let at = clock::now_ms();
                        self.store(move |store| store.record_exit(&handle, &id, &body, at))
                            .await?;
                        let binding = self.retiring(worker);
                        self.revoke(worker);
                        self.local().done.remove(worker);
                        self.driver(move |driver| driver.acknowledge_exit(&terminal))
                            .await?;
                        if let Some(binding) = binding {
                            self.retire_binding(binding).await;
                        }
                    }
                    Change::Status { state, message } => {
                        self.report_status(worker, &state, &message).await?;
                    }
                }
            }
            let mut local = self.local();
            local.observed = local.observed.max(observation.seq);
        }
        Ok(())
    }

    /// An Agent said what it is doing in its terminal: an Event, since that it says anything shows that it works. The driver reports only what
    /// differs from what the program said before.
    async fn report_status(
        &self,
        worker: &WorkerId,
        state: &str,
        message: &str,
    ) -> Result<(), Error> {
        self.local()
            .watchdogs
            .entry(worker.clone())
            .or_default()
            .seen_working = true;
        let body = serde_json::json!({
            "worker": worker.0,
            "state": cut(state, MAX_STATUS),
            "message": cut(message, MAX_STATUS),
        })
        .to_string();
        let at = clock::now_ms();
        self.store(move |store| store.record_event("worker_status", &body, at))
            .await
            .map(drop)
    }

    async fn report_asked(&self, worker: &WorkerId, question: &str) -> Result<(), Error> {
        let body = serde_json::json!({
            "worker": worker.0,
            "question": cut(question, MAX_STATUS),
        })
        .to_string();
        let at = clock::now_ms();
        self.store(move |store| store.record_event("agent_asked", &body, at))
            .await
            .map(drop)
    }

    /// The Factory holds this Outpost's Events up to the place it says, and every one of them was recorded in this store. If the store does
    /// not have the last one, it is not the store that wrote them (the database was lost or replaced): its Events would be counted from the
    /// start again and ignored as already held, and its Commands would be read and granted again. The Outpost does nothing until a person
    /// decides.
    async fn check_continuity(&self) -> Result<(), Error> {
        let held = self.link_holds().await?;
        if held == 0 {
            return Ok(());
        }
        let last = self
            .store(move |store| store.events_after(held - 1, 1))
            .await?;
        if last.first().map(|event| event.seq) == Some(held) {
            return Ok(());
        }
        Err(Error::Contract(format!(
            "the Factory holds this Outpost's Events up to {held}, but the store has no Event {held}: its database was lost or replaced, so the Outpost does nothing until a person decides"
        )))
    }

    /// How far the Factory says it holds this Outpost's Events.
    async fn link_holds(&self) -> Result<u64, Error> {
        let held = self
            .link
            .read_held(read_held::Request { done: None })
            .await
            .map_err(|error| link(&error))?
            .held
            .0;
        u64::try_from(held).map_err(|error| Error::Contract(format!("held {held}: {error}")))
    }

    /// Send the Events the Factory does not hold, from what it says it holds.
    async fn report(&self) -> Result<u64, Error> {
        let mut held = self.link_holds().await?;
        loop {
            let page = self.settings.page;
            let recorded = self
                .store(move |store| store.events_after(held, page))
                .await?;
            if recorded.is_empty() {
                return Ok(held);
            }
            let batch = recorded
                .iter()
                .map(events::to_wire)
                .collect::<Result<Vec<_>, _>>()
                .map_err(Error::Contract)?;
            let answer = self
                .link
                .report_events(report_events::Request {
                    body: wire::EventBatch { events: batch },
                })
                .await
                .map_err(|error| link(&error))?;
            match u64::try_from(answer.held.0) {
                Ok(next) if next > held => held = next,
                _ => return Ok(held),
            }
        }
    }

    fn revoke(&self, worker: &WorkerId) {
        self.local().watchdogs.remove(worker);
        self.revoke_access(worker);
    }

    /// Revoke Agent access before closing its terminal; the Session stays available for the final flush.
    fn revoke_access(&self, worker: &WorkerId) {
        self.wrq_activity.clear(worker);
        if let Some(git) = &self.git {
            git.unbind(worker);
        }
        if let Some(mcp) = &self.settings.mcp {
            mcp.tokens.revoke(worker);
            let user = self.agent_user.as_deref();
            drop(std::fs::remove_file(self.private_bearer_file(worker)));
            drop(agent_files::remove(user, &self.bearer_file(worker)));
            drop(agent_files::remove(user, &self.brief_file(worker)));
            let record = self.agy_plugin_record(worker);
            if let Ok(path) = std::fs::read_to_string(&record) {
                let dir = PathBuf::from(path.trim());
                if agent::is_safe_agy_plugin_dir_as(user, &dir) {
                    drop(
                        agent_files::command(user, "/bin/rm")
                            .args(["-r", "-f"])
                            .arg(dir)
                            .status(),
                    );
                }
            }
            drop(std::fs::remove_file(record));
            drop(agent_files::remove(
                user,
                &self.wrq_bin_dir(worker).join("wrq"),
            ));
            drop(agent_files::remove(
                user,
                &self.freehand_home(worker).join("config.json"),
            ));
            drop(agent_files::remove(
                user,
                &self
                    .agent_asset_dir()
                    .join(format!("{}.pi.mjs", terminal_name(worker))),
            ));
        }
    }

    fn agent_asset_dir(&self) -> &Path {
        self.agent_state
            .as_deref()
            .unwrap_or(&self.settings.work_dir)
    }

    fn read_agent_text(&self, path: &Path, limit: usize) -> Result<String, Error> {
        let bytes = agent_files::read(self.agent_user.as_deref(), path, limit)
            .map_err(|why| launch_file_error(path, why))?;
        String::from_utf8(bytes).map_err(|why| launch_file_error(path, why))
    }

    fn wrq_bin_dir(&self, worker: &WorkerId) -> PathBuf {
        self.agent_asset_dir()
            .join(format!("{}.wrq-bin", terminal_name(worker)))
    }

    fn brief_file(&self, worker: &WorkerId) -> PathBuf {
        self.agent_asset_dir()
            .join(format!("{}.brief.md", terminal_name(worker)))
    }

    fn bearer_file(&self, worker: &WorkerId) -> PathBuf {
        self.agent_asset_dir()
            .join(format!("{}.bearer", terminal_name(worker)))
    }

    fn private_bearer_file(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.bearer", terminal_name(worker)))
    }

    fn agy_plugin_record(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.agy-plugin", terminal_name(worker)))
    }

    fn freehand_home(&self, worker: &WorkerId) -> PathBuf {
        self.agent_asset_dir()
            .join(format!("{}.freehand", terminal_name(worker)))
    }

    async fn checked_worktree(
        &self,
        worker: &WorkerId,
        cwd: &std::path::Path,
        project: &str,
    ) -> Result<Option<CheckedWorktree>, Error> {
        let Some(worktrees) = self.worktrees.clone() else {
            return Ok(None);
        };
        let invalid = || {
            Error::Driver(format!(
                "Worker {} is not in a Worktree of the repository assigned by the Factory",
                worker.0
            ))
        };
        let route = clone_routes::worktree(&self.settings.work_dir, cwd)
            .map_err(|why| launch_file_error(cwd, why))?
            .ok_or_else(invalid)?;
        let recorded = clone_routes::project(&self.settings.work_dir, &route.clone)
            .map_err(|why| launch_file_error(cwd, why))?;
        if recorded.as_deref() != Some(project) {
            return Err(invalid());
        }
        let git = Arc::clone(self.git.as_ref().ok_or_else(invalid)?);
        let project = project.to_owned();
        let checked = tokio::task::spawn_blocking(move || {
            if !git
                .mirrors()
                .isolated_clone(&project, &route.clone)
                .map_err(|why| why.to_string())?
                || worktrees
                    .checkout_metadata(&route.clone, &route.worktree)?
                    .as_ref()
                    != Some(&route.git_dir)
            {
                return Ok(None);
            }
            worktrees.check_checkout(route.clone, route.worktree)
        })
        .await
        .map_err(|why| Error::Driver(why.to_string()))?
        .map_err(Error::Driver)?;
        checked.map(Some).ok_or_else(invalid)
    }

    async fn restore_running_checkout(
        &self,
        known: &Known,
        cwd: &Path,
        brief: &wire::Brief,
        read_only: bool,
    ) -> Result<Option<CheckedWorktree>, Error> {
        let Some(repository) = &brief.repository else {
            return Ok(None);
        };
        if !read_only && self.git.is_none() {
            return Ok(None);
        }
        let project = project_of(known);
        let checkout = self.checked_worktree(&known.worker, cwd, project).await?;
        if !read_only
            && checkout.is_some()
            && let Some(git) = &self.git
        {
            let url = self.mirror_route(project).await?;
            git.mirrors()
                .require_lease(project, &known.worker, cwd, &repository.branch)
                .map_err(|error| Error::Driver(error.to_string()))?;
            git.bind(
                known.worker.clone(),
                worker_binding(known, repository, cwd.to_owned(), url),
            );
        }
        Ok(checkout)
    }

    async fn restore_running_bearer(
        &self,
        known: &Known,
        mcp: &Mcp,
        cwd: &std::path::Path,
        launch_read_only: bool,
        custom_program: bool,
    ) -> Result<(), Error> {
        if custom_program && !launch_read_only && self.worktrees.is_none() {
            self.give_bearer(&known.worker, mcp, &by_role(Some(known), mcp), false, None)?;
            return Ok(());
        }
        let brief = match self
            .link
            .read_brief(read_brief::Request {
                id: known.worker.0.clone(),
            })
            .await
        {
            Ok(brief) => brief,
            Err(LinkError::Refused(_)) => {
                self.give_bearer(&known.worker, mcp, &[], false, None)?;
                return Ok(());
            }
            Err(error) => {
                tracing::warn!(worker = %known.worker.0, %error, "the Brief of a running Agent could not be read: it has no bearer until it can");
                return Ok(());
            }
        };
        let read_only = launch_read_only || verify_checkout(&brief);
        let checkout = self
            .restore_running_checkout(known, cwd, &brief, read_only)
            .await?;
        let tools = if custom_program {
            by_role(Some(known), mcp)
        } else {
            served(brief.tools, mcp)
        };
        // Some clients embed the launch bearer; the current Brief may select a different Agent kind.
        let file = self.private_bearer_file(&known.worker);
        let bearer =
            std::fs::read_to_string(&file).map_err(|error| launch_file_error(&file, error))?;
        mcp.tokens.restore(
            bearer,
            &known.worker,
            tools.iter().map(String::as_str),
            read_only,
            checkout,
        );
        Ok(())
    }

    /// Mint a bearer for the Agent of `worker` and put it in a file only its user reads, outside the directory it works in: the file a
    /// header helper prints from, read again whenever the Agent connects.
    fn give_bearer(
        &self,
        worker: &WorkerId,
        mcp: &Mcp,
        tools: &[String],
        read_only: bool,
        checkout: Option<CheckedWorktree>,
    ) -> Result<PathBuf, Error> {
        let tools: Vec<&str> = tools.iter().map(String::as_str).collect();
        let bearer = mcp.tokens.mint(worker, &tools).map_err(Error::Driver)?;
        mcp.tokens.bind_checkout(&bearer, read_only, checkout);
        let file = self.bearer_file(worker);
        let private = self.private_bearer_file(worker);
        write_private(&private, &bearer).map_err(|error| launch_file_error(&private, error))?;
        if private != file {
            agent_files::write(self.agent_user.as_deref(), &file, bearer.as_bytes(), false)
                .map_err(|error| launch_file_error(&file, error))?;
        }
        Ok(file)
    }

    /// Reauthorize confirmed running Agents whose bearer this process does not know.
    async fn refresh_bearers(
        &self,
        pending: &BTreeMap<WorkerId, PendingOpen>,
    ) -> Result<(), Error> {
        let Some(mcp) = &self.settings.mcp else {
            return Ok(());
        };
        let exited = self.store(S::exited).await?;
        let mut running = self.store(S::running).await?;
        running.retain(|known| {
            !pending.contains_key(&known.worker)
                && !exited.contains(&known.worker)
                && !mcp.tokens.has(&known.worker)
        });
        if running.is_empty() {
            return Ok(());
        }
        let terminals: BTreeMap<_, _> = self
            .driver(Driver::list)
            .await?
            .into_iter()
            .filter(|terminal| terminal.state == jidoka_outpost_driver::State::Running)
            .map(|terminal| (terminal.name, (terminal.labels, terminal.cwd)))
            .collect();
        let mut first_error = None;
        for known in running {
            if let Some((labels, cwd)) = terminals.get(&terminal_name(&known.worker))
                && labels.get("worker") == Some(&known.worker.0)
                && labels.get("command").and_then(|id| id.parse::<u64>().ok()) == Some(known.id.0)
                && let Err(error) = self
                    .restore_running_bearer(
                        &known,
                        mcp,
                        cwd,
                        labels
                            .get("mcp-read-only")
                            .is_none_or(|value| value != "false"),
                        labels
                            .get("custom-program")
                            .is_some_and(|value| value == "true"),
                    )
                    .await
            {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn local(&self) -> std::sync::MutexGuard<'_, Local> {
        self.local.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn known_of(command: &wire::Command) -> Result<Known, Error> {
    let id = command
        .id
        .0
        .parse::<u64>()
        .map_err(|error| Error::Contract(format!("Command id {}: {error}", command.id.0)))?;
    match &command.body {
        wire::CommandBody::StartWorker(start) => Ok(Known {
            id: CommandId(id),
            issue: start.issue.0.clone(),
            role: start.role.0.clone(),
            worker: WorkerId(start.worker.0.clone()),
        }),
        wire::CommandBody::StopWorker(_) => Err(Error::Contract(format!(
            "Command {id}: a stop is not applied by this Outpost yet"
        ))),
    }
}

/// Keep the first failure of the driver to report at the end of the pass, and go on; any other failure ends the pass at once.
fn keep<T>(late: &mut Option<Error>, result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ Error::Driver(_)) => {
            late.get_or_insert(error);
            Ok(None)
        }
        Err(other) => Err(other),
    }
}

/// Write a file that only its user can read, replacing what was there.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// A word for a shell, in single quotes.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The tools that this endpoint serves out of those named.
fn served(named: Vec<String>, mcp: &Mcp) -> Vec<String> {
    named
        .into_iter()
        .filter(|tool| mcp.tools.contains(tool))
        .collect()
}

/// The tools of a Role that the Outpost works out itself, for a program it was given: the Coordinator's of the Project's reserved issue, and
/// the common ones of every other.
fn by_role(known: Option<&Known>, mcp: &Mcp) -> Vec<String> {
    served(
        jidoka_domain::agent::tools_of(known.is_some_and(is_coordinator))
            .iter()
            .map(|tool| (*tool).to_owned())
            .collect(),
        mcp,
    )
}

fn clone_path(
    trees: &Worktrees,
    state: &Path,
    host: &Path,
    tree: &Path,
    project: &str,
    repository: &str,
) -> Result<(PathBuf, Option<PathBuf>), Error> {
    let repos = host.join("repos");
    let scoped = repos.join(terminal_name(&WorkerId(format!("{project}/{repository}"))));
    let alternate = tree.with_extension("mirror");
    if scoped
        .try_exists()
        .map_err(|why| launch_file_error(&scoped, why))?
    {
        if linked_checkout(trees, &scoped, &alternate)? {
            return Ok((scoped, Some(alternate)));
        }
        if linked_checkout(trees, &scoped, tree)? {
            return Ok((scoped, None));
        }
    }
    let legacy = repos.join(terminal_name(&WorkerId(repository.to_owned())));
    match legacy_route(trees, state, &legacy, tree, project)? {
        LegacyRoute::Reuse => Ok((legacy, None)),
        LegacyRoute::Occupied => Ok((scoped, Some(alternate))),
        LegacyRoute::Unused => Ok((scoped, None)),
    }
}

enum LegacyRoute {
    Reuse,
    Occupied,
    Unused,
}

fn legacy_route(
    trees: &Worktrees,
    state: &Path,
    legacy: &Path,
    tree: &Path,
    project: &str,
) -> Result<LegacyRoute, Error> {
    match legacy.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LegacyRoute::Unused);
        }
        Err(error) => return Err(launch_file_error(legacy, error)),
    }
    let recorded =
        clone_routes::project(state, legacy).map_err(|why| launch_file_error(legacy, why))?;
    if recorded.as_deref() == Some(project) {
        return Ok(LegacyRoute::Reuse);
    }
    if !linked_checkout(trees, legacy, tree)? {
        return Ok(LegacyRoute::Unused);
    }
    if recorded.is_none() {
        Ok(LegacyRoute::Reuse)
    } else {
        Ok(LegacyRoute::Occupied)
    }
}

fn linked_checkout(trees: &Worktrees, clone: &Path, tree: &Path) -> Result<bool, Error> {
    let Some((parent, name)) = tree
        .parent()
        .zip(tree.file_name().and_then(std::ffi::OsStr::to_str))
    else {
        return Ok(false);
    };
    let entries = match parent.read_dir() {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(launch_file_error(parent, error)),
    };
    for entry in entries {
        let entry = entry.map_err(|why| launch_file_error(parent, why))?;
        let filename = entry.file_name();
        if filename.to_str().is_some_and(|file| {
            file == name
                || file
                    .strip_prefix(name)
                    .is_some_and(|suffix| suffix.starts_with('.'))
        }) && trees
            .checkout_metadata(clone, &entry.path())
            .map_err(Error::Driver)?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_coordinator(known: &Known) -> bool {
    known.role == jidoka_domain::agent::COORDINATOR && known.issue.ends_with("#0")
}

fn apply_session_events(
    entry: &mut WatchdogEntry,
    events: Vec<crate::watchdogs::SessionEvent>,
) -> bool {
    use crate::watchdogs::SessionEvent;
    use jidoka_domain::run_watchdogs::{ProviderFault, WatchdogAction};
    let mut strip_pi = false;
    for ev in events {
        match ev {
            SessionEvent::ToolCompletion {
                name,
                args,
                result,
                is_error,
            } => {
                entry.seen_working = true;
                let generation = entry.state.generation;
                entry.state.working(generation);
                if let Some(trig) = entry.spin.observe(&name, &args, &result, is_error) {
                    entry
                        .pending_nudges
                        .push_back(crate::watchdogs::format_spin_nudge(&trig));
                }
            }
            SessionEvent::ProviderFault(fault) => {
                let action = match fault {
                    ProviderFault::ContextOverflow => entry.state.context_overflow(),
                    ProviderFault::AuthFailed => entry.state.provider_auth_failed(),
                    ProviderFault::Outage => entry.state.provider_outage(),
                    ProviderFault::Refusal => entry.state.provider_refusal(),
                };
                if matches!(action, WatchdogAction::RenewSession { .. }) {
                    strip_pi = true;
                    entry.pending_nudges.push_back(
                        "context window overflow: starting a fresh Session — re-read your Brief and unread Inbox Messages and continue from the current Worktree state."
                            .to_owned(),
                    );
                }
            }
        }
    }
    strip_pi
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_files::tests::Scratch;
    use std::fs;

    #[test]
    fn an_unknown_agent_user_cannot_inherit_the_outpost_path() {
        let worker = WorkerId("worker".to_owned());
        assert!(matches!(
            launch_env(Some("invalid/user"), &worker, None),
            Err(Error::Driver(_))
        ));
    }

    #[test]
    fn checkout_discovery_distinguishes_absent_and_unreadable_parents() {
        let scratch = Scratch::new().expect("Host");
        let trees = Worktrees::new("git");
        let clone = scratch.0.join("repo");
        let parent = scratch.0.join("worktrees");
        let tree = parent.join("issue");
        assert!(!linked_checkout(&trees, &clone, Path::new("/")).expect("no name"));
        assert!(!linked_checkout(&trees, &clone, &tree).expect("no Worktrees yet"));
        fs::write(&parent, "not a directory").expect("blocked Worktrees directory");
        assert!(
            matches!(linked_checkout(&trees, &clone, &tree), Err(Error::Driver(why)) if why.contains(&parent.display().to_string()))
        );
    }

    fn worktree_request(state: &Path) -> WorktreeRequest {
        WorktreeRequest {
            project: "project".to_owned(),
            clone: state.join("clone"),
            dir: state.join("worktrees/issue"),
            legacy_url: "legacy".to_owned(),
            branch: "issue".to_owned(),
            worker: WorkerId("new".to_owned()),
            role: "developer".to_owned(),
            fresh: true,
            verify_checkout: false,
        }
    }

    #[test]
    fn clone_conversion_requires_an_idle_clone_and_the_right_project() {
        let scratch = Scratch::new().expect("Host");
        let state = &scratch.0;
        let mirror = Mirrors::new("git", state.join("mirrors"));
        let work = worktree_request(state);
        let active = BTreeSet::from([work.clone.join("src")]);
        assert!(active_legacy_clone(&mirror, &work, &active));
        assert!(!active_legacy_clone(
            &mirror,
            &work,
            &BTreeSet::from([state.join("elsewhere")])
        ));
        let alias = state.join("alias");
        fs::create_dir(&work.clone).expect("Clone directory");
        std::os::unix::fs::symlink(&work.clone, &alias).expect("alias");
        assert!(same_directory(&alias, &work.clone));
        assert!(!same_directory(&alias, state));
        assert!(
            crate::worktree::agent_git(None, "git".as_ref())
                .args(["init", "--quiet", "--template=", "--"])
                .arg(&work.clone)
                .status()
                .expect("git init")
                .success()
        );
        clone_routes::bind(state, &work.clone, &work.project).expect("bind Clone");
        assert_eq!(
            clone_preparation(state, &mirror, &work, &active).expect("no origin or proof"),
            (false, false)
        );
        let other = WorktreeRequest {
            project: "other".to_owned(),
            ..work
        };
        assert!(
            matches!(clone_preparation(state, &mirror, &other, &active), Err(MirrorError::Git(why)) if why.contains("different Project"))
        );
    }

    #[test]
    fn a_fresh_worker_cannot_inherit_an_offline_worktree_lease() {
        let scratch = Scratch::new().expect("Host");
        let state = &scratch.0;
        let mirror = Mirrors::new("git", state.join("mirrors"));
        let work = worktree_request(state);
        let metadata = work.clone.join(".git/worktrees/issue");
        clone_routes::bind_worktree(
            state,
            clone_routes::WorktreeRoute {
                clone: work.clone.clone(),
                worktree: work.dir.clone(),
                git_dir: metadata.clone(),
                branch: Some(work.branch.clone()),
                started_worker: Some("previous".to_owned()),
                preparing_worker: Some(work.worker.0.clone()),
            },
        )
        .expect("previous Worker");
        let result = prepare_worktree_lease(
            state,
            &mirror,
            &work,
            &work.dir,
            &metadata,
            None,
            Some("offline"),
        );
        assert!(
            matches!(result, Err(MirrorError::Git(why)) if why == "offline; a new Worktree requires a verified Forge tip")
        );
    }
}
