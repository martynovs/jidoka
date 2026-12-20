//! One pass of an Outpost against the Factory: read the Commands by cursor, ask for a claim of each before applying it, learn the
//! supersessions, watch the Agents and report the Events by cursor. The Factory has no call of its own to the Outpost, so every pass is the
//! Outpost's ([ADR 0009](../../../docs/adr/0009-commands-are-recorded-and-claimed-before-any-effect.md)).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use jidoka_domain::agent::AgentKind;
use jidoka_domain::command::{Claim, CommandId, Outcome, WorkerId};
use jidoka_outpost_driver::{Change, Driver, Exit, Open, Terminal, TerminalId};
use jidoka_outpost_store::{Known, OutpostStore, Sessions};
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{
    Api, advertise, ask_for_manager, claim, manager_reply, read_brief, read_commands, read_held,
    read_pending_update, read_replies, read_superseded, report_events, report_update_status,
    take_manager_token,
};
use jidoka_protocol::types as wire;

use crate::agent::{self, ADVERTISED, Launch};
use crate::hosts::{Host, Probe};
use crate::mcp::{Tokens, WorkerBinding, WorkerGit};
use crate::quota::{CapabilitySpec, QuotaProbeSpec, run_probe};
use crate::toolchain::{self, Toolchain};
use crate::worktree::Worktrees;
use crate::{clock, events};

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
    /// Commands read for the first time.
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

/// How long after it said its Step is done the Agent of a Worker is closed, in milliseconds: it may be finishing what it says of its work.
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

fn check_mcp_clash(kind: AgentKind, directory: &std::path::Path) -> Result<(), Error> {
    if kind == AgentKind::Codex
        && let files = agent::codex_config_files(directory)
        && let Some(file) = agent::defines_jidoka(&files)
    {
        return Err(Error::Driver(format!(
            "{} defines the `jidoka` MCP server, which Codex would merge with the Outpost's: the Agent is not started",
            file.display()
        )));
    }
    if kind == AgentKind::Agy
        && let Some(file) = agent::defines_agy_jidoka(directory)
    {
        return Err(Error::Driver(format!(
            "{} defines the `jidoka` MCP server, which Antigravity would load alongside the Outpost's: the Agent is not started",
            file.display()
        )));
    }
    Ok(())
}

/// The program of the Agent started by the absolute path of its pinned binary, so that no `PATH` can shadow it.
fn pin_program(argv: &mut [String], pinned: Option<PathBuf>) {
    if let (Some(program), Some(path)) = (argv.first_mut(), pinned) {
        *program = path.display().to_string();
    }
}

fn worker_binding(
    brief: &wire::Brief,
    known: Option<&Known>,
    directory: &std::path::Path,
) -> Option<WorkerBinding> {
    let repo = brief.repository.as_ref()?;
    Some(WorkerBinding {
        project: known
            .and_then(|k| k.issue.split(['#', '/']).next())
            .unwrap_or("default")
            .to_owned(),
        issue: known.map(|k| k.issue.clone()).unwrap_or_default(),
        url: repo.url.clone(),
        worktree: directory.to_path_buf(),
        branch: repo.branch.clone(),
    })
}

/// What an Agent is started with: the program and its environment, and the tools the Factory says its Role has, when the Outpost read them.
struct Launched {
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    tools: Option<Vec<String>>,
    /// The Agent kind when started by kind (rather than an explicit program after `--`).
    kind: Option<AgentKind>,
    /// Where its Agent works: its Worktree when the Factory named a repository, and a directory of its own otherwise.
    directory: PathBuf,
    /// Whether that directory is a Worktree, which an Agent that has run in leaves a conversation in.
    worktree: bool,
    /// Upstream Forge binding for MCP `push` / `sync`, when the Brief named a repository.
    binding: Option<WorkerBinding>,
    /// Whether the Worker's Role runs under `read_only` restrictions.
    read_only: bool,
}

/// Per-Worker Outpost watchdog state kept in memory for the current Run.
struct WatchdogEntry {
    spin: crate::watchdogs::SpinLoopDetector,
    state: jidoka_domain::run_watchdogs::RunWatchdogs,
    started_at: std::time::SystemTime,
    session_path: Option<PathBuf>,
    session_offset: u64,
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
            seen_working: false,
            startup_reported: false,
            failure_reported: false,
            pending_nudges: std::collections::VecDeque::new(),
        }
    }
}

