//! The configuration of the Roles and the Pipelines that is kept in the Factory's database, set from the command line until the UI does it: the global default
//! and each Project's own override ([layers](crate::layers)).

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use jidoka_domain::agent::AgentKind;
use jidoka_factory_store::{GLOBAL, RoleSetting, Store, project_scope};

use crate::engine;

/// The Role and the layer a setting is for.
#[derive(Debug, Args)]
pub struct RoleTarget {
    /// The Factory's database, a SQLite file; or name `--postgres`.
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// A Postgres database to use instead, by URL.
    #[arg(long)]
    pub postgres: Option<String>,
    /// The name of the Role.
    #[arg(long)]
    pub role: String,
    /// The Project whose own override this is; none means the global default.
    #[arg(long)]
    pub project: Option<String>,
}

/// What a layer says of a Role.
#[derive(Debug, Args)]
pub struct SetRole {
    /// The Role and the layer.
    #[command(flatten)]
    pub target: RoleTarget,
    /// The section of the Brief that says what the Role does.
    #[arg(long, conflicts_with = "section_file")]
    pub section: Option<String>,
    /// A file that holds that section.
    #[arg(long)]
    pub section_file: Option<PathBuf>,
    /// The kind of Agent its Workers are: `claude-code`, `codex` or `pi`.
    #[arg(long)]
    pub kind: Option<String>,
}

/// What a person says to the Factory's database: the configuration of Roles and Pipelines, and the decision on an optional Step.
#[derive(Debug, Subcommand)]
pub enum Configure {
    /// Say what the global default or a Project's override is for a Role: the section of its Brief and the kind of its Agent.
    SetRole(SetRole),
    /// Make the global default or a Project's override say nothing of a Role.
    ClearRole(RoleTarget),
    /// Make the global default or a Project's override hold a Pipeline of a name, from a file.
    SetPipeline(SetPipeline),
    /// Make the global default or a Project's override hold no Pipeline of a name.
    ClearPipeline(PipelineTarget),
    /// Decide the optional Step that the Course of an issue waits at: run it, or go past it.
    Decide(Decide),
}

/// Say it.
///
/// # Errors
/// What the command refuses, or the store.
pub async fn configure(command: Configure, out: &mut (dyn Write + Send)) -> Result<()> {
    match command {
        Configure::SetRole(args) => set(args, out).await,
        Configure::ClearRole(target) => clear(target, out).await,
        Configure::SetPipeline(args) => set_pipeline(args, out).await,
        Configure::ClearPipeline(target) => clear_pipeline(target, out).await,
        Configure::Decide(args) => decide(args, out).await,
    }
}

fn scope_of(target: &RoleTarget) -> String {
    target
        .project
        .as_deref()
        .map_or_else(|| GLOBAL.to_owned(), project_scope)
}

/// Say of a Role what the layer says now, replacing what it said.
///
/// # Errors
/// When nothing is said, the kind is not one the Factory knows, a file cannot be read or the store fails.
pub async fn set(args: SetRole, out: &mut (dyn Write + Send)) -> Result<()> {
    if let Some(kind) = &args.kind
        && AgentKind::from_name(kind).is_none()
    {
        let known: Vec<&str> = AgentKind::ALL.iter().map(|kind| kind.name()).collect();
        bail!("{kind:?} is not a kind of Agent: {}", known.join(", "));
    }
    let section = match (&args.section, &args.section_file) {
        (Some(text), _) => Some(text.clone()),
        (None, Some(file)) => {
            Some(std::fs::read_to_string(file).with_context(|| file.display().to_string())?)
        }
        (None, None) => None,
    };
    let section = section.filter(|text| !text.trim().is_empty());
    if section.is_none() && args.kind.is_none() {
        bail!("say a --section, a --section-file or a --kind");
    }
    let setting = RoleSetting {
        section,
        kind: args.kind.clone(),
    };
    write(&args.target, &setting).await?;
    writeln!(
        out,
        "{} set in {}",
        args.target.role,
        scope_of(&args.target)
    )?;
    Ok(())
}

/// Make the layer say nothing of a Role.
///
/// # Errors
/// When the store fails.
pub async fn clear(target: RoleTarget, out: &mut (dyn Write + Send)) -> Result<()> {
    write(&target, &RoleSetting::default()).await?;
    writeln!(out, "{} cleared in {}", target.role, scope_of(&target))?;
    Ok(())
}

