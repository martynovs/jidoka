//! Tracking the Forges ([ADR 0008](../../../docs/adr/0008-the-factory-polls-forges-and-takes-no-webhooks.md)): the Factory polls each
//! adopted Project's Forge and registers an issue it has no record of, which goes through a Job in the Triage Role
//! ([work](../../../docs/work.md#from-an-issue-to-jobs)): in one transaction the issue is recorded and a Triage Worker placed for it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, Result, bail};
use jidoka_factory_store::{Failures, Issue, Store, WorkerId};
use jidoka_forge::{Forge, Repo};
use jidoka_forge_forgejo::Forgejo;
use jidoka_forge_github::Github;
use jidoka_forge_gitlab::Gitlab;
use serde::Deserialize;

use crate::clock;
use crate::drive::from_json;
use crate::faults;
use crate::layers::{Files, resolve};
use jidoka_domain::pipeline::State;

/// The Role whose Job chooses the Pipeline of an issue the Factory has no record of.
pub const TRIAGE: &str = "triage";

/// The label the Factory puts on the Forge's issue when its Pipeline has completed.
pub const COMPLETED: &str = "completed";

/// A Project as the configuration names it.
#[derive(Debug, Clone, Deserialize)]
pub struct ProjectConfig {
    /// The Factory's id of the Project.
    pub id: String,
    /// The kind of Forge: `forgejo`, `gitea`, `github` or `gitlab`.
    pub forge: String,
    /// The address of the Forge's API.
    pub url: String,
    /// The repository, `owner/name` (on GitLab the group path may have slashes).
    pub repo: String,
    /// The file that holds the token the Factory works with on this repository.
    pub token_file: PathBuf,
    /// Whether the Factory closes an issue on the Forge when its Pipeline completes; a Project whose Pipelines end with a Step that closes it
    /// says `false`. The issue is labelled either way.
    #[serde(default = "close_by_default")]
    pub close_on_completion: bool,
}

fn close_by_default() -> bool {
    true
}

/// A Project the Factory tracks.
pub struct Project {
    id: String,
    repo: Repo,
    forge: Box<dyn Forge>,
    close_on_completion: bool,
    /// The address of its Forge, which names the Forge in a Failure; the Projects on one Forge share it.
    address: String,
}

impl Project {
    /// A Project tracked through `forge`, whatever it is.
    #[must_use]
    pub fn new(id: &str, repo: Repo, forge: Box<dyn Forge>) -> Self {
        Self {
            id: id.to_owned(),
            repo,
            forge,
            close_on_completion: true,
            address: String::new(),
        }
    }

    /// The Project, on the Forge at `address`.
    #[must_use]
    pub fn at(mut self, address: &str) -> Self {
        address.clone_into(&mut self.address);
        self
    }

    /// What names its Forge in a Failure: its address, or its own id when it has none.
    fn forge_name(&self) -> &str {
        if self.address.is_empty() {
            &self.id
        } else {
            &self.address
        }
    }
}

/// Read the Projects of a configuration, and reach each one's Forge.
///
/// # Errors
/// When the text is not a list of Projects, two Projects share an id or a repository, a Forge kind is unknown, a repository is not `owner/name` or a token file cannot be read.
pub fn projects(config: &str) -> Result<Vec<Project>> {
    let configured: Vec<ProjectConfig> =
        serde_json::from_str(config).context("the projects are a JSON list")?;
    let mut ids = std::collections::BTreeSet::new();
    let mut repos = std::collections::BTreeSet::new();
    for project in &configured {
        if !ids.insert(project.id.as_str()) {
            bail!("{}: two Projects have this id", project.id);
        }
        if !repos.insert((project.url.trim_end_matches('/'), project.repo.as_str())) {
            bail!("{}: this repository is another Project's", project.id);
        }
    }
    configured.iter().map(project).collect()
}

