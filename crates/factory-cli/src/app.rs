//! The Factory: one process that serves the link to the registered Outposts and the UI API. It is configured by its environment, which is
//! how a container starts it, and by flags of the same names.

use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::{Args, Parser, Subcommand};
use jidoka_auth::Account;
use jidoka_factory_store::{
    Dynamic, Enrolments as _, Pendings, People as _, ProjectRow, Registry, SignIns, project_token,
};
use jidoka_secrets::Vault;
use jidoka_transport::{ALPN, Config, SecretKey, bind};

use crate::drive::Driver;
use crate::layers::Files;
use crate::outposts::Outposts;
use crate::{clock, cookie, engine, poll, service, ui};

/// The Factory.
#[derive(Debug, Parser)]
#[command(name = "jidoka-factory", version)]
pub struct Cli {
    /// What it serves, and to whom.
    #[command(flatten)]
    pub serve: Serve,
    /// Optional one-shot administrative command (default: serve the Factory).
    #[command(subcommand)]
    pub command: Option<AdminCommand>,
}

/// One-shot administrative commands against the Factory's store.
#[derive(Debug, Subcommand)]
pub enum AdminCommand {
    /// Adopt or update a Project with its sealed Forge token.
    AddProject {
        /// Project identifier.
        #[arg(long)]
        id: String,
        /// Forge kind (`github`, `gitlab`, `forgejo`, `gitea`).
        #[arg(long)]
        forge: String,
        /// Forge API base URL (for example `https://api.github.com`).
        #[arg(long)]
        url: String,
        /// Repository `owner/name`.
        #[arg(long)]
        repo: String,
        /// Forge access token (sealed with `JIDOKA_SECRET_SEED`).
        #[arg(long, env = "JIDOKA_PROJECT_TOKEN", hide_env_values = true)]
        token: jidoka_secrets::Secret,
    },
    /// Mint a one-time Outpost Enrolment code for an admin User (`forge:username`).
    EnrolCode {
        /// Owner account as `forge:username` (must match `--admin`).
        #[arg(long)]
        owner: String,
    },
    /// Run read-only offline retrospective analyzers over the Factory's store.
    Retro {
        /// Which retrospective analyzer to run.
        #[command(subcommand)]
        action: RetroCommand,
    },
}

/// Offline read-only retrospective analyzers for the Factory.
#[derive(Debug, Subcommand)]
pub enum RetroCommand {
    /// Derive candidate missed escalations from recorded Factory Events.
    Misses {
        /// Lookahead window in hours after a Coordinator decision (default 24).
        #[arg(long, default_value_t = 24)]
        window_hours: u64,
        /// Output machine-readable JSON instead of plain text.
        #[arg(long)]
        json: bool,
    },
    /// Aggregate OpenTelemetry Usage by Worker, issue, Role, and Project (marking missing exports as unknown, never zero).
    Usage {
        /// Filter to a single Project id.
        #[arg(long)]
        project: Option<String>,
        /// Filter to a single issue id (`project#number`).
        #[arg(long)]
        issue: Option<String>,
        /// Output machine-readable JSON instead of plain text.
        #[arg(long)]
        json: bool,
    },
}

