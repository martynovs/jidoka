//! The Outpost's commands: run, which says the endpoint id that a User registers, and the header an Agent presents.

use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use jidoka_outpost_driver::hc::Hc;
use jidoka_outpost_driver::orca::Orca;
use jidoka_outpost_driver::{Driver, Error as DriverError, Probe};
use jidoka_outpost_store::{Dynamic, OutpostStore, Secrets, Sessions};
use jidoka_protocol::client::jidoka_link::{Api, enrol};
use jidoka_protocol::irpc::jidoka_link::{Protocol, Remote};
use jidoka_protocol::types as wire;
use jidoka_transport::{ALPN, Config, Endpoint, address, bind, client};

use crate::engine;
use crate::hosts::{DiskFree, Host};
use crate::mcp::{self, Tokens, WorkerGit};
use crate::mirror::{DEFAULT_MAX_BUNDLE_BYTES, Mirrors};
use crate::oauth;
use crate::otlp;
use crate::quota::{CapabilitySpec, QuotaProbeSpec};
use crate::sync::{Mcp, Outpost, Settings};
use crate::toolchain::{Pin, Toolchain};

/// The Outpost.
#[derive(Debug, Parser)]
#[command(name = "jidoka-outpost", version)]
pub struct Cli {
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// Which terminal driver an Outpost can use to run Agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DriverKind {
    /// Orca CLI (`orca` on macOS, `orca-ide` on Linux).
    Orca,
    /// herdr-core (`hc`).
    Hc,
}

impl DriverKind {
    /// Short identifier of this driver.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Orca => "orca",
            Self::Hc => "hc",
        }
    }
}

/// Reachable terminal drivers discovered by probing every configured driver in preference order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedDrivers {
    /// Every reachable driver and its probe result, in configured preference order.
    pub available: Vec<(DriverKind, Probe)>,
    /// The preferred driver (first reachable entry in `available`).
    pub preferred: DriverKind,
}