fn project(config: &ProjectConfig) -> Result<Project> {
    let token = std::fs::read_to_string(&config.token_file)
        .with_context(|| config.token_file.display().to_string())?;
    let token = token.trim();
    let forge: Box<dyn Forge> = match config.forge.as_str() {
        "forgejo" | "gitea" => Box::new(Forgejo::new(&config.url, token)),
        "github" => Box::new(Github::new(&config.url, token)),
        "gitlab" => Box::new(Gitlab::new(&config.url, token)),
        other => bail!("{}: not a Forge kind: {other}", config.id),
    };
    let (owner, name) = config
        .repo
        .rsplit_once('/')
        .with_context(|| format!("{}: a repository is owner/name: {}", config.id, config.repo))?;
    Ok(Project {
        id: config.id.clone(),
        repo: Repo {
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        forge,
        close_on_completion: config.close_on_completion,
        address: config.url.trim_end_matches('/').to_owned(),
    })
}

/// What one poll registered.
#[derive(Debug, PartialEq, Eq)]
pub struct Registered {
    /// The Project.
    pub project: String,
    /// The issue's number on its Forge.
    pub number: u64,
    /// The id of the Command that starts its Triage Worker.
    pub command: u64,
}

/// What one poll found wrong: a Forge it could not reach, or a store that failed. A Forge that cannot be reached is a Failure to show,
/// never a reason to stop polling the others.
#[derive(Debug)]
pub struct Trouble {
    /// The Project.
    pub project: String,
    /// What happened.
    pub what: String,
    /// Whether the poll before found the same of this Project, which is not worth saying again.
    pub again: bool,
}

/// The Factory's tracking of its Projects' Forges.
pub struct Poller<S> {
    store: Arc<S>,
    projects: Arc<Projects>,
    outposts: Vec<String>,
    /// What each Project's issues waited for at the last poll that found them waiting.
    waiting: Mutex<BTreeMap<String, String>>,
}

impl<S: Store + Failures> Poller<S> {
    /// A poller of `projects`, registering what it finds in `store`.
    #[must_use]
    pub fn new(store: Arc<S>, projects: Vec<Project>) -> Self {
        Self {
            store,
            projects: Arc::new(Projects(projects)),
            outposts: Vec::new(),
            waiting: Mutex::new(BTreeMap::new()),
        }
    }

    /// The poller, registering an issue only when one of `outposts` says it can run the kind of Agent of the Triage Role of its Project: one
    /// that cannot would be sent a Worker it must refuse. With no Outpost named, every issue is registered.
    #[must_use]
    pub fn with_outposts(mut self, outposts: Vec<String>) -> Self {
        self.outposts = outposts;
        self
    }

    /// Whether the issue `id` is one to register: the Factory has no record of it, and an Outpost could run its Triage Worker. `runs` keeps the
    /// answer of the second for the Project, which the layers decide and not the issue, so that it is asked once.
    fn to_register(&self, id: &str, runs: &mut Option<Result<(), String>>) -> Result<bool, String> {
        if self.store.issue(id).map_err(|e| e.to_string())?.is_some() {
            return Ok(false);
        }
        if !self.outposts.is_empty() {
            runs.get_or_insert_with(|| self.triage_runs(id)).clone()?;
        }
        Ok(true)
    }

    /// Whether an Outpost says it can run the kind of Agent of the Triage Role of the Project of the issue `id`, and why not if none does.
    fn triage_runs(&self, id: &str) -> Result<(), String> {
        let kind = resolve(&*self.store, &*self.projects, id, TRIAGE)
            .map_err(|e| e.to_string())?
            .kind
            .name();
        let mut runnable = false;
        for outpost in &self.outposts {
            let said = self.store.kinds(outpost).map_err(|e| e.to_string())?;
            runnable |= said.iter().any(|said| said == kind);
        }
        if runnable {
            return Ok(());
        }
        Err(format!(
            "no Outpost says it can run {kind}, the kind of Agent of the {TRIAGE} Role: the issue is registered when one does"
        ))
    }

    /// Read each Project's open issues and register those the Factory has no record of. Blocking: the ports are.
    pub fn poll(&self) -> (Vec<Registered>, Vec<Trouble>) {
        let (mut registered, mut troubles) = (Vec::new(), Vec::new());
        for project in &self.projects.0 {
            let issues = match project.forge.open_issues(&project.repo) {
                Ok(issues) => issues,
                Err(error) => {
                    troubles.push(Trouble {
                        project: project.id.clone(),
                        what: error.to_string(),
                        again: false,
                    });
                    troubles.extend(self.forge_down(project, &error));
                    continue;
                }
            };
            troubles.extend(self.forge_up(project));
            // What the layers say of the Triage Role is the Project's, so it is asked once, for the first issue the Factory has no record of.
            let mut runs: Option<Result<(), String>> = None;
            let mut waiting: BTreeMap<String, Vec<u64>> = BTreeMap::new();
            // Number 0 is the Project's own, where its Coordinator works: no issue of a Forge has it.
            for issue in issues.into_iter().filter(|issue| issue.number != 0) {
                let id = format!("{}#{}", project.id, issue.number);
                match self.to_register(&id, &mut runs) {
                    Ok(true) => {}
                    Ok(false) => {
                        troubles.extend(self.finish(project, &issue, &id));
                        continue;
                    }
                    Err(why) => {
                        waiting.entry(why).or_default().push(issue.number);
                        continue;
                    }
                }
                let first = Issue {
                    project: project.id.clone(),
                    number: issue.number,
                    title: issue.title,
                };
                let worker = WorkerId(format!("{TRIAGE}-{}-{}", project.id, issue.number));
                match self
                    .store
                    .adopt_issue(&first, TRIAGE, worker, clock::now_ms())
                {
                    Ok(Some(command)) => registered.push(Registered {
                        project: project.id.clone(),
                        number: issue.number,
                        command: command.0,
                    }),
                    Ok(None) => {}
                    Err(error) => troubles.push(Trouble {
                        project: project.id.clone(),
                        what: format!("issue {}: {error}", issue.number),
                        again: false,
                    }),
                }
            }
            troubles.extend(self.waiting(&project.id, waiting));
        }
        (registered, troubles)
    }

    /// An issue of the Forge that the Factory has a record of, and whose Pipeline has completed, is labelled so and, unless its Project says otherwise, closed there: the Forge's own
    /// state follows the Factory's, so that what failed to be written is written at the next poll, which lists the issue while it is open.
    fn finish(&self, project: &Project, issue: &jidoka_forge::Issue, id: &str) -> Option<Trouble> {
        let trouble = |what: String| Trouble {
            project: project.id.clone(),
            what: format!("issue {}: {what}", issue.number),
            again: false,
        };
        let row = match self.store.course(id) {
            Ok(Some(row)) => row,
            Ok(None) => return None,
            Err(error) => return Some(trouble(error.to_string())),
        };
        if from_json(&row.state).map_or(true, |course| *course.state() != State::Completed) {
            return None;
        }
        let mut labels = issue.labels.clone();
        if !labels.iter().any(|label| label == COMPLETED) {
            labels.push(COMPLETED.to_owned());
            if let Err(error) = project
                .forge
                .set_labels(&project.repo, issue.number, &labels)
            {
                return Some(trouble(format!(
                    "its Pipeline completed, and it cannot be labelled: {error}"
                )));
            }
        }
        if !project.close_on_completion {
            return None;
        }
        if let Err(error) = project.forge.close(&project.repo, issue.number) {
            return Some(trouble(format!(
                "its Pipeline completed, and it cannot be closed: {error}"
            )));
        }
        tracing::info!(project = %project.id, issue = issue.number, "an issue whose Pipeline completed was closed");
        None
    }

    /// The Projects on the same Forge as `project`, itself included.
    fn on_the_forge_of(&self, project: &Project) -> Vec<String> {
        self.projects
            .0
            .iter()
            .filter(|other| other.forge_name() == project.forge_name())
            .map(|other| other.id.clone())
            .collect()
    }

    /// The Forge of a Project could not be polled: a Failure, told to the Projects it concerns. Not being able to say so is a Trouble.
    fn forge_down(&self, project: &Project, error: &jidoka_forge::Error) -> Option<Trouble> {
        let unreachable = matches!(error, jidoka_forge::Error::Unreachable(_));
        let kept = if unreachable {
            Ok(())
        } else {
            // It answered, so it can be reached.
            faults::forge_answered(&*self.store, project.forge_name())
        }
        .and_then(|()| {
            faults::forge_down(
                &*self.store,
                project.forge_name(),
                &project.id,
                &self.on_the_forge_of(project),
                unreachable,
                &error.to_string(),
            )
        });
        kept.err().map(|failed| Trouble {
            project: project.id.clone(),
            what: format!("the Failure of its Forge could not be kept: {failed}"),
            again: false,
        })
    }

    /// The Forge of a Project was polled: it can be reached and it accepted the Project, so what the Factory kept of that is over.
    fn forge_up(&self, project: &Project) -> Option<Trouble> {
        faults::forge_answered(&*self.store, project.forge_name())
            .and_then(|()| faults::forge_accepted(&*self.store, project.forge_name(), &project.id))
            .err()
            .map(|failed| Trouble {
                project: project.id.clone(),
                what: format!("the Failure of its Forge could not be resolved: {failed}"),
                again: false,
            })
    }

    /// One Trouble for the issues of a Project that wait for the same reason, which it says as often as it is new.
    fn waiting(&self, project: &str, waiting: BTreeMap<String, Vec<u64>>) -> Vec<Trouble> {
        let troubles: Vec<Trouble> = waiting
            .into_iter()
            .map(|(why, numbers)| Trouble {
                project: project.to_owned(),
                what: format!("issues {numbers:?}: {why}"),
                again: false,
            })
            .collect();
        let said = troubles
            .iter()
            .map(|trouble| trouble.what.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        let mut before = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let again = before.get(project) == Some(&said);
        if said.is_empty() {
            before.remove(project);
        } else {
            before.insert(project.to_owned(), said);
        }
        troubles
            .into_iter()
            .map(|trouble| Trouble { again, ..trouble })
            .collect()
    }
}

impl std::fmt::Debug for Project {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Project")
            .field("id", &self.id)
            .field("repo", &format!("{}/{}", self.repo.owner, self.repo.name))
            .finish_non_exhaustive()
    }
}

/// The Projects the Factory tracks, shared by what polls their Forges and what reads their repositories.
pub struct Projects(Vec<Project>);

impl Files for Projects {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        let Some(found) = self.0.iter().find(|candidate| candidate.id == project) else {
            return Ok(None);
        };
        match found.forge.read_file(&found.repo, path) {
            Ok(text) => Ok(text),
            // The Forge cannot be reached: what the file says is not known, and the caller waits for it.
            Err(jidoka_forge::Error::Unreachable(why)) => Err(why),
            // It answered, and not with a file that can be read (it refuses the token, or the file is no text): that is no file, said so in the log.
            Err(error) => {
                tracing::warn!(project, path, %error, "a file of the repository cannot be read");
                Ok(None)
            }
        }
    }
}

impl<S> Poller<S> {
    /// The Projects it polls, to read their repositories with.
    #[must_use]
    pub fn projects(&self) -> Arc<Projects> {
        Arc::clone(&self.projects)
    }
}