/// What the Factory serves, and to whom. Each setting is a flag or the environment variable of the same name, `JIDOKA_` and the flag in
/// capitals; a list is one variable with its items separated by commas.
#[derive(Debug, Args)]
pub struct Serve {
    /// The Factory's database, a SQLite file made if it is not there; or name `--postgres`.
    #[arg(long, env = "JIDOKA_DB")]
    pub db: Option<PathBuf>,
    /// A Postgres database to use instead, by URL.
    #[arg(long, env = "JIDOKA_POSTGRES")]
    pub postgres: Option<String>,
    /// A relay server, by URL (repeatable); none means direct addresses only.
    #[arg(long, env = "JIDOKA_RELAY", value_delimiter = ',')]
    pub relay: Vec<String>,
    /// The local address to bind, `ip:port`.
    #[arg(long, env = "JIDOKA_BIND")]
    pub bind: Option<String>,
    /// The address to serve the UI API on, `ip:port`; none means no HTTP. A person is signed in by a cookie that only `https` keeps safe: put it
    /// behind a TLS proxy, and give `--origin`.
    #[arg(long, env = "JIDOKA_HTTP")]
    pub http: Option<String>,
    /// The origin the UI API is served at, `https://host` (or `http://localhost:port`): where the Forges send a person back to, and the only
    /// origin from which a request that changes something is taken.
    #[arg(long, env = "JIDOKA_ORIGIN")]
    pub origin: Option<String>,
    /// A Factory admin the deployment names, `forge:username` (repeatable): the first of them to sign in as that name is one.
    #[arg(long, env = "JIDOKA_ADMIN", value_delimiter = ',')]
    pub admin: Vec<String>,
    /// The address of the Forge of the first sign-in, `https://host` (or `http://localhost:port`): used only before any sign-in Forge has
    /// been configured, with `--initial-user`, `--initial-client-id` and `--initial-client-secret`, which register the Factory on it.
    #[arg(long, env = "JIDOKA_INITIAL_FORGE")]
    pub initial_forge: Option<String>,
    /// The username on that Forge of the first Factory admin, who signs in with it and sets the rest through the UI API.
    #[arg(long, env = "JIDOKA_INITIAL_USER")]
    pub initial_user: Option<String>,
    /// The id of the OAuth application registered on that Forge for the Factory, whose redirect address is the origin and
    /// `/api/sign-in/<host of the Forge>/callback`.
    #[arg(long, env = "JIDOKA_INITIAL_CLIENT_ID")]
    pub initial_client_id: Option<String>,
    /// The secret of that application.
    #[arg(long, env = "JIDOKA_INITIAL_CLIENT_SECRET", hide_env_values = true)]
    pub initial_client_secret: Option<jidoka_secrets::Secret>,
    /// The seed of the key that secrets are sealed under: at least 32 random bytes, as text. Without it the Factory takes no token.
    #[arg(long, env = "JIDOKA_SECRET_SEED", hide_env_values = true)]
    pub secret_seed: Option<jidoka_secrets::Secret>,
    /// The seeds that secrets were sealed under before (comma separated): kept until every secret is sealed under the current one.
    #[arg(
        long,
        env = "JIDOKA_SECRET_SEED_PREVIOUS",
        hide_env_values = true,
        value_delimiter = ','
    )]
    pub secret_seed_previous: Vec<jidoka_secrets::Secret>,
    /// Lifetime of newly created Outpost enrolment codes, in seconds.
    #[arg(
        long,
        env = "JIDOKA_FACTORY_ENROLMENT_TTL_SECS",
        default_value_t = crate::enrolment::DEFAULT_TTL_SECS
    )]
    pub enrolment_ttl_secs: u64,
    /// Base URL of the `wrq` API used to verify Step Evidence on `done`.
    #[arg(long, env = "JIDOKA_WRQ_URL")]
    pub wrq_url: Option<String>,
    /// Bearer token for the `wrq` API (sealed under `wrq/token` when a secret seed is configured).
    #[arg(long, env = "JIDOKA_WRQ_TOKEN", hide_env_values = true)]
    pub wrq_token: Option<jidoka_secrets::Secret>,
    /// Optional command argv executed (without a shell) when a Factory admin triggers a Factory self-update.
    #[arg(long, env = "JIDOKA_UPDATE_COMMAND")]
    pub update_command: Option<String>,
}

/// Run the Factory; `shutdown` ends it.
///
/// # Errors
/// What went wrong, with its context.
pub async fn run(cli: Cli, shutdown: impl Future<Output = ()> + Send) -> Result<()> {
    run_to(cli, &mut std::io::stdout(), shutdown).await
}

/// [`run`], saying what it says to `out`.
///
/// # Errors
/// What went wrong, with its context.
pub async fn run_to(
    cli: Cli,
    out: &mut (dyn Write + Send),
    shutdown: impl Future<Output = ()> + Send,
) -> Result<()> {
    match cli.command {
        None => serve(cli.serve, out, shutdown).await,
        Some(AdminCommand::AddProject {
            id,
            forge,
            url,
            repo,
            token,
        }) => add_project(&cli.serve, &id, &forge, &url, &repo, &token, out).await,
        Some(AdminCommand::EnrolCode { owner }) => mint_enrol_code(&cli.serve, &owner, out).await,
        Some(AdminCommand::Retro { action }) => run_retro(&cli.serve, action, out).await,
    }
}