/// What an Outpost runs with.
#[derive(Debug, Args)]
pub struct Run {
    /// The Outpost's own database, a SQLite file made if it is not there; or name `--postgres`.
    #[arg(long, env = "JIDOKA_OUTPOST_DB")]
    pub db: Option<PathBuf>,
    /// A Postgres database to use instead, by URL.
    #[arg(long, env = "JIDOKA_OUTPOST_POSTGRES")]
    pub postgres: Option<String>,
    /// The seed that the key of this Outpost is kept sealed under in its database, which makes the key at the first start: it or a previous
    /// seed opens it at every other, and the endpoint id that a User registers is its public half.
    #[arg(long, env = "JIDOKA_OUTPOST_SECRET_SEED", hide_env_values = true)]
    pub secret_seed: jidoka_secrets::Secret,
    /// The seeds that the key was sealed under before (comma separated): kept until it is sealed under the current one, which it is at start.
    #[arg(
        long,
        env = "JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS",
        hide_env_values = true,
        value_delimiter = ','
    )]
    pub secret_seed_previous: Vec<jidoka_secrets::Secret>,
    /// The Factory's endpoint id.
    #[arg(long, env = "JIDOKA_OUTPOST_FACTORY")]
    pub factory: String,
    /// A direct address of the Factory, `ip:port` (repeatable, or comma separated in the variable).
    #[arg(long, env = "JIDOKA_OUTPOST_FACTORY_DIRECT", value_delimiter = ',')]
    pub factory_direct: Vec<String>,
    /// The relay the Factory is homed on, by URL.
    #[arg(long, env = "JIDOKA_OUTPOST_FACTORY_RELAY")]
    pub factory_relay: Option<String>,
    /// A relay server of this Outpost, by URL (repeatable, or comma separated in the variable); none means direct addresses only.
    #[arg(long, env = "JIDOKA_OUTPOST_RELAY", value_delimiter = ',')]
    pub relay: Vec<String>,
    /// The directory under which each Worker gets a directory of its own.
    #[arg(long, env = "JIDOKA_OUTPOST_WORK_DIR")]
    pub work_dir: PathBuf,
    /// Milliseconds between passes.
    #[arg(long, env = "JIDOKA_OUTPOST_INTERVAL_MS", default_value_t = 2000)]
    pub interval_ms: u64,
    /// The address to serve the Outpost's MCP endpoint on, `ip:port` with a fixed port; none means no endpoint.
    #[arg(long, env = "JIDOKA_OUTPOST_MCP_BIND")]
    pub mcp_bind: Option<String>,
    /// A Host this Outpost provides, `name:slots:directory` (repeatable, or comma separated in the variable): how many Workers it holds, and
    /// the directory whose free disk space says whether it has a fault; none means the Factory is told of no Host.
    #[arg(long, env = "JIDOKA_OUTPOST_HOSTS", value_delimiter = ',')]
    pub host: Vec<Host>,
    /// The fewest megabytes that may be free in the directory of a Host before it has a fault.
    #[arg(long, env = "JIDOKA_OUTPOST_MIN_FREE_MB", default_value_t = 1024)]
    pub min_free_mb: u64,
    /// The program that makes the checkouts of the repositories the Factory names (`git`, with this Outpost's own credentials).
    #[arg(long, env = "JIDOKA_OUTPOST_GIT", default_value = "git")]
    pub git: PathBuf,
    /// Optional OS user that owns Agent Worktrees; when set, Agent-side git commands run via `sudo -n -u <user> -H`.
    #[arg(long, env = "JIDOKA_OUTPOST_AGENT_USER")]
    pub agent_user: Option<String>,
    /// The absolute path of `mise`: with it the Outpost installs its Agents' binaries into a Toolchain of its own under the work directory, and
    /// the tools of a Project's `mise.toml` before an Agent starts in its Worktree; without it the Agents are the programs of the `PATH`.
    #[arg(long, env = "JIDOKA_OUTPOST_MISE")]
    pub mise: Option<PathBuf>,
    /// The version of the tool of an Agent kind, `kind=version` (repeatable, or comma separated in the variable); the latest when none.
    #[arg(long, env = "JIDOKA_OUTPOST_AGENT_TOOLS", value_delimiter = ',')]
    pub agent_tool: Vec<Pin>,
    /// Maximum bundle size in bytes accepted from an Agent on `push`.
    #[arg(
        long,
        env = "JIDOKA_OUTPOST_MAX_BUNDLE_BYTES",
        default_value_t = DEFAULT_MAX_BUNDLE_BYTES
    )]
    pub max_bundle_bytes: u64,
    /// Supported terminal drivers in preference order (`orca`, `hc`; repeatable or comma separated).
    #[arg(
        long,
        env = "JIDOKA_OUTPOST_DRIVERS",
        value_enum,
        value_delimiter = ',',
        default_values_t = [DriverKind::Orca, DriverKind::Hc]
    )]
    pub drivers: Vec<DriverKind>,
    /// Origin of the Factory Web UI for Manager OAuth consent links (e.g. `https://fac.pve.local`).
    #[arg(long, env = "JIDOKA_OUTPOST_FACTORY_ORIGIN")]
    pub factory_origin: Option<String>,
    /// Optional upstream `wrq` HTTP API base URL proxied to Agents via the Outpost loopback endpoint.
    #[arg(long, env = "JIDOKA_OUTPOST_WRQ_URL")]
    pub wrq_url: Option<String>,
    /// Optional upstream `wrq` bearer token held by the Outpost (never exposed to Agents).
    #[arg(long, env = "JIDOKA_OUTPOST_WRQ_TOKEN", hide_env_values = true)]
    pub wrq_token: Option<jidoka_secrets::Secret>,
    /// Optional command argv executed (without a shell) when a Factory admin triggers an Outpost self-update.
    #[arg(long, env = "JIDOKA_OUTPOST_UPDATE_COMMAND")]
    pub update_command: Option<String>,
    /// One-time enrolment code minted in the Factory UI to register this Outpost on first start.
    #[arg(long, env = "JIDOKA_OUTPOST_ENROL", hide_env_values = true)]
    pub enrol: Option<jidoka_secrets::Secret>,
    /// Model capability advertised by this Outpost, `host:kind:model:subscription` (repeatable or comma separated).
    #[arg(long, env = "JIDOKA_OUTPOST_CAPABILITIES", value_delimiter = ',')]
    pub capability: Vec<CapabilitySpec>,
    /// Real Subscription quota probe, `subscription=agy[:group]` or `subscription=json:<path>` (repeatable or comma separated).
    #[arg(long, env = "JIDOKA_OUTPOST_QUOTA_PROBES", value_delimiter = ',')]
    pub quota_probe: Vec<QuotaProbeSpec>,
    /// Make one pass and exit.
    #[arg(long)]
    pub once: bool,
    /// The program of every Agent and its arguments; none means each Worker gets the kind of Agent the Factory says, started with its Brief
    /// and the MCP endpoint (which then needs `--mcp-bind`).
    #[arg(last = true)]
    pub agent: Vec<String>,
}

