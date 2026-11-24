//! The Factory: one process that serves the link to the registered Outposts and the UI API. It is configured by its environment, which is
//! how a container starts it, and by flags of the same names.

use std::collections::BTreeSet;
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::{Args, Parser};
use jidoka_factory_store::{Dynamic, Pendings, Registry, SignIns};
use jidoka_secrets::Vault;
use jidoka_transport::{ALPN, Config, EndpointId, bind, load_or_create_key};

use crate::drive::Driver;
use crate::layers::{Files, NoFiles};
use crate::{clock, cookie, engine, poll, service, ui};

/// The Factory.
#[derive(Debug, Parser)]
#[command(name = "jidoka-factory", version)]
pub struct Cli {
    /// What it serves, and to whom.
    #[command(flatten)]
    pub serve: Serve,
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
    /// The key file, made if it is not there. The endpoint id of its key is printed at start: the id an Outpost is told the Factory by.
    #[arg(long, env = "JIDOKA_KEY_FILE")]
    pub key_file: PathBuf,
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
    /// A JSON list of the Forges a person may sign in with: `{"name", "kind", "url", "client_id", "client_secret_file"}` each, and optionally
    /// `issuer`, `api` and `pkce`; none means no one can sign in. It needs `--origin`.
    #[arg(long, env = "JIDOKA_SIGN_IN")]
    pub sign_in: Option<PathBuf>,
    /// A Factory admin the deployment names, `forge:username` (repeatable): the first of them to sign in as that name is one.
    #[arg(long, env = "JIDOKA_ADMIN", value_delimiter = ',')]
    pub admin: Vec<String>,
    /// A JSON list of the Projects to track: `{"id", "forge", "url", "repo", "token_file"}` each; none means no Forge is polled.
    #[arg(long, env = "JIDOKA_PROJECTS")]
    pub projects: Option<PathBuf>,
    /// Seconds between two polls of the Forges.
    #[arg(long, env = "JIDOKA_POLL_SECS", default_value_t = 60)]
    pub poll_secs: u64,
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
    /// The endpoint id of the registered Outpost; every Command is routed to it.
    #[arg(long, env = "JIDOKA_OUTPOST", value_delimiter = ',')]
    pub outpost: Vec<String>,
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
    serve(cli.serve, out, shutdown).await
}

async fn serve(
    args: Serve,
    out: &mut (dyn Write + Send),
    shutdown: impl Future<Output = ()> + Send,
) -> Result<()> {
    anyhow::ensure!(
        args.outpost.len() <= 1,
        "one Outpost per Factory for now: every Command goes to the one that is registered"
    );
    let store = open_store(args.db.as_ref(), args.postgres.as_ref()).await?;
    let signing = sign_in_of(&args)?;
    let vault = vault_in(&args, &store).await?;
    let registered = registered_outposts(&args.outpost)?;
    let endpoint = bind(Config {
        alpn: ALPN.to_vec(),
        secret_key: Some(load_or_create_key(&args.key_file)?),
        relays: args.relay,
        bind: args.bind,
    })
    .await?;
    say_where(out, &endpoint)?;
    let poller = poller_of(args.projects.as_deref(), &store, &registered)?;
    // The repositories of the Projects, which the configuration of a Role may be read from.
    let files = files_of(poller.as_ref());
    let seconds = args.poll_secs.max(1);
    let polling = async {
        match poller {
            Some(poller) => {
                let mut ticks = tokio::time::interval(std::time::Duration::from_secs(seconds));
                loop {
                    ticks.tick().await;
                    poll_once(&poller).await;
                }
            }
            None => std::future::pending().await,
        }
    };
    let api = match &args.http {
        Some(address) => Some(http(address, &store, &registered, signing, vault, out).await?),
        None => None,
    };
    let http_serving = async {
        match api {
            Some((listener, router)) => drop(axum::serve(listener, router).await),
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = service::serve_with(endpoint.clone(), Arc::clone(&store), registered.clone(), Arc::clone(&files)) => {}
        () = http_serving => {}
        () = polling => {}
        () = sweeping(Arc::clone(&store)) => {}
        () = driving(Arc::clone(&store), &registered, files) => {}
        () = shutdown => {}
    }
    endpoint.close().await;
    // The Postgres client ends its connection by blocking, which a thread that drives tasks must not do.
    tokio::task::spawn_blocking(move || drop(store)).await?;
    Ok(())
}

/// The Outposts that are registered, by the endpoint ids they were named with.
fn registered_outposts(ids: &[String]) -> Result<BTreeSet<EndpointId>> {
    ids.iter()
        .map(|id| {
            id.parse::<EndpointId>()
                .map_err(|error| anyhow::anyhow!("{id}: {error}"))
        })
        .collect()
}

/// The poller of the Projects a file names, none when there is no file.
fn poller_of(
    file: Option<&std::path::Path>,
    store: &Arc<Dynamic>,
    registered: &BTreeSet<EndpointId>,
) -> Result<Option<Arc<poll::Poller<Dynamic>>>> {
    let Some(file) = file else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(file).with_context(|| file.display().to_string())?;
    Ok(Some(Arc::new(
        poll::Poller::new(Arc::clone(store), poll::projects(&text)?)
            .with_outposts(registered.iter().map(ToString::to_string).collect()),
    )))
}

/// How a person signs in to the UI API.
struct SignIn {
    origin: Option<String>,
    forges: Option<Arc<dyn jidoka_auth::ForgeLogin>>,
    passkeys: Option<Arc<dyn jidoka_auth::Passkeys>>,
    admins: Vec<(String, String)>,
}

/// What the command line says of signing in: the origin, the Forges, and the Factory admins by name.
fn sign_in_of(args: &Serve) -> Result<SignIn> {
    let admins = args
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
    let forges = match &args.sign_in {
        Some(file) => {
            anyhow::ensure!(
                args.origin.is_some(),
                "--sign-in needs --origin: it is where the Forges send a person back to"
            );
            let text = std::fs::read_to_string(file).with_context(|| file.display().to_string())?;
            let configs =
                jidoka_auth_forge::from_json(&text, |path| std::fs::read_to_string(path))?;
            Some(Arc::new(jidoka_auth_forge::Forges::new(configs))
                as Arc<dyn jidoka_auth::ForgeLogin>)
        }
        None => None,
    };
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
    outposts: &BTreeSet<EndpointId>,
    signing: SignIn,
    vault: Option<Arc<Vault>>,
    out: &mut (dyn Write + Send),
) -> Result<(tokio::net::TcpListener, axum::Router)> {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("the UI API address {address}"))?;
    writeln!(out, "http address {}", listener.local_addr()?)?;
    // The Events are kept under the id as the link spells it, whatever spelling the command line used.
    let outposts = outposts.iter().map(ToString::to_string).collect();
    let mut api = ui::Ui::new(Arc::clone(store), outposts).signed_in_by(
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
async fn driving(store: Arc<Dynamic>, registered: &BTreeSet<EndpointId>, files: Arc<dyn Files>) {
    let driver = Arc::new(
        Driver::new(store, registered.iter().map(ToString::to_string).collect()).with_files(files),
    );
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        ticks.tick().await;
        drive_once(&driver).await;
    }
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

/// The repositories of the Projects the poller tracks, none when there is no poller.
fn files_of(poller: Option<&Arc<poll::Poller<Dynamic>>>) -> Arc<dyn Files> {
    poller.map_or_else(
        || Arc::new(NoFiles) as Arc<dyn Files>,
        |poller| poller.projects() as Arc<dyn Files>,
    )
}