async fn run_retro(args: &Serve, action: RetroCommand, out: &mut (dyn Write + Send)) -> Result<()> {
    let store = open_store(args.db.as_ref(), args.postgres.as_ref()).await?;
    let s = Arc::clone(&store);
    let rendered = tokio::task::spawn_blocking(move || -> Result<String> {
        match action {
            RetroCommand::Misses { window_hours, json } => {
                let window_ms = i64::try_from(window_hours)
                    .unwrap_or(24)
                    .saturating_mul(3_600_000);
                let misses = crate::retro::derive_misses_from_store(&*s, window_ms)?;
                Ok(crate::retro::render_misses(&misses, json))
            }
            RetroCommand::Usage {
                project,
                issue,
                json,
            } => {
                let report = crate::retro::aggregate_usage_from_store(
                    &*s,
                    project.as_deref(),
                    issue.as_deref(),
                )?;
                Ok(crate::retro::render_usage(&report, json))
            }
        }
    })
    .await??;
    write!(out, "{rendered}")?;
    tokio::task::spawn_blocking(move || drop(store)).await?;
    Ok(())
}

async fn add_project(
    args: &Serve,
    id: &str,
    forge: &str,
    url: &str,
    repo: &str,
    token: &jidoka_secrets::Secret,
    out: &mut (dyn Write + Send),
) -> Result<()> {
    anyhow::ensure!(
        !id.trim().is_empty() && !url.trim().is_empty() && !repo.trim().is_empty(),
        "id, url, and repo must be non-empty"
    );
    anyhow::ensure!(
        matches!(forge, "github" | "gitlab" | "forgejo" | "gitea"),
        "{forge}: forge must be github, gitlab, forgejo, or gitea"
    );
    let store = open_store(args.db.as_ref(), args.postgres.as_ref()).await?;
    let vault = vault_in(args, &store)
        .await?
        .context("add-project requires --secret-seed / JIDOKA_SECRET_SEED to seal the token")?;
    let sealed = vault
        .seal(&project_token(id), token)
        .map_err(|e| anyhow::anyhow!("seal project token: {e}"))?;
    let row = ProjectRow {
        id: id.to_owned(),
        forge: forge.to_owned(),
        url: url.to_owned(),
        repo: repo.to_owned(),
        close_on_completion: true,
        token_last_four: sealed.last_four.clone(),
    };
    let s = Arc::clone(&store);
    tokio::task::spawn_blocking(move || s.set_project(&row, Some(&sealed))).await??;
    writeln!(out, "project {id} configured ({forge} {repo})")?;
    tokio::task::spawn_blocking(move || drop(store)).await?;
    Ok(())
}

async fn mint_enrol_code(args: &Serve, owner: &str, out: &mut (dyn Write + Send)) -> Result<()> {
    let (forge, username) = owner
        .split_once(':')
        .filter(|(f, u)| !f.is_empty() && !u.is_empty())
        .with_context(|| format!("{owner}: owner must be forge:username"))?;
    let admins = vec![(forge.to_owned(), username.to_owned())];
    let account = Account {
        forge: forge.to_owned(),
        id: username.to_owned(),
        username: username.to_owned(),
    };
    let store = open_store(args.db.as_ref(), args.postgres.as_ref()).await?;
    let now = clock::now_ms();
    let ttl_ms = i64::try_from(args.enrolment_ttl_secs)
        .unwrap_or(900)
        .saturating_mul(1000);
    let (id, code, hash) = crate::enrolment::generate_code()
        .map_err(|e| anyhow::anyhow!("generate enrolment code: {e}"))?;
    let s = Arc::clone(&store);
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut uid = None;
        s.change_directory(&admins, now, "user_signed_in", &mut |dir| {
            uid = Some(dir.forge_sign_in(&account, now)?);
            Ok(())
        })?;
        let user = uid.context("owner sign-in returned no user id")?;
        s.create_enrolment(&id, user, &hash, now, now.saturating_add(ttl_ms))?;
        Ok(())
    })
    .await??;
    writeln!(out, "{code}")?;
    tokio::task::spawn_blocking(move || drop(store)).await?;
    Ok(())
}