/// What the Outpost does.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print the header an Agent presents to the Outpost's MCP endpoint, from the file that holds its bearer: the command an Agent runs to
    /// get it, so that no bearer is in its argument list.
    Header {
        /// The file that holds the bearer.
        #[arg(long)]
        file: PathBuf,
        /// Print the value of the header alone, `Bearer <the bearer>`, as an Agent that runs a command for it and not for JSON takes it.
        #[arg(long)]
        raw: bool,
    },
    /// Dial the Factory and run Agents until interrupted.
    Run(Box<Run>),
    /// Run read-only offline refusal-friction analysis over collected Agent Sessions.
    Retro {
        /// The Outpost's SQLite database path; or name `--postgres`.
        #[arg(long, env = "JIDOKA_OUTPOST_DB")]
        db: Option<PathBuf>,
        /// A Postgres database URL instead of `--db`.
        #[arg(long, env = "JIDOKA_OUTPOST_POSTGRES")]
        postgres: Option<String>,
        /// Output machine-readable JSON instead of plain text.
        #[arg(long)]
        json: bool,
    },
}

fn write_header(file: &Path, raw: bool, out: &mut (dyn Write + Send)) -> Result<()> {
    let bearer = std::fs::read_to_string(file).with_context(|| file.display().to_string())?;
    let value = format!("Bearer {}", bearer.trim());
    if raw {
        writeln!(out, "{value}")?;
    } else {
        writeln!(out, "{}", serde_json::json!({"Authorization": value}))?;
    }
    Ok(())
}

async fn run_retro(
    db: Option<PathBuf>,
    postgres: Option<String>,
    json: bool,
    out: &mut (dyn Write + Send),
) -> Result<()> {
    let rendered = tokio::task::spawn_blocking(move || -> Result<String> {
        let store = engine::open(db.as_deref(), postgres.as_deref())?;
        let patterns = crate::retro::mine_sessions_from_store(&store)?;
        let text = crate::retro::render_friction(&patterns, json);
        drop(store);
        Ok(text)
    })
    .await??;
    write!(out, "{rendered}")?;
    Ok(())
}

fn probe_driver(kind: DriverKind) -> std::result::Result<Probe, DriverError> {
    match kind {
        DriverKind::Orca => Orca::new(Orca::default_program(), "", None).probe(),
        DriverKind::Hc => Hc::new("hc", "").probe(),
    }
}

/// Probe every configured driver in preference order, returning all reachable drivers and selecting the first reachable one as preferred.
///
/// # Errors
/// When no configured driver answers `probe`.
pub fn probe_drivers_with(
    configured: &[DriverKind],
    probe_one: impl Fn(DriverKind) -> std::result::Result<Probe, DriverError>,
) -> Result<ProbedDrivers> {
    let mut seen = Vec::new();
    let mut available = Vec::new();
    let mut failures = Vec::new();
    for &kind in configured {
        if seen.contains(&kind) {
            continue;
        }
        seen.push(kind);
        match probe_one(kind) {
            Ok(probe) => available.push((kind, probe)),
            Err(error) => failures.push(format!("{}: {error}", kind.name())),
        }
    }
    let Some(&(preferred, _)) = available.first() else {
        anyhow::bail!(
            "no configured terminal driver is reachable ({})",
            failures.join("; ")
        );
    };
    Ok(ProbedDrivers {
        available,
        preferred,
    })
}

/// Run a command; `shutdown` ends a `run`.
///
/// # Errors
/// What went wrong, with its context.
pub async fn run(cli: Cli, shutdown: impl Future<Output = ()> + Send) -> Result<()> {
    run_with_probe(cli, shutdown, probe_driver).await
}