/// What lives only as long as the process: claims already refused are not asked for again, and the driver's changes are read once.
#[derive(Default)]
struct Local {
    refused: BTreeSet<CommandId>,
    observed: u64,
    /// Why the start of each Worker's Agent last failed, as the Factory was told: the same reason is not told again.
    start_failed: BTreeMap<WorkerId, String>,
    /// The Workers whose Agent said its Step is done, and when the Outpost saw it said: the Agent is closed a little after, so that it may
    /// finish what it was saying.
    finished: BTreeMap<WorkerId, i64>,
    /// Whether each Host had a fault when it was last looked at, as the Factory was told: a Host is told of when it is first looked at and
    /// when that changes.
    faulty: BTreeMap<String, bool>,
    /// Whether the Toolchain installed every Agent binary and pinned it: until it did, each pass tries again.
    provisioned: bool,
    /// The absolute path of the binary of each kind of Agent the Toolchain pinned.
    pinned: BTreeMap<AgentKind, PathBuf>,
    /// What is wrong with the Toolchain, which every Host of the Outpost shares.
    toolchain_fault: Option<String>,
    /// Why the tools of a Project could not be installed on a Host, and the Project, until they are installed there.
    install_faults: BTreeMap<String, (String, Option<String>)>,
    /// Last epoch millisecond when Subscription quota probes were refreshed.
    last_quota_probe_ms: Option<i64>,
    /// Cached real quota reports from the most recent probe refresh.
    cached_quotas: Vec<wire::QuotaReport>,
    /// Per-Worker Run watchdog state (spin-loop detector, session offset, startup dialog flag).
    watchdogs: BTreeMap<WorkerId, WatchdogEntry>,
    /// Highest Inbox Reply id already observed for each Worker so historical `"done refused:"`
    /// Replies from earlier visits or fixed refusals never prevent terminal teardown.
    reply_watermark: BTreeMap<WorkerId, u64>,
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
    toolchain: Option<Arc<Toolchain>>,
    capabilities: Vec<CapabilitySpec>,
    quota_probes: Vec<QuotaProbeSpec>,
    local: Mutex<Local>,
    provided: Option<Provided>,
    worktrees: Option<Worktrees>,
    git: Option<Arc<WorkerGit>>,
    wrq_activity: Arc<crate::wrq_proxy::WrqActivity>,
    wrq_proxy_enabled: bool,
    update_command: Option<Vec<String>>,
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

impl<A: Api, S: OutpostStore + Sessions + 'static, D: Driver + 'static> Outpost<A, S, D> {
    /// An Outpost that talks to the Factory through `link`.
    #[must_use]
    pub fn new(link: A, store: Arc<S>, driver: Arc<D>, settings: Settings) -> Self {
        Self {
            link,
            store,
            driver,
            settings,
            advertised: ADVERTISED.to_vec(),
            toolchain: None,
            capabilities: Vec::new(),
            quota_probes: Vec::new(),
            local: Mutex::new(Local::default()),
            provided: None,
            worktrees: None,
            git: None,
            wrq_activity: Arc::new(crate::wrq_proxy::WrqActivity::default()),
            wrq_proxy_enabled: false,
            update_command: None,
            close_after: CLOSE_AFTER,
        }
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

    /// Advertise only these Agent kinds (for example, those whose binaries are provisioned on `PATH`).
    #[must_use]
    pub fn with_agents(mut self, kinds: Vec<AgentKind>) -> Self {
        self.advertised = kinds;
        self
    }

    /// Install the Agents' binaries with `toolchain` and start them by the path it pins, and install the tools of each Project's Worktree
    /// before an Agent starts in it: what a Toolchain cannot install is a fault of the Hosts, and its kinds are not advertised.
    #[must_use]
    pub fn with_toolchain(mut self, toolchain: Toolchain) -> Self {
        self.toolchain = Some(Arc::new(toolchain));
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

    /// The Agent of a Worker that said its Step is done is closed `milliseconds` after the Outpost saw it say so, and not after the usual
    /// while.
    #[must_use]
    pub fn closing_after(mut self, milliseconds: i64) -> Self {
        self.close_after = milliseconds;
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
        let mut report = Report::default();
        // A terminal that will not open is the driver's trouble, and does not stop the Commands, the Events and the other Agents.
        let mut late = None;
        let outcome = self.steps(&mut report, &mut late).await;
        if matches!(outcome, Err(Error::Link(_))) {
            // An Agent that ended while the link was down is recorded when it is seen, so that its Event carries the time it ended.
            drop(self.watch().await);
        }
        outcome?;
        late.map_or(Ok(report), Err)
    }

    async fn steps(&self, report: &mut Report, late: &mut Option<Error>) -> Result<(), Error> {
        self.check_continuity().await?;
        self.provision().await?;
        self.advertise().await?;
        keep(late, self.check_hosts().await)?;
        // Before the supersessions are learned and any terminal is closed: an Agent that ended and was superseded since the last pass is
        // recorded as ended, and not stopped as well.
        keep(late, self.watch().await)?;
        self.reconcile().await?;
        report.stopped = keep(late, self.stop_superseded().await)?.unwrap_or(0);
        keep(late, self.adopt().await)?;
        keep(late, self.refresh_bearers().await)?;
        report.read = self.read_commands().await?;
        let (started, refused) = self.apply(late).await?;
        report.started = started;
        report.refused = refused;
        keep(late, self.run_watchdogs_pass().await)?;
        report.held = self.report().await?;
        keep(late, self.close_finished().await)?;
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
        for terminal in terminals {
            let Some(worker) = worker_of(&terminal) else {
                continue;
            };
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
        let Some(session_path) = crate::watchdogs::find_session_file(&terminal.cwd) else {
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
        if let Some(chunk) = crate::watchdogs::read_complete_jsonl_delta(&session_path, &mut offset)
        {
            let persisted = self
                .persist_session_chunk(worker, &session_path, offset, &chunk)
                .await;
            let events = crate::watchdogs::parse_session_events(&chunk);
            let strip_pi = {
                let mut local = self.local();
                let entry = local.watchdogs.entry(worker.clone()).or_default();
                if persisted {
                    entry.session_offset = offset;
                }
                apply_session_events(entry, events)
            };
            if strip_pi
                && let Ok(raw) = std::fs::read_to_string(&session_path)
                && let Some(split) = usize::try_from(offset)
                    .ok()
                    .filter(|&n| n <= raw.len() && raw.is_char_boundary(n))
                && let Some((prefix, suffix)) = raw.split_at_checked(split)
            {
                let cleaned_prefix = crate::watchdogs::strip_pi_failed_thinking(prefix);
                if cleaned_prefix != prefix {
                    let tmp_path = session_path.with_extension("jsonl.tmp");
                    let rebuilt = format!("{cleaned_prefix}{suffix}");
                    if std::fs::write(&tmp_path, &rebuilt).is_ok()
                        && std::fs::rename(&tmp_path, &session_path).is_ok()
                    {
                        let new_offset = u64::try_from(cleaned_prefix.len()).unwrap_or(0);
                        self.local()
                            .watchdogs
                            .entry(worker.clone())
                            .or_default()
                            .session_offset = new_offset;
                        self.persist_session_chunk(worker, &session_path, new_offset, "")
                            .await;
                    } else {
                        drop(std::fs::remove_file(&tmp_path));
                    }
                }
            }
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

    /// Close the Agent of each Worker that said its Step is done, a while after it did: its slot is free, and nothing more is expected of it.
    async fn close_finished(&self) -> Result<(), Error> {
        let due: BTreeSet<WorkerId> = {
            let now = clock::now_ms();
            self.local()
                .finished
                .iter()
                .filter(|(_, saw)| now - **saw >= self.close_after)
                .map(|(worker, _)| worker.clone())
                .collect()
        };
        if due.is_empty() {
            return Ok(());
        }
        // Keep any Worker open whose latest `done` was refused by the Factory via a new refusal
        // Reply after its watermark (ADR 0018). On RPC error, keep it in `finished` to retry next pass.
        let mut closing = BTreeSet::new();
        let mut clear_finished = Vec::new();
        for worker in &due {
            let wm = self
                .local()
                .reply_watermark
                .get(worker)
                .copied()
                .unwrap_or(0);
            match self.scan_refusal_replies(worker, wm).await {
                Some((next, true)) => {
                    self.local().reply_watermark.insert(worker.clone(), next);
                    clear_finished.push(worker.clone());
                }
                Some((next, false)) => {
                    self.local().reply_watermark.insert(worker.clone(), next);
                    closing.insert(worker.clone());
                    clear_finished.push(worker.clone());
                }
                None => {}
            }
        }
        let closed = if closing.is_empty() {
            Vec::new()
        } else {
            let closing_set = closing.clone();
            self.driver(move |driver| {
                let mut closed = Vec::new();
                for terminal in driver.list()? {
                    if let Some(worker) =
                        worker_of(&terminal).filter(|worker| closing_set.contains(worker))
                    {
                        driver.close(&terminal.id)?;
                        closed.push((terminal.id.0.clone(), worker, terminal.cwd.clone()));
                    }
                }
                Ok(closed)
            })
            .await?
        };
        // Its Agent has ended, which the Outpost records as it records any end: or it would open the terminal of a Worker whose start it holds
        // and whose terminal is not there.
        for (terminal, worker, cwd) in closed {
            self.flush_session(&worker, &cwd).await;
            let body = serde_json::json!({"worker": worker.0, "status": 0}).to_string();
            let at = clock::now_ms();
            self.revoke(&worker);
            self.store(move |store| store.record_exit(&terminal, &worker, &body, at))
                .await?;
        }
        let mut local = self.local();
        for worker in &clear_finished {
            local.finished.remove(worker);
        }
        Ok(())
    }

    async fn scan_refusal_replies(&self, worker: &WorkerId, after: u64) -> Option<(u64, bool)> {
        let mut cursor = after;
        let mut refused = false;
        for _ in 0..100 {
            let resp = match self
                .link
                .read_replies(read_replies::Request {
                    id: worker.0.clone(),
                    after: Some(cursor.to_string()),
                    limit: Some("100".to_owned()),
                })
                .await
            {
                Ok(resp) => resp,
                Err(LinkError::Refused(_)) => return Some((cursor, false)),
                Err(_) => return None,
            };
            for reply in &resp.replies {
                if reply.body.starts_with("done refused:") {
                    refused = true;
                }
            }
            let next = u64::try_from(resp.next.0).unwrap_or(cursor);
            if resp.replies.is_empty() || next <= cursor {
                return Some((next.max(cursor), refused));
            }
            cursor = next;
        }
        Some((cursor, refused))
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
        persisted
    }

    async fn persist_session_chunk(
        &self,
        worker: &WorkerId,
        session_path: &std::path::Path,
        offset: u64,
        chunk: &str,
    ) -> bool {
        let w = worker.clone();
        let path_str = session_path.display().to_string();
        let content = chunk.to_owned();
        let at = clock::now_ms();
        self.store(move |store| {
            let (issue, role) = store
                .running()
                .ok()
                .and_then(|list| list.into_iter().find(|k| k.worker == w))
                .map_or_else(|| (String::new(), String::new()), |k| (k.issue, k.role));
            store.append_session_chunk(&w, &issue, &role, &path_str, offset, &content, at)
        })
        .await
        .is_ok()
    }

    async fn flush_session(&self, worker: &WorkerId, cwd: &std::path::Path) {
        let Some(session_path) = crate::watchdogs::find_session_file(cwd) else {
            return;
        };
        let w = worker.clone();
        let path_str = session_path.display().to_string();
        let mut offset = self
            .store(move |store| store.session_offset(&w, &path_str))
            .await
            .unwrap_or(0);
        if let Some(chunk) = crate::watchdogs::read_complete_jsonl_delta(&session_path, &mut offset)
        {
            self.persist_session_chunk(worker, &session_path, offset, &chunk)
                .await;
        }
    }

    /// Open the terminal of every Worker whose start is recorded, whose Agent has not ended and whose terminal is not there: a crash between the record and the open
    /// leaves that, and opening under the same name starts no second Agent.
    async fn adopt(&self) -> Result<(), Error> {
        let running = self.store(S::running).await?;
        if running.is_empty() {
            return Ok(());
        }
        let exited = self.store(S::exited).await?;
        let present: BTreeSet<WorkerId> = self
            .driver(D::list)
            .await?
            .iter()
            .filter_map(worker_of)
            .collect();
        let mut first = None;
        for known in running {
            if exited.contains(&known.worker) {
                continue;
            }
            if present.contains(&known.worker) {
                let needs_seed = {
                    let local = self.local();
                    !local.reply_watermark.contains_key(&known.worker)
                        && !local.finished.contains_key(&known.worker)
                };
                if needs_seed
                    && let Some((wm, _)) = self.scan_refusal_replies(&known.worker, 0).await
                {
                    self.local().reply_watermark.insert(known.worker, wm);
                }
            } else if let Err(error) = self.start(&known.worker.clone(), Some(&known)).await {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Open the Agent of a Worker. A start that fails because of what this Outpost can do, such as a configuration it refuses to start an
    /// Agent with, is an Event, once for each reason, so that the Factory knows the Worker is not running; the next pass tries again.
    async fn start(&self, worker: &WorkerId, known: Option<&Known>) -> Result<TerminalId, Error> {
        let opened = self.open(worker, known).await;
        let told = self.local().start_failed.get(worker).cloned();
        match &opened {
            Ok(_) => {
                self.local().start_failed.remove(worker);
            }
            Err(Error::Driver(why)) if told.as_ref() != Some(why) => {
                let body = serde_json::json!({"worker": worker.0, "reason": why}).to_string();
                let at = clock::now_ms();
                self.store(move |store| store.record_event("worker_start_failed", &body, at))
                    .await?;
                self.local()
                    .start_failed
                    .insert(worker.clone(), why.clone());
            }
            Err(_) => {}
        }
        opened
    }

    async fn open(&self, worker: &WorkerId, known: Option<&Known>) -> Result<TerminalId, Error> {
        let mut env = BTreeMap::from([("JIDOKA_WORKER".to_owned(), worker.0.clone())]);
        let mut labels = BTreeMap::from([("worker".to_owned(), worker.0.clone())]);
        if let Some(known) = known {
            env.insert("JIDOKA_ISSUE".to_owned(), known.issue.clone());
            env.insert("JIDOKA_ROLE".to_owned(), known.role.clone());
            labels.insert("command".to_owned(), known.id.0.to_string());
        }
        let launched = self.launch(worker, known).await?;
        let argv = launched.argv;
        env.extend(launched.env);
        let worktree = launched.worktree.then(|| launched.directory.clone());
        let binding = launched.binding;
        let open = Open {
            name: terminal_name(worker),
            argv,
            cwd: launched.directory,
            env,
            labels,
        };
        std::fs::create_dir_all(&open.cwd)
            .map_err(|error| Error::Driver(format!("{}: {error}", open.cwd.display())))?;
        let mut open = open;
        if let Some(mcp) = &self.settings.mcp {
            // Each run of an Agent has a bearer of its own: those of an earlier run are over with it.
            mcp.tokens.revoke(worker);
            let tools = match launched.tools {
                Some(said) => served(said, mcp),
                None => by_role(known, mcp),
            };
            let file = self.give_bearer(worker, mcp, &tools, launched.read_only)?;
            if matches!(launched.kind, Some(AgentKind::Agy | AgentKind::Freehand)) {
                let bearer = std::fs::read_to_string(&file)
                    .map_err(|error| Error::Driver(format!("{}: {error}", file.display())))?;
                let token = bearer.trim();
                if launched.kind == Some(AgentKind::Agy) {
                    let plugin_dir = self.agy_plugin_dir(worker);
                    agent::prepare_agy_plugin(&open.cwd, &plugin_dir, &mcp.url, token, &tools)
                        .map_err(|error| {
                            Error::Driver(format!("{}: {error}", plugin_dir.display()))
                        })?;
                } else {
                    let home = self.freehand_home(worker);
                    let host =
                        std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join(".freehand"));
                    agent::prepare_freehand_home(&home, host.as_deref(), &mcp.url, token)
                        .map_err(|error| Error::Driver(format!("{}: {error}", home.display())))?;
                }
            }
            open.env
                .insert("JIDOKA_MCP_URL".to_owned(), mcp.url.clone());
            open.env
                .insert("JIDOKA_BEARER_FILE".to_owned(), file.display().to_string());
            self.attach_wrq_env(&mut open, worker, &mcp.url, &file);
        }
        if let (Some(git), Some(binding)) = (&self.git, binding) {
            git.bind(worker.clone(), binding);
        }
        let opened = self.driver(move |driver| driver.open(&open)).await;
        if opened.is_err() {
            self.revoke(worker);
        }
        if opened.is_ok()
            && let Some((wm, _)) = self.scan_refusal_replies(worker, 0).await
        {
            self.local().reply_watermark.insert(worker.clone(), wm);
        }
        // From now on the Worktree holds the conversation of an Agent, which the next one goes on with.
        if let (Ok(_), Some(dir)) = (&opened, &worktree) {
            drop(Worktrees::started(dir));
        }
        opened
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
            let real_wrq = find_in_path("wrq");
            crate::wrq_proxy::install_wrq_env(
                &mut open.env,
                &bin_dir,
                loopback_base,
                bearer_file,
                real_wrq.as_deref(),
                self.wrq_proxy_enabled,
            );
        }
    }

    /// The program of the Agent of a Worker, with its arguments and environment: the program the Outpost was given, or, when it was given
    /// none, the Agent of the kind the Factory says the Worker is, started with its Brief and the Outpost's MCP endpoint.
    async fn launch(&self, worker: &WorkerId, known: Option<&Known>) -> Result<Launched, Error> {
        if !self.settings.agent.is_empty() {
            let brief = self.program_brief(worker).await?;
            let (directory, worktree) = self.directory(worker, known, brief.as_ref()).await?;
            return Ok(Launched {
                argv: self.settings.agent.clone(),
                env: BTreeMap::new(),
                tools: None,
                kind: None,
                directory,
                worktree,
                binding: None,
                read_only: false,
            });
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
        let pinned = self.pinned_binary(kind, read_only)?;
        let (directory, worktree) = self.tooled_directory(worker, known, &brief).await?;
        check_mcp_clash(kind, &directory)?;
        let file = self.brief_file(worker);
        std::fs::create_dir_all(&self.settings.work_dir).map_err(|error| {
            Error::Driver(format!("{}: {error}", self.settings.work_dir.display()))
        })?;
        write_private(&file, &brief.text)
            .map_err(|error| Error::Driver(format!("{}: {error}", file.display())))?;
        let program = std::env::current_exe()
            .map_err(|error| Error::Driver(format!("the Outpost's own program: {error}")))?;
        let helper = format!(
            "{} header --file {}",
            quoted(&program.display().to_string()),
            quoted(&self.bearer_file(worker).display().to_string())
        );
        // Pi is given the endpoint by a file it loads for this one run, and its Session is the one of the issue and Role.
        let extension = self
            .settings
            .work_dir
            .join(format!("{}.pi.mjs", terminal_name(worker)));
        if kind == AgentKind::Pi {
            write_private(
                &extension,
                &agent::pi_extension(&mcp.url, &format!("{helper} --raw")),
            )
            .map_err(|error| Error::Driver(format!("{}: {error}", extension.display())))?;
        }
        let session = known.map_or_else(
            || terminal_name(worker),
            |known| terminal_name(&WorkerId(format!("{}-{}", known.issue, known.role))),
        );
        let (bearer_file, freehand_home) = (self.bearer_file(worker), self.freehand_home(worker));
        let hooks_dir = self.trailer_hooks_dir(brief.repository.as_ref(), known);
        let hooks_dir = hooks_dir.await;
        let (mut argv, env) = agent::command(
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
        pin_program(&mut argv, pinned);
        let binding = worker_binding(&brief, known, &directory);
        Ok(Launched {
            argv,
            env,
            tools: Some(brief.tools),
            kind: Some(kind),
            directory,
            worktree,
            binding,
            read_only,
        })
    }

    async fn trailer_hooks_dir(
        &self,
        repo: Option<&wire::Repository>,
        known: Option<&Known>,
    ) -> Option<PathBuf> {
        let (git, repo, known) = (Arc::clone(self.git.as_ref()?), repo?, known?);
        let project = known
            .issue
            .rsplit_once('#')
            .map_or(known.issue.as_str(), |(p, _)| p)
            .to_owned();
        let url = repo.url.clone();
        let hooks_root = self.settings.work_dir.join("hooks");
        tokio::task::spawn_blocking(move || {
            let strip = git
                .mirrors()
                .read_default_branch_file(&project, &url, crate::teardown::TEARDOWN_FILE)
                .ok()
                .flatten()
                .is_some_and(|raw| crate::teardown::parse_config(&raw).strip_ai_trailers);
            if strip {
                crate::teardown::ensure_trailer_hook_dir(&hooks_root).ok()
            } else {
                None
            }
        })
        .await
        .ok()
        .flatten()
    }

    async fn retire_binding(git: Arc<WorkerGit>, binding: WorkerBinding) {
        drop(
            tokio::task::spawn_blocking(move || {
                let config = git
                    .mirrors()
                    .read_default_branch_file(
                        &binding.project,
                        &binding.url,
                        crate::teardown::TEARDOWN_FILE,
                    )
                    .ok()
                    .flatten()
                    .map(|raw| crate::teardown::parse_config(&raw))
                    .unwrap_or_default();
                let default_ref =
                    crate::teardown::default_ref_of(git.mirrors().git_program(), &binding.worktree);
                let report = crate::teardown::retire_worktree(
                    git.mirrors().git_program(),
                    &binding.worktree,
                    &config,
                    git.mirrors().agent_user(),
                    &default_ref,
                );
                if report.has_warnings() {
                    tracing::warn!(
                        worktree = %binding.worktree.display(),
                        cleanup_failures = ?report.cleanup_failures,
                        sweep = ?report.sweep,
                        leftovers = ?report.leftovers,
                        "worktree teardown completed with warnings"
                    );
                }
            })
            .await,
        );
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

    /// Where the Agent of a Worker works: in the Worktree of its issue and Role, made when there is none, when the Factory named a repository
    /// and this Outpost makes Worktrees; in a directory of the Worker's own otherwise. Either is under the directory of the Host the Factory
    /// bound the Worker to, if this Outpost has it, and under the work directory if not.
    async fn directory(
        &self,
        worker: &WorkerId,
        known: Option<&Known>,
        brief: Option<&wire::Brief>,
    ) -> Result<(PathBuf, bool), Error> {
        let host = self.known_host(brief.and_then(|brief| brief.host.as_deref()));
        let base = host.map_or(&self.settings.work_dir, |host| &host.dir);
        if let (Some(worktrees), Some(known), Some(repository)) = (
            &self.worktrees,
            known,
            brief.and_then(|brief| brief.repository.as_ref()),
        ) {
            // Absolute: git resolves the Worktree's path against the clone it is run in.
            let base =
                std::path::absolute(base).map_err(|error| Error::Driver(error.to_string()))?;
            let name = terminal_name(&WorkerId(format!("{}-{}", known.issue, known.role)));
            let dir = base.join("worktrees").join(name);
            // One clone of the repository for the Host, whatever issue and Role; each Worktree is off it, on a branch of its own: git does
            // not let two Worktrees hold one branch.
            let clone = base
                .join("repos")
                .join(terminal_name(&WorkerId(repository.url.clone())));
            let local = format!("{}-{}", repository.branch, known.role);
            let worktrees = worktrees.clone();
            let (url, branch) = (repository.url.clone(), repository.branch.clone());
            let fresh = (repository.fresh == Some(true)).then(|| terminal_name(worker));
            let tree = tokio::task::spawn_blocking(move || {
                worktrees.ready(&clone, &dir, &url, &branch, &local, fresh.as_deref())
            })
            .await
            .map_err(|error| Error::Driver(error.to_string()))?
            .map_err(Error::Driver)?;
            return Ok((tree, true));
        }
        Ok((base.join(terminal_name(worker)), false))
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
        let kinds = self
            .advertised_kinds()
            .into_iter()
            .map(|kind| wire::AgentKind(kind.name().to_owned()))
            .collect();
        let capabilities = (!self.capabilities.is_empty()).then(|| {
            self.capabilities
                .iter()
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
                let reports = tokio::task::spawn_blocking(move || {
                    probes
                        .iter()
                        .filter_map(|spec| run_probe(spec, now))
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
        let hosts = if let Some(provided) = &self.provided {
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
            Some(sampled)
        } else {
            None
        };
        self.link
            .advertise(advertise::Request {
                body: wire::Advertised {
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
        Ok(())
    }

    /// The kinds of Agent to advertise: with a Toolchain, those it pinned and the kinds it has no tool for that are on the `PATH`.
    fn advertised_kinds(&self) -> Vec<AgentKind> {
        if self.toolchain.is_none() {
            return self.advertised.clone();
        }
        let local = self.local();
        ADVERTISED
            .into_iter()
            .filter(|kind| {
                local.pinned.contains_key(kind)
                    || (toolchain::backend(*kind).is_none() && self.advertised.contains(kind))
            })
            .collect()
    }

    /// Install the Agents' binaries, until every one is installed and pinned: the Event says what was installed and how long it took, and what
    /// could not be is a fault of every Host until the next pass mends it.
    async fn provision(&self) -> Result<(), Error> {
        let Some(toolchain) = self.toolchain.as_ref().map(Arc::clone) else {
            return Ok(());
        };
        if self.local().provisioned {
            return Ok(());
        }
        let done = tokio::task::spawn_blocking(move || toolchain.provision())
            .await
            .map_err(|error| Error::Driver(error.to_string()))?;
        let fault = (!done.faults.is_empty()).then(|| done.faults.join("; "));
        if fault.is_none() {
            let body = serde_json::json!({
                "scope": "agents",
                "tools": done.tools,
                "duration_ms": done.duration_ms,
            })
            .to_string();
            let at = clock::now_ms();
            self.store(move |store| store.record_event("tools_installed", &body, at))
                .await?;
        }
        let mut local = self.local();
        local.provisioned = fault.is_none();
        local.pinned = done.pinned;
        local.toolchain_fault = fault;
        Ok(())
    }

    /// [`Self::directory`], with the tools of the Project installed when it is a Worktree.
    async fn tooled_directory(
        &self,
        worker: &WorkerId,
        known: Option<&Known>,
        brief: &wire::Brief,
    ) -> Result<(PathBuf, bool), Error> {
        let (directory, worktree) = self.directory(worker, known, Some(brief)).await?;
        if worktree {
            let host = self
                .known_host(brief.host.as_deref())
                .map(|host| host.name.as_str());
            let project = known.and_then(|known| known.issue.split(['#', '/']).next());
            self.install_project(&directory, host, project).await?;
        }
        Ok((directory, worktree))
    }

    /// Install the tools of the Worktree before an Agent starts in it. What cannot be installed is told once as the start that failed, and is
    /// a fault of the Host, with the Project, until the install succeeds.
    async fn install_project(
        &self,
        directory: &std::path::Path,
        host: Option<&str>,
        project: Option<&str>,
    ) -> Result<(), Error> {
        let Some(toolchain) = self.toolchain.as_ref().map(Arc::clone) else {
            return Ok(());
        };
        let worktree = directory.to_path_buf();
        let installed = tokio::task::spawn_blocking(move || toolchain.install_project(&worktree))
            .await
            .map_err(|error| Error::Driver(error.to_string()))?;
        match installed {
            Ok(done) => {
                let body = serde_json::json!({
                    "scope": "project",
                    "host": host,
                    "project": project,
                    "tools": done.tools,
                    "duration_ms": done.duration_ms,
                })
                .to_string();
                let at = clock::now_ms();
                self.store(move |store| store.record_event("tools_installed", &body, at))
                    .await?;
                if let Some(host) = host {
                    self.local().install_faults.remove(host);
                }
                Ok(())
            }
            Err(reason) => {
                if let Some(host) = host {
                    self.local().install_faults.insert(
                        host.to_owned(),
                        (reason.clone(), project.map(str::to_owned)),
                    );
                }
                Err(Error::Driver(reason))
            }
        }
    }

    /// The pinned binary of `kind`, when this Outpost has a Toolchain: a kind it has a tool for that is not pinned is not started, whatever the
    /// `PATH` holds. A kind with no pinned binary that a `read_only` Role asks for is checked on the `PATH`.
    fn pinned_binary(&self, kind: AgentKind, read_only: bool) -> Result<Option<PathBuf>, Error> {
        let pinned = self.pinned_path(kind)?;
        if read_only && pinned.is_none() {
            agent::verify_read_only_support(kind).map_err(Error::Driver)?;
        }
        Ok(pinned)
    }

    fn pinned_path(&self, kind: AgentKind) -> Result<Option<PathBuf>, Error> {
        if self.toolchain.is_none() {
            return Ok(None);
        }
        let local = self.local();
        match local.pinned.get(&kind) {
            Some(path) => Ok(Some(path.clone())),
            None if toolchain::backend(kind).is_none() => Ok(None),
            None => Err(Error::Driver(format!(
                "{} is not provisioned: {}",
                kind.name(),
                local
                    .toolchain_fault
                    .as_deref()
                    .unwrap_or("the Toolchain has not installed it yet")
            ))),
        }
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
            let probed = tokio::task::spawn_blocking(move || probe.fault(&looked))
                .await
                .map_err(|error| Error::Driver(error.to_string()))?;
            let (fault, project) = self.faulted(&host.name, probed);
            let told = self.local().faulty.get(&host.name).copied();
            if told == Some(fault.is_some()) {
                continue;
            }
            let (kind, body) = match &fault {
                Some(reason) => (
                    "host_fault",
                    serde_json::json!({"host": host.name, "reason": cut(reason, MAX_STATUS), "project": project}),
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

    /// What is wrong with a Host: what the probe says, or else the Toolchain's fault, or else the Project whose tools could not be installed
    /// there, which is named.
    fn faulted(&self, host: &str, probed: Option<String>) -> (Option<String>, Option<String>) {
        let local = self.local();
        match probed.or_else(|| local.toolchain_fault.clone()) {
            Some(reason) => (Some(reason), None),
            None => local
                .install_faults
                .get(host)
                .map_or((None, None), |(reason, project)| {
                    (Some(reason.clone()), project.clone())
                }),
        }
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
            if known.is_empty() || next <= after {
                return Ok(read);
            }
            read += known.len();
            self.store(move |store| store.record_commands(&known))
                .await?;
            after = next;
        }
    }

    /// Ask for the claim of each Command not yet applied, and apply the grants: the start is recorded before the terminal is opened.
    async fn apply(&self, late: &mut Option<Error>) -> Result<(usize, usize), Error> {
        let (mut started, mut refused) = (0, 0);
        for known in self.store(S::unapplied).await? {
            if self.local().refused.contains(&known.id) {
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
            let decided = Claim {
                id: known.id,
                worker: worker.clone(),
                granted: true,
            };
            let at = clock::now_ms();
            let outcome = self.store(move |store| store.receive(&decided, at)).await?;
            if outcome == Outcome::Started {
                match self.start(&worker, Some(&known)).await {
                    Ok(_) => started += 1,
                    Err(error) => {
                        late.get_or_insert(error);
                    }
                }
            }
        }
        Ok((started, refused))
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
    async fn stop_superseded(&self) -> Result<usize, Error> {
        let seen = self.store(S::seen).await?;
        let mut to_retire = Vec::new();
        for worker in &seen {
            if let Some(binding) = self.git.as_ref().and_then(|git| git.binding(worker)) {
                to_retire.push(binding);
            }
            self.revoke(worker);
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
                            Ok(()) => closed.push((worker, terminal.cwd.clone())),
                            Err(error) => failure = failure.or(Some(error)),
                        }
                    }
                }
                Ok((closed, failure))
            })
            .await;
        let result = match closed {
            Ok((closed_list, failure)) => {
                for (worker, cwd) in &closed_list {
                    self.flush_session(worker, cwd).await;
                }
                failure.map_or(Ok(closed_list.len()), |error| {
                    Err(Error::Driver(error.to_string()))
                })
            }
            Err(error) => Err(error),
        };
        if let Some(git) = &self.git {
            for binding in to_retire {
                Self::retire_binding(Arc::clone(git), binding).await;
            }
        }
        result
    }

    /// Record how the Agents ended as Events, each ending once: what was recorded before a restart is not recorded again.
    async fn watch(&self) -> Result<(), Error> {
        let after = self.local().observed;
        let (observations, workers) = self
            .driver(move |driver| {
                let workers: BTreeMap<TerminalId, (WorkerId, PathBuf)> = driver
                    .list()?
                    .into_iter()
                    .filter_map(|terminal| {
                        Some((terminal.id.clone(), (worker_of(&terminal)?, terminal.cwd)))
                    })
                    .collect();
                Ok((driver.observe(after)?, workers))
            })
            .await?;
        for observation in observations {
            if let (Change::Exited(exit), Some((worker, cwd))) =
                (&observation.change, workers.get(&observation.terminal))
            {
                self.flush_session(worker, cwd).await;
                let status = match exit {
                    Exit::Code(code) => serde_json::json!(code),
                    Exit::Signal(signal) => serde_json::json!(signal),
                };
                let body = serde_json::json!({"worker": worker.0, "status": status}).to_string();
                let binding = self.git.as_ref().and_then(|git| git.binding(worker));
                self.revoke(worker);
                if let (Some(git), Some(binding)) = (&self.git, binding) {
                    Self::retire_binding(Arc::clone(git), binding).await;
                }
                let terminal = observation.terminal.0.clone();
                let worker = worker.clone();
                let at = clock::now_ms();
                self.store(move |store| store.record_exit(&terminal, &worker, &body, at))
                    .await?;
            }
            if let (Change::Status { state, message }, Some((worker, _))) =
                (&observation.change, workers.get(&observation.terminal))
            {
                self.report_status(worker, state, message).await?;
            }
            self.local().observed = observation.seq;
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
            .read_held(read_held::Request {})
            .await
            .map_err(|error| link(&error))?
            .held
            .0;
        u64::try_from(held).map_err(|error| Error::Contract(format!("held {held}: {error}")))
    }

    /// Send the Events the Factory does not hold, from what it says it holds.
    async fn report(&self) -> Result<u64, Error> {
        let mut held = self
            .link
            .read_held(read_held::Request {})
            .await
            .map_err(|error| link(&error))?
            .held
            .0;
        loop {
            let after = u64::try_from(held)
                .map_err(|error| Error::Contract(format!("held {held}: {error}")))?;
            let page = self.settings.page;
            let recorded = self
                .store(move |store| store.events_after(after, page))
                .await?;
            if recorded.is_empty() {
                return Ok(after);
            }
            {
                let (now, mut local) = (clock::now_ms(), self.local());
                for worker in recorded
                    .iter()
                    .filter(|event| event.kind == "agent_done")
                    .filter_map(|event| worker_named(&event.body))
                {
                    local.finished.entry(worker).or_insert(now);
                }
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
            if answer.held.0 <= held {
                return Ok(after);
            }
            held = answer.held.0;
        }
    }

    /// Revoke the bearers of a Worker whose Agent is over, and remove the file that held one.
    fn revoke(&self, worker: &WorkerId) {
        {
            let mut local = self.local();
            local.watchdogs.remove(worker);
            local.reply_watermark.remove(worker);
            local.finished.remove(worker);
        }
        self.wrq_activity.clear(worker);
        if let Some(git) = &self.git {
            git.unbind(worker);
        }
        if let Some(mcp) = &self.settings.mcp {
            mcp.tokens.revoke(worker);
            drop(std::fs::remove_file(self.bearer_file(worker)));
            drop(std::fs::remove_file(self.brief_file(worker)));
            drop(std::fs::remove_dir_all(self.agy_plugin_dir(worker)));
            drop(std::fs::remove_dir_all(self.wrq_bin_dir(worker)));
            drop(std::fs::remove_file(
                self.freehand_home(worker).join("config.json"),
            ));
        }
    }

    fn wrq_bin_dir(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.wrq-bin", terminal_name(worker)))
    }

    fn brief_file(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.brief.md", terminal_name(worker)))
    }

    fn bearer_file(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.bearer", terminal_name(worker)))
    }

    fn agy_plugin_dir(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.agy-plugins", terminal_name(worker)))
    }

    fn freehand_home(&self, worker: &WorkerId) -> PathBuf {
        self.settings
            .work_dir
            .join(format!("{}.freehand", terminal_name(worker)))
    }

    /// The tools of a running Agent whose bearer is lost: those its Role has, according to the Factory, that this endpoint serves, or, for a
    /// program the Outpost was given, those of the Role as the Outpost knows it. `None` when the Factory could not be asked.
    async fn tools_for(&self, known: &Known, mcp: &Mcp) -> Option<(Vec<String>, bool)> {
        if !self.settings.agent.is_empty() {
            return Some((by_role(Some(known), mcp), false));
        }
        match self
            .link
            .read_brief(read_brief::Request {
                id: known.worker.0.clone(),
            })
            .await
        {
            Ok(brief) => Some((served(brief.tools, mcp), brief.read_only.unwrap_or(false))),
            // The Factory has no current Worker of that id: a Worker that was replaced runs on until the Outpost stops it, with no tools.
            Err(LinkError::Refused(_)) => Some((Vec::new(), false)),
            Err(error) => {
                tracing::warn!(worker = %known.worker.0, %error, "the tools of a running Agent could not be read: it has no bearer until they can");
                None
            }
        }
    }

    /// Mint a bearer for the Agent of `worker` and put it in a file only its user reads, outside the directory it works in: the file a
    /// header helper prints from, read again whenever the Agent connects.
    fn give_bearer(
        &self,
        worker: &WorkerId,
        mcp: &Mcp,
        tools: &[String],
        read_only: bool,
    ) -> Result<PathBuf, Error> {
        let tools: Vec<&str> = tools.iter().map(String::as_str).collect();
        let bearer = mcp.tokens.mint(worker, &tools).map_err(Error::Driver)?;
        if read_only {
            mcp.tokens.mark_read_only(&bearer);
        }
        let file = self.bearer_file(worker);
        write_private(&file, &bearer)
            .map_err(|error| Error::Driver(format!("{}: {error}", file.display())))?;
        Ok(file)
    }

    /// A running Agent whose bearer this process does not know (the Outpost restarted) gets a new one in the same file.
    async fn refresh_bearers(&self) -> Result<(), Error> {
        let Some(mcp) = &self.settings.mcp else {
            return Ok(());
        };
        let exited = self.store(S::exited).await?;
        for known in self.store(S::running).await? {
            if !exited.contains(&known.worker) && !mcp.tokens.has(&known.worker) {
                // The next pass tries again for an Agent whose tools could not be read.
                if let Some((tools, read_only)) = self.tools_for(&known, mcp).await {
                    self.give_bearer(&known.worker, mcp, &tools, read_only)?;
                }
            }
        }
        Ok(())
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
    let coordinator = known.is_some_and(|known| {
        known.role == jidoka_domain::agent::COORDINATOR && known.issue.ends_with("#0")
    });
    served(
        jidoka_domain::agent::tools_of(coordinator)
            .iter()
            .map(|tool| (*tool).to_owned())
            .collect(),
        mcp,
    )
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

fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}