async fn serve(
    args: Serve,
    out: &mut (dyn Write + Send),
    shutdown: impl Future<Output = ()> + Send,
) -> Result<()> {
    let store = open_store(args.db.as_ref(), args.postgres.as_ref()).await?;
    let vault = vault_in(&args, &store).await?;
    let initial = crate::initial::Initial::of(
        args.initial_forge.as_ref(),
        args.initial_user.as_ref(),
        args.initial_client_id.as_ref(),
        args.initial_client_secret.as_ref(),
    )?;
    if let Some(initial) = &initial {
        keep_initial(&store, vault.as_ref(), initial).await?;
    }
    let signing = sign_in_of(&args, &store, vault.clone(), initial.as_ref())?;
    let registered = Outposts::default();
    keep_outposts(&store, &signing.admins, &registered).await;
    let endpoint = bind(Config {
        alpn: ALPN.to_vec(),
        secret_key: Some(link_key(&store, vault.as_ref()).await?),
        relays: args.relay,
        bind: args.bind,
    })
    .await?;
    say_where(out, &endpoint)?;
    let wrq_client = build_wrq_client(&store, vault.as_ref(), args.wrq_url, args.wrq_token).await;
    let poller = Arc::new(
        poll::Poller::from_store(Arc::clone(&store), vault.clone())
            .registered_by(registered.clone())
            .with_wrq(Arc::clone(&wrq_client)),
    );
    let projects = poller.projects();
    let files = projects.clone() as Arc<dyn Files>;
    let branches = projects.clone() as Arc<dyn crate::wrq::BranchTrees>;
    let polling = async {
        loop {
            poll_once(&poller).await;
            tokio::time::sleep(poll_wait(&store).await).await;
        }
    };
    let admins = signing.admins.clone();
    let enrolment_ttl_ms = i64::try_from(args.enrolment_ttl_secs)
        .unwrap_or(900)
        .saturating_mul(1000);
    let s_reconcile = Arc::clone(&store);
    tokio::task::spawn_blocking(move || {
        crate::update::reconcile_stale_factory_updates(&*s_reconcile);
    })
    .await?;
    let update_argv = args
        .update_command
        .as_deref()
        .map(crate::update::parse_command_argv)
        .transpose()
        .map_err(|e| anyhow::anyhow!("--update-command: {e}"))?;
    let updater = Arc::new(crate::update::FactoryUpdater::new(update_argv));
    let api = match &args.http {
        Some(address) => Some(
            http(
                address,
                &store,
                &registered,
                signing,
                vault,
                enrolment_ttl_ms,
                Arc::clone(&updater),
                Arc::clone(&projects),
                out,
            )
            .await?,
        ),
        None => None,
    };
    let http_serving = async {
        match api {
            Some((listener, router)) => drop(axum::serve(listener, router).await),
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = service::serve_as(endpoint.clone(), Arc::clone(&store), registered.clone(), Arc::clone(&files), Arc::new(admins.clone()), Some(projects)) => {}
        () = http_serving => {}
        () = polling => {}
        () = sweeping(Arc::clone(&store)) => {}
        () = driving(
            Arc::clone(&store),
            &registered,
            Arc::clone(&files),
            Arc::clone(&branches),
            Arc::clone(&wrq_client),
        ) => {}
        () = keeping_outposts(Arc::clone(&store), admins, registered.clone()) => {}
        () = updater.restart_requested() => {
            tracing::info!("Factory self-update completed; shutting down for restart");
        }
        () = shutdown => {}
    }
    endpoint.close().await;
    // The Postgres client ends its connection by blocking, which a thread that drives tasks must not do.
    tokio::task::spawn_blocking(move || drop((store, poller, files, branches))).await?;
    Ok(())
}

/// How a person signs in to the UI API.
struct SignIn {
    origin: Option<String>,
    forges: Option<Arc<dyn jidoka_auth::ForgeLogin>>,
    passkeys: Option<Arc<dyn jidoka_auth::Passkeys>>,
    admins: Vec<(String, String)>,
}

/// What the command line says of signing in: the origin and the Factory admins by name; the Forges are what the store holds.
fn sign_in_of(
    args: &Serve,
    store: &Arc<Dynamic>,
    vault: Option<Arc<Vault>>,
    initial: Option<&crate::initial::Initial>,
) -> Result<SignIn> {
    let mut admins = args
        .admin
        .iter()
        .map(|admin| {
            admin
                .split_once(':')
                .filter(|(forge, name)| !forge.is_empty() && !name.is_empty())
                .map(|(forge, name)| (forge.to_owned(), name.to_owned()))
                .with_context(|| format!("{admin}: an admin is forge:username"))
        })
        .collect::<Result<Vec<_>>>()?;
    // The first sign-in's user is a Factory admin, for as long as the environment names them: they set the rest.
    if let Some(initial) = initial {
        admins.push(initial.admin()?);
    }
    // The origin is a scheme and a host, as a browser says it in `Origin`: no path, no trailing slash.
    let origin = args
        .origin
        .as_deref()
        .map(|origin| origin.trim_end_matches('/'));
    if let Some(origin) = origin {
        anyhow::ensure!(
            jidoka_auth_forge::secure(origin)
                && origin
                    .split_once("://")
                    .is_some_and(|(_, rest)| !rest.contains('/')),
            "{origin}: the origin is https (or http to this machine), a scheme and a host"
        );
    }
    // A person signs in with a Forge that the store holds, and the Forge sends the browser back to the origin: with none, no one signs in.
    let forges = origin.map(|_| {
        Arc::new(crate::forges::Stored::new(Arc::clone(store), vault))
            as Arc<dyn jidoka_auth::ForgeLogin>
    });
    // A passkey belongs to the host of the origin: it signs in nowhere else, and an origin that is an address has no host to belong to, so
    // there a person signs in with the Forge only.
    let passkeys =
        origin.and_then(
            |origin| match jidoka_auth_passkey::Relying::new(origin, "Jidoka") {
                Ok(relying) => Some(Arc::new(relying) as Arc<dyn jidoka_auth::Passkeys>),
                Err(why) => {
                    tracing::warn!(%why, "passkeys are not offered");
                    None
                }
            },
        );
    Ok(SignIn {
        origin: origin.map(str::to_owned),
        forges,
        passkeys,
        admins,
    })
}

/// Remove the sign-ins and the attempts that have ended, as long as the Factory serves: nothing else removes what no one uses again.
async fn sweeping(store: Arc<Dynamic>) {
    let mut ticks = tokio::time::interval(std::time::Duration::from_mins(10));
    loop {
        ticks.tick().await;
        sweep_once(&store).await;
    }
}

/// One sweep, on a thread of its own, with what it removed or what went wrong logged.
pub async fn sweep_once(store: &Arc<Dynamic>) {
    let worker = Arc::clone(store);
    let swept = tokio::task::spawn_blocking(move || {
        let now = clock::now_ms();
        let ended = worker.sweep_sign_ins(now, cookie::LIFETIME)?;
        let attempts = worker.sweep_pendings(now)?;
        Ok::<_, jidoka_factory_store::Error>((ended, attempts))
    })
    .await;
    match swept {
        Ok(Ok((ended, attempts))) => tracing::debug!(ended, attempts, "swept what had ended"),
        Ok(Err(error)) => tracing::warn!(%error, "could not sweep what had ended"),
        Err(error) => tracing::warn!(%error, "a sweep did not finish"),
    }
}

/// The UI API's listener and router.
async fn http(
    address: &str,
    store: &Arc<Dynamic>,
    outposts: &Outposts,
    signing: SignIn,
    vault: Option<Arc<Vault>>,
    enrolment_ttl_ms: i64,
    updater: Arc<crate::update::FactoryUpdater>,
    projects: Arc<poll::Projects>,
    out: &mut (dyn Write + Send),
) -> Result<(tokio::net::TcpListener, axum::Router)> {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("the UI API address {address}"))?;
    writeln!(out, "http address {}", listener.local_addr()?)?;
    let mut api = ui::Ui::new(Arc::clone(store), std::collections::BTreeSet::new())
        .registered_by(outposts.clone())
        .with_enrolment_ttl(enrolment_ttl_ms)
        .with_updater(updater)
        .with_merge_projects(projects)
        .signed_in_by(
            Arc::new(cookie::CookieCallers::new(Arc::clone(store))),
            signing.admins,
        );
    if let Some(origin) = &signing.origin {
        api = api.at_origin(origin);
    }
    if let Some(forges) = signing.forges {
        api = api.forges_by(forges);
    }
    if let Some(passkeys) = signing.passkeys {
        api = api.passkeys_by(passkeys);
    }
    if let Some(vault) = vault {
        api = api.vault_by(vault);
    }
    Ok((listener, api.router()))
}