/// [`run`] using `probe_one` to probe every configured terminal driver before selecting the preferred reachable one.
///
/// # Errors
/// What went wrong, with its context.
pub async fn run_with_probe(
    cli: Cli,
    shutdown: impl Future<Output = ()> + Send,
    probe_one: impl Fn(DriverKind) -> std::result::Result<Probe, DriverError>,
) -> Result<()> {
    let mut out = std::io::stdout();
    match cli.command {
        Command::Header { file, raw } => write_header(&file, raw, &mut out),
        Command::Retro { db, postgres, json } => run_retro(db, postgres, json, &mut out).await,
        Command::Run(args) => {
            let (args, prepared) = prepare_run(*args, &mut out).await?;
            let probed = probe_drivers_with(&args.drivers, probe_one)?;
            let available: Vec<&str> = probed
                .available
                .iter()
                .map(|(kind, _)| kind.name())
                .collect();
            tracing::info!(
                available = ?available,
                preferred = probed.preferred.name(),
                "probed terminal drivers"
            );
            let state_path = args.work_dir.join("orca-terminals.json");
            match probed.preferred {
                DriverKind::Orca => {
                    run_prepared(args, prepared, &mut out, shutdown, move |owner| {
                        Arc::new(Orca::new(Orca::default_program(), owner, Some(state_path)))
                    })
                    .await
                }
                DriverKind::Hc => {
                    run_prepared(args, prepared, &mut out, shutdown, move |owner| {
                        Arc::new(Hc::new("hc", owner))
                    })
                    .await
                }
            }
        }
    }
}

/// [`run`] with the terminal driver of the caller's choice, given the id of the endpoint that owns its terminals.
///
/// # Errors
/// What went wrong, with its context.
pub async fn run_with<D: Driver + 'static>(
    cli: Cli,
    shutdown: impl Future<Output = ()> + Send,
    driver: impl FnOnce(&str) -> Arc<D> + Send,
) -> Result<()> {
    run_to(cli, &mut std::io::stdout(), shutdown, driver).await
}

/// [`run_with`], saying what it says to `out`.
///
/// # Errors
/// What went wrong, with its context.
pub async fn run_to<D: Driver + 'static>(
    cli: Cli,
    out: &mut (dyn Write + Send),
    shutdown: impl Future<Output = ()> + Send,
    driver: impl FnOnce(&str) -> Arc<D> + Send,
) -> Result<()> {
    match cli.command {
        Command::Header { file, raw } => write_header(&file, raw, out)?,
        Command::Retro { db, postgres, json } => run_retro(db, postgres, json, out).await?,
        Command::Run(args) => {
            let (args, prepared) = prepare_run(*args, out).await?;
            run_prepared(args, prepared, out, shutdown, driver).await?;
        }
    }
    Ok(())
}

struct Prepared {
    store: Arc<Dynamic>,
    endpoint: Endpoint,
    link: Remote,
}

async fn prepare_run(mut args: Run, out: &mut (dyn Write + Send)) -> Result<(Run, Prepared)> {
    anyhow::ensure!(
        !args.agent.is_empty() || args.mcp_bind.is_some(),
        "give a program after `--`, or `--mcp-bind` so that each Worker gets the Agent of its kind"
    );
    let (db, postgres) = (args.db.clone(), args.postgres.clone());
    // On a thread of its own: the Postgres client runs a runtime of its own, which cannot start inside this one.
    let store = Arc::new(
        tokio::task::spawn_blocking(move || engine::open(db.as_deref(), postgres.as_deref()))
            .await??,
    );
    let key = {
        let seeds: Vec<jidoka_secrets::Secret> = std::iter::once(args.secret_seed.clone())
            .chain(std::mem::take(&mut args.secret_seed_previous))
            .collect();
        let vault = jidoka_secrets::Vault::new(Arc::new(jidoka_secrets::Seed::new(&seeds)?));
        let store = Arc::clone(&store);
        tokio::task::spawn_blocking(move || {
            let count = store
                .rewrap_secrets(vault.current(), &|name, sealed| vault.rewrap(name, sealed))?;
            if count > 0 {
                tracing::info!(count, "secrets were sealed under the current key");
            }
            crate::identity::node_key(&*store, &vault)
        })
        .await??
    };
    let endpoint = bind(Config {
        alpn: ALPN.to_vec(),
        secret_key: Some(key),
        relays: std::mem::take(&mut args.relay),
        bind: None,
    })
    .await?;
    // The id that a User registers in the Factory.
    writeln!(out, "endpoint id {}", endpoint.id())?;
    let target = address(
        &args.factory,
        &args.factory_direct,
        args.factory_relay.as_deref(),
    )?;
    let link = Remote(client::<Protocol>(endpoint.clone(), target, ALPN));
    Ok((
        args,
        Prepared {
            store,
            endpoint,
            link,
        },
    ))
}