/// Write a setting on a thread of its own: the Postgres client runs a runtime of its own, which cannot start inside this one.
async fn write(target: &RoleTarget, setting: &RoleSetting) -> Result<()> {
    let (db, postgres) = (target.db.clone(), target.postgres.clone());
    let (scope, role, setting) = (scope_of(target), target.role.clone(), setting.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let store = engine::open(db.as_deref(), postgres.as_deref())?;
        Ok(store.set_role_setting(&scope, &role, &setting)?)
    })
    .await?
}

/// The Pipeline and the layer a Pipeline is for.
#[derive(Debug, Args)]
pub struct PipelineTarget {
    /// The Factory's database, a SQLite file; or name `--postgres`.
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// A Postgres database to use instead, by URL.
    #[arg(long)]
    pub postgres: Option<String>,
    /// The name of the Pipeline: the name Triage's done gives to choose it.
    #[arg(long)]
    pub name: String,
    /// The Project whose own override this is; none means the global default.
    #[arg(long)]
    pub project: Option<String>,
}

/// A Pipeline a layer holds.
#[derive(Debug, Args)]
pub struct SetPipeline {
    /// The Pipeline and the layer.
    #[command(flatten)]
    pub target: PipelineTarget,
    /// The file that holds the Pipeline, as JSON: `{"steps": [{"name", "role", "optional", "routes": {"<outcome>": "<step>" | null}}]}`.
    #[arg(long)]
    pub file: PathBuf,
}

fn pipeline_scope(target: &PipelineTarget) -> String {
    target
        .project
        .as_deref()
        .map_or_else(|| GLOBAL.to_owned(), project_scope)
}

/// Make the layer hold a Pipeline of a name, as the file says it, replacing what it held.
///
/// # Errors
/// When the file cannot be read or does not describe a Pipeline (steps that cannot all be reached, a Step with no way out, a route to a Step
/// that is not there), or the store fails.
pub async fn set_pipeline(args: SetPipeline, out: &mut (dyn Write + Send)) -> Result<()> {
    let text =
        std::fs::read_to_string(&args.file).with_context(|| args.file.display().to_string())?;
    let pipeline = crate::pipelines::parse(&text)
        .map_err(|why| anyhow::anyhow!("{}: {why}", args.file.display()))?;
    // What is held is the Pipeline as it is checked and written back, not the file's own spelling.
    write_pipeline(&args.target, Some(crate::pipelines::body(&pipeline))).await?;
    writeln!(
        out,
        "{} set in {}",
        args.target.name,
        pipeline_scope(&args.target)
    )?;
    Ok(())
}

/// Make the layer hold no Pipeline of a name.
///
/// # Errors
/// When the store fails.
pub async fn clear_pipeline(target: PipelineTarget, out: &mut (dyn Write + Send)) -> Result<()> {
    write_pipeline(&target, None).await?;
    let (name, scope) = (&target.name, pipeline_scope(&target));
    writeln!(out, "{name} cleared in {scope}")?;
    Ok(())
}

async fn write_pipeline(target: &PipelineTarget, body: Option<String>) -> Result<()> {
    let (db, postgres) = (target.db.clone(), target.postgres.clone());
    let (scope, name) = (pipeline_scope(target), target.name.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let store = engine::open(db.as_deref(), postgres.as_deref())?;
        Ok(store.set_pipeline(&scope, &name, body.as_deref())?)
    })
    .await?
}

/// A decision on the optional Step that the Course of an issue waits at.
#[derive(Debug, Args)]
pub struct Decide {
    /// The Factory's database, a SQLite file; or name `--postgres`.
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// A Postgres database to use instead, by URL.
    #[arg(long)]
    pub postgres: Option<String>,
    /// The Factory's id of the issue, such as `widgets#12`.
    #[arg(long)]
    pub issue: String,
    /// Run the Step.
    #[arg(long, conflicts_with = "skip", required_unless_present = "skip")]
    pub run: bool,
    /// Go past the Step: it is not run.
    #[arg(long)]
    pub skip: bool,
}

/// Decide the optional Step the Course of an issue waits at: it runs, and its Worker is placed, or it does not.
///
/// # Errors
/// When the issue has no Course, its Course waits for no decision, or the store fails.
pub async fn decide(args: Decide, out: &mut (dyn Write + Send)) -> Result<()> {
    let (db, postgres) = (args.db.clone(), args.postgres.clone());
    let (issue, run) = (args.issue.clone(), args.run);
    tokio::task::spawn_blocking(move || -> Result<()> {
        let store = engine::open(db.as_deref(), postgres.as_deref())?;
        crate::drive::decide(&store, &issue, run).map_err(anyhow::Error::msg)
    })
    .await??;
    writeln!(
        out,
        "{} {}",
        args.issue,
        if args.run {
            "runs the Step"
        } else {
            "goes past the Step"
        }
    )?;
    Ok(())
}