/// The vault that seals the secrets, when the Factory has a seed to seal them with, after every secret is sealed under its current key.
async fn vault_in(args: &Serve, store: &Arc<Dynamic>) -> Result<Option<Arc<Vault>>> {
    let vault = vault_of(args)?;
    if let Some(vault) = &vault {
        rotate_secrets(store, vault).await;
    }
    Ok(vault)
}

fn vault_of(args: &Serve) -> Result<Option<Arc<Vault>>> {
    let Some(current) = &args.secret_seed else {
        anyhow::ensure!(
            args.secret_seed_previous.is_empty(),
            "the seeds that secrets were sealed under before need the seed they are sealed under now"
        );
        return Ok(None);
    };
    let seeds: Vec<jidoka_secrets::Secret> = std::iter::once(current.clone())
        .chain(args.secret_seed_previous.iter().cloned())
        .collect();
    let keys = jidoka_secrets::Seed::new(&seeds)?;
    Ok(Some(Arc::new(Vault::new(Arc::new(keys)))))
}

/// Seal every secret under the current key again, on a thread of its own, with what it did logged.
pub async fn rotate_secrets(store: &Arc<Dynamic>, vault: &Arc<Vault>) {
    let (store, vault) = (Arc::clone(store), Arc::clone(vault));
    let rotated = tokio::task::spawn_blocking(move || {
        store.rewrap_secrets(vault.current(), &|name, sealed| vault.rewrap(name, sealed))
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|done| done.map_err(|error| error.to_string()));
    match rotated {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "secrets were sealed under the current key"),
        Err(error) => tracing::warn!(%error, "secrets could not be sealed under the current key"),
    }
}