async fn run_prepared<D: Driver + 'static>(
    args: Run,
    prepared: Prepared,
    out: &mut (dyn Write + Send),
    shutdown: impl Future<Output = ()> + Send,
    driver: impl FnOnce(&str) -> Arc<D> + Send,
) -> Result<()> {
    let Prepared {
        store,
        endpoint,
        link,
    } = prepared;
    let driver = driver(&endpoint.id().to_string());
    // The terminal driver runs its programs from its own directory: the Workers' directories are named absolutely.
    std::fs::create_dir_all(&args.work_dir).with_context(|| args.work_dir.display().to_string())?;
    let work_dir = args
        .work_dir
        .canonicalize()
        .with_context(|| args.work_dir.display().to_string())?;
    let mirrors = Arc::new(
        Mirrors::new(&args.git, work_dir.join("mirrors"))
            .with_agent_user(args.agent_user.clone())
            .with_max_bundle_bytes(args.max_bundle_bytes),
    );
    let worker_git = Arc::new(WorkerGit::new(mirrors));
    let toolchain = toolchain_of(
        args.mise.as_deref(),
        &args.agent_tool,
        &work_dir,
        args.agent_user.as_deref(),
    )?;
    let wrq_activity = Arc::new(crate::wrq_proxy::WrqActivity::default());
    let wrq_upstream = args.wrq_url.map(|base_url| crate::wrq_proxy::WrqUpstream {
        base_url,
        token: args.wrq_token.map(|s| s.expose().to_owned()),
    });
    let wrq_proxy_enabled = wrq_upstream.is_some();
    let (mcp, endpoint_task) = match &args.mcp_bind {
        Some(address) => {
            let (mcp, task) = serve_mcp(
                address,
                &store,
                link.clone(),
                Arc::clone(&worker_git),
                Arc::clone(&wrq_activity),
                wrq_upstream,
                args.factory_origin.as_deref(),
                out,
            )
            .await?;
            (Some(mcp), Some(task))
        }
        None => (None, None),
    };
    if let Some(code) = &args.enrol {
        redeem_enrolment(&link, code.expose()).await?;
    }
    let mut outpost = Outpost::new(
        link,
        store,
        driver,
        Settings {
            agent: args.agent,
            work_dir,
            page: 100,
            mcp,
        },
    );
    let update_argv = args
        .update_command
        .as_deref()
        .map(crate::update::parse_command_argv)
        .transpose()
        .map_err(|e| anyhow::anyhow!("--update-command: {e}"))?;
    outpost = outpost
        .with_agents(crate::agent::provisioned_agents())
        .with_capabilities_and_quotas(args.capability, args.quota_probe)
        .with_git(worker_git)
        .with_wrq_activity(wrq_activity, wrq_proxy_enabled)
        .with_update_command(update_argv)
        .with_worktrees(crate::worktree::Worktrees::new(args.git));
    if let Some(toolchain) = toolchain {
        outpost = outpost.with_toolchain(toolchain);
    }
    if !args.host.is_empty() {
        let least = args.min_free_mb.saturating_mul(1024 * 1024);
        outpost = outpost.with_hosts(args.host, Arc::new(DiskFree { least }));
    }
    let ended = passes(&outpost, args.interval_ms, args.once, shutdown).await;
    if let Some(task) = endpoint_task {
        task.abort();
    }
    endpoint.close().await;
    ended
}

/// The Toolchain of an Outpost run with `--mise`, in its own directory under `work_dir`, outside every Worktree.
fn toolchain_of(
    mise: Option<&Path>,
    pins: &[Pin],
    work_dir: &Path,
    agent_user: Option<&str>,
) -> Result<Option<Toolchain>> {
    let Some(mise) = mise else {
        return Ok(None);
    };
    anyhow::ensure!(
        mise.is_absolute(),
        "--mise {} is not an absolute path",
        mise.display()
    );
    Ok(Some(Toolchain {
        mise: mise.to_path_buf(),
        dir: work_dir.join("toolchain"),
        pins: pins
            .iter()
            .map(|pin| (pin.kind, pin.version.clone()))
            .collect(),
        agent_user: agent_user.map(str::to_owned),
    }))
}