/// Keep the Forge of the first sign-in when the Factory has never had one, on a thread of its own.
async fn keep_initial(
    store: &Arc<Dynamic>,
    vault: Option<&Arc<Vault>>,
    initial: &crate::initial::Initial,
) -> Result<()> {
    let (store, vault, initial) = (Arc::clone(store), vault.cloned(), initial.clone());
    let kept =
        tokio::task::spawn_blocking(move || initial.keep(&*store, vault.as_deref())).await??;
    if kept {
        tracing::info!("the Forge of the first sign-in was kept");
    }
    Ok(())
}

/// Open the store on a thread of its own: the Postgres client runs a runtime of its own, which cannot start inside this one.
async fn open_store(db: Option<&PathBuf>, postgres: Option<&String>) -> Result<Arc<Dynamic>> {
    let (db, postgres) = (db.cloned(), postgres.cloned());
    Ok(Arc::new(
        tokio::task::spawn_blocking(move || engine::open(db.as_deref(), postgres.as_deref()))
            .await??,
    ))
}

/// One poll of the Forges, on a thread of its own, with what it found logged.
pub async fn poll_once(poller: &Arc<poll::Poller<Dynamic>>) {
    let working = Arc::clone(poller);
    match tokio::task::spawn_blocking(move || working.poll()).await {
        Ok((registered, troubles)) => {
            for found in &registered {
                tracing::info!(project = %found.project, issue = found.number, command = found.command, "an issue was registered");
            }
            for trouble in &troubles {
                if trouble.again {
                    tracing::debug!(project = %trouble.project, "{}", trouble.what);
                } else {
                    tracing::warn!(project = %trouble.project, "{}", trouble.what);
                }
            }
        }
        Err(error) => tracing::warn!(%error, "a poll did not finish"),
    }
}

/// Say which endpoint the Factory is, and where it can be reached directly.
fn say_where(out: &mut (dyn Write + Send), endpoint: &jidoka_transport::Endpoint) -> Result<()> {
    writeln!(out, "endpoint id {}", endpoint.id())?;
    for address in endpoint.addr().ip_addrs() {
        writeln!(out, "direct address {address}")?;
    }
    Ok(())
}

/// Move the Courses of the issues that the Agents of the registered Outposts work on, as their Events come in.
async fn driving(
    store: Arc<Dynamic>,
    registered: &Outposts,
    files: Arc<dyn Files>,
    branches: Arc<dyn crate::wrq::BranchTrees>,
    wrq: Arc<dyn crate::wrq::WrqClient>,
) {
    let driver = Arc::new(
        Driver::new(store, Vec::new())
            .registered_by(registered.clone())
            .with_files(files)
            .with_branches(branches)
            .with_wrq(wrq),
    );
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        ticks.tick().await;
        drive_once(&driver).await;
    }
}