/// Redeem a one-time enrolment code with the Factory; if this Outpost is already registered, continue normally.
///
/// # Errors
/// When the Factory refuses the code for any reason other than `AlreadyRegistered`, or the link fails.
pub async fn redeem_enrolment<A: Api>(link: &A, code: &str) -> Result<()> {
    match link
        .enrol(enrol::Request {
            body: wire::EnrolRequest {
                code: code.to_owned(),
            },
        })
        .await
    {
        Ok(_) => {
            tracing::info!("outpost enrolled with the Factory");
            Ok(())
        }
        Err(jidoka_protocol::client::Error::Refused(enrol::Refusal::Status409(refused)))
            if refused.reason == wire::EnrolRefusal::AlreadyRegistered =>
        {
            tracing::info!("outpost is already registered; continuing");
            Ok(())
        }
        Err(error) => Err(anyhow::anyhow!("enrolment refused: {error}")),
    }
}

/// Serve the MCP endpoint, the `wrq` loopback proxy, and the receiver of OpenTelemetry on `address`.
async fn serve_mcp(
    address: &str,
    store: &Arc<Dynamic>,
    link: impl Api + Clone + 'static,
    git: Arc<WorkerGit>,
    wrq_activity: Arc<crate::wrq_proxy::WrqActivity>,
    wrq_upstream: Option<crate::wrq_proxy::WrqUpstream>,
    factory_origin: Option<&str>,
    out: &mut (dyn Write + Send),
) -> Result<(Mcp, tokio::task::JoinHandle<()>)> {
    // An Agent keeps the URL it was started with, and runs on through an Outpost restart: a port chosen anew would leave it with a dead one.
    let named = tokio::net::lookup_host(address).await;
    anyhow::ensure!(
        !named.is_ok_and(|mut found| found.any(|found| found.port() == 0)),
        "the MCP address {address} needs a fixed port, not 0"
    );
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("the MCP address {address}"))?;
    let local = listener.local_addr()?;
    let issuer = format!("http://{local}");
    let url = format!("{issuer}/mcp");
    writeln!(out, "mcp address {url}")?;
    let mut router = mcp::router_with_git(
        Arc::clone(&tokens),
        Arc::clone(store),
        Arc::new(mcp::OverLink(link.clone())),
        Arc::clone(&git),
    )
    .merge(otlp::router(Arc::clone(&tokens), Arc::clone(store)))
    .merge(crate::wrq_proxy::router(
        Arc::clone(&tokens),
        Arc::clone(store),
        git,
        wrq_activity,
        wrq_upstream,
    ));
    if let Some(consent_origin) = factory_origin.filter(|s| !s.is_empty()) {
        router = router.merge(oauth::router(
            &issuer,
            consent_origin,
            Arc::new(oauth::OverLink(link)),
        ));
    }
    let task = tokio::spawn(async move { drop(axum::serve(listener, router).await) });
    Ok((
        Mcp {
            tokens,
            url,
            tools: [
                "done", "ask", "inbox", "push", "sync", "requests", "answer", "escalate", "notice",
            ]
            .map(str::to_owned)
            .to_vec(),
        },
        task,
    ))
}

/// Make passes until `shutdown`, or one pass when `once`; a pass that fails ends only a single pass, unless it is the only one.
async fn passes<A: Api, S: OutpostStore + Sessions + 'static, D: Driver + 'static>(
    outpost: &Outpost<A, S, D>,
    interval_ms: u64,
    once: bool,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<()> {
    tokio::pin!(shutdown);
    let mut ticks = tokio::time::interval(Duration::from_millis(interval_ms.max(1)));
    loop {
        tokio::select! {
            () = &mut shutdown => return Ok(()),
            _ = ticks.tick() => {}
        }
        match outpost.pass().await {
            Ok(report) => {
                tracing::info!(?report, "a pass");
                if report.restart_requested {
                    tracing::info!("Outpost self-update applied; exiting cleanly for restart");
                    return Ok(());
                }
            }
            Err(error) if once => return Err(error.into()),
            Err(error) => {
                tracing::warn!(%error, "a pass failed; the next one goes on from it");
            }
        }
        if once {
            return Ok(());
        }
    }
}