/// Build the Factory's `wrq` API client, sealing and reading `wrq/token` via `vault` when configured.
pub async fn build_wrq_client(
    store: &Arc<Dynamic>,
    vault: Option<&Arc<Vault>>,
    wrq_url: Option<String>,
    wrq_token: Option<jidoka_secrets::Secret>,
) -> Arc<dyn crate::wrq::WrqClient> {
    let Some(url) = wrq_url else {
        return Arc::new(crate::wrq::NoWrq);
    };
    let store = Arc::clone(store);
    let vault = vault.map(Arc::clone);
    let token = tokio::task::spawn_blocking(move || {
        let key = jidoka_factory_store::wrq_secret();
        if let Some(secret) = wrq_token {
            if let Some(vault) = &vault
                && let Some(sealed) = vault
                    .seal(key, &secret)
                    .inspect_err(|err| tracing::warn!(%err, "could not seal wrq token"))
                    .ok()
                && let Err(err) = store.keep_secret(key, &sealed)
            {
                tracing::warn!(%err, "could not persist sealed wrq token");
            }
            return Some(secret.expose().to_owned());
        }
        let vault = vault?;
        let sealed = store
            .secret(key)
            .inspect_err(|err| tracing::warn!(%err, "could not read sealed wrq token"))
            .ok()??;
        vault
            .open(key, &sealed)
            .inspect_err(|err| tracing::warn!(%err, "could not unseal wrq token"))
            .ok()
            .map(|opened| opened.expose().to_owned())
    })
    .await
    .ok()
    .flatten();
    Arc::new(crate::wrq::HttpWrqClient::new(&url, token))
}

/// One pass of the driver, on a thread of its own, with what it went past and what failed logged.
pub async fn drive_once(driver: &Arc<Driver<Dynamic>>) {
    let working = Arc::clone(driver);
    match tokio::task::spawn_blocking(move || working.pass()).await {
        Ok((skipped, failure)) => {
            for skip in &skipped {
                if skip.again {
                    tracing::debug!(outpost = %skip.outpost, seq = skip.seq, "{}", skip.why);
                } else {
                    tracing::warn!(outpost = %skip.outpost, seq = skip.seq, "{}", skip.why);
                }
            }
            if let Some(error) = failure {
                tracing::warn!(%error, "a Course could not be moved");
            }
        }
        Err(error) => tracing::warn!(%error, "a pass of the driver did not finish"),
    }
}

/// How long to wait before the next poll of the Forges, as the Factory is set now: a store that cannot say leaves the default.
async fn poll_wait(store: &Arc<Dynamic>) -> std::time::Duration {
    let store = Arc::clone(store);
    let settings = tokio::task::spawn_blocking(move || store.settings())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    std::time::Duration::from_secs(u64::from(settings.poll_secs.max(1)))
}

/// The key of the link, on a thread of its own: it is kept in the store, sealed, and the Factory has none without a seed to seal it with.
/// Its endpoint id is printed at start: the id an Outpost is told the Factory by.
async fn link_key(store: &Arc<Dynamic>, vault: Option<&Arc<Vault>>) -> Result<SecretKey> {
    let vault = vault.context(
        "the link to the Outposts needs a secret seed: the key that the Factory is known by is kept sealed",
    )?;
    let (store, vault) = (Arc::clone(store), Arc::clone(vault));
    tokio::task::spawn_blocking(move || crate::identity::node_key(&*store, &vault)).await?
}

/// Make the copy of the registered Outposts say what the Directory says now, on a thread of its own, with a failure logged.
pub async fn keep_outposts(store: &Arc<Dynamic>, admins: &[(String, String)], outposts: &Outposts) {
    let (store, admins, outposts) = (Arc::clone(store), admins.to_vec(), outposts.clone());
    let kept = tokio::task::spawn_blocking(move || outposts.refresh(&*store, &admins))
        .await
        .map_err(|error| error.to_string())
        .and_then(|done| done.map_err(|error| error.to_string()));
    if let Err(error) = kept {
        tracing::warn!(%error, "the registered Outposts could not be read");
    }
}

/// Keep the copy of the registered Outposts up to date, as long as the Factory serves: an Outpost that a User registers is served within a
/// second.
async fn keeping_outposts(store: Arc<Dynamic>, admins: Vec<(String, String)>, outposts: Outposts) {
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        ticks.tick().await;
        keep_outposts(&store, &admins, &outposts).await;
    }
}
