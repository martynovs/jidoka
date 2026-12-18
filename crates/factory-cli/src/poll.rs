//! Tracking the Forges ([ADR 0008](../../../docs/adr/0008-the-factory-polls-forges-and-takes-no-webhooks.md)): the Factory polls each
//! adopted Project's Forge and registers an issue it has no record of, which goes through a Job in the Triage Role
//! ([work](../../../docs/work.md#from-an-issue-to-jobs)): in one transaction the issue is recorded and a Triage Worker placed for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use jidoka_domain::checks::{Seen, Verdict, judge};
use jidoka_factory_store::{
    Failures, Fleet, Issue, Messages, ProjectRow, Registry, Store, WorkerId, project_token,
};
use jidoka_forge::{Forge, Repo};
use jidoka_forge_forgejo::Forgejo;
use jidoka_forge_github::Github;
use jidoka_forge_gitlab::Gitlab;
use jidoka_secrets::Vault;

use crate::clock;
use crate::faults;
use crate::layers::{Files, resolve};
use crate::outposts::Outposts;
use jidoka_domain::pipeline::State;

/// The Role whose Job chooses the Pipeline of an issue the Factory has no record of.
pub const TRIAGE: &str = "triage";

/// The label the Factory puts on the Forge's issue when its Pipeline has completed.
pub const COMPLETED: &str = "completed";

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

/// The Project a row says, reached through its Forge with `token`.
///
/// # Errors
/// What is wrong with the row: a Forge of a kind that is not known, or a repository that is not `owner/name`.
pub fn connect(row: &ProjectRow, token: &str) -> Result<Project, String> {
    let forge: Box<dyn Forge> = match row.forge.as_str() {
        "forgejo" | "gitea" => Box::new(Forgejo::new(&row.url, token)),
        "github" => Box::new(Github::new(&row.url, token)),
        "gitlab" => Box::new(Gitlab::new(&row.url, token)),
        other => return Err(format!("not a Forge kind: {other}")),
    };
    let (owner, name) = row
        .repo
        .rsplit_once('/')
        .ok_or_else(|| format!("a repository is owner/name: {}", row.repo))?;
    Ok(Project {
        id: row.id.clone(),
        repo: Repo {
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        forge,
        close_on_completion: row.close_on_completion,
        address: row.url.trim_end_matches('/').to_owned(),
    })
}

/// The Projects the Factory tracks, as they are now.
pub trait Tracked: Send + Sync {
    /// Every Project that can be reached through its Forge, and a Trouble for each that cannot.
    fn projects(&self) -> (Vec<Arc<Project>>, Vec<Trouble>);

    /// The Project with an id, if it is tracked and can be reached.
    fn project(&self, id: &str) -> Option<Arc<Project>>;
}

/// A fixed list of Projects.
struct Fixed(Vec<Arc<Project>>);

impl Tracked for Fixed {
    fn projects(&self) -> (Vec<Arc<Project>>, Vec<Trouble>) {
        (self.0.clone(), Vec::new())
    }

    fn project(&self, id: &str) -> Option<Arc<Project>> {
        self.0.iter().find(|project| project.id == id).cloned()
    }
}

/// The Projects the store says the Factory tracks, each reached with its token as `vault` opens it: read again at every call, so that a
/// Project a Factory admin sets or removes is tracked or not at the next one.
#[must_use]
pub fn tracking<S: Registry + 'static>(
    store: Arc<S>,
    vault: Option<Arc<Vault>>,
) -> Arc<dyn Tracked> {
    Arc::new(Rows {
        store,
        vault,
        cached: Mutex::new(BTreeMap::new()),
    })
}

struct CachedProject {
    row: ProjectRow,
    sealed: jidoka_secrets::Sealed,
    project: Arc<Project>,
}

struct Rows<S> {
    store: Arc<S>,
    vault: Option<Arc<Vault>>,
    /// Kept per Project while its row and sealed token are unchanged so adapter state (such as GitHub's `ETag` cache) survives across polls.
    cached: Mutex<BTreeMap<String, CachedProject>>,
}

impl<S: Registry> Rows<S> {
    /// The Project a row says, or what is wrong with its token or its Forge.
    fn reach(&self, row: &ProjectRow) -> Result<Arc<Project>, String> {
        let name = project_token(&row.id);
        let sealed = self
            .store
            .secret(&name)
            .map_err(|error| error.to_string())?
            .ok_or("it has no token")?;
        {
            let guard = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = guard.get(&row.id)
                && entry.row == *row
                && entry.sealed == sealed
            {
                return Ok(Arc::clone(&entry.project));
            }
        }
        let vault = self
            .vault
            .as_ref()
            .ok_or("the Factory has no secret seed to open its token with")?;
        let token = vault
            .open(&name, &sealed)
            .map_err(|error| format!("its token does not open: {error}"))?;
        let project = Arc::new(connect(row, token.expose())?);
        let mut guard = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(
            row.id.clone(),
            CachedProject {
                row: row.clone(),
                sealed,
                project: Arc::clone(&project),
            },
        );
        Ok(project)
    }
}

impl<S: Registry> Tracked for Rows<S> {
    fn projects(&self) -> (Vec<Arc<Project>>, Vec<Trouble>) {
        let rows = match self.store.projects() {
            Ok(rows) => rows,
            Err(error) => {
                let trouble = Trouble {
                    project: String::new(),
                    what: format!("the Projects could not be read: {error}"),
                    again: false,
                };
                return (Vec::new(), vec![trouble]);
            }
        };
        let (mut reached, mut troubles) = (Vec::new(), Vec::new());
        let mut active = BTreeSet::new();
        for row in &rows {
            match self.reach(row) {
                Ok(project) => {
                    active.insert(row.id.clone());
                    reached.push(project);
                }
                Err(what) => troubles.push(Trouble {
                    project: row.id.clone(),
                    what,
                    again: false,
                }),
            }
        }
        self.cached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id, _| active.contains(id));
        (reached, troubles)
    }

    fn project(&self, id: &str) -> Option<Arc<Project>> {
        let row = self
            .store
            .projects()
            .ok()?
            .into_iter()
            .find(|row| row.id == id)?;
        match self.reach(&row) {
            Ok(project) => Some(project),
            Err(why) => {
                tracing::warn!(project = id, %why, "a Project cannot be reached");
                None
            }
        }
    }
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

/// What the Factory has said of the checks on the heads of a Project.
#[derive(Default)]
struct Said {
    failed: Seen,
    awaiting: Seen,
}

/// What the checks on a head say, and which of the checks it names were found for the first time.
#[derive(Debug, PartialEq, Eq)]
pub struct Checked {
    /// The verdict on the required checks.
    pub verdict: Verdict,
    /// The checks of a `Failed` or `AwaitingApproval` verdict that no earlier look at this head found: the ones to bounce for or to say.
    pub fresh: BTreeSet<String>,
}

/// The Factory's tracking of its Projects' Forges.
pub struct Poller<S> {
    store: Arc<S>,
    projects: Arc<Projects>,
    outposts: Outposts,
    /// What each Project's issues waited for at the last poll that found them waiting.
    waiting: Mutex<BTreeMap<String, String>>,
    said: Mutex<BTreeMap<String, Said>>,
}

impl<S: Store + Failures + Fleet> Poller<S> {
    /// A poller of `projects`, registering what it finds in `store`.
    #[must_use]
    pub fn new(store: Arc<S>, projects: Vec<Project>) -> Self {
        Self::with_tracked(
            store,
            Arc::new(Fixed(projects.into_iter().map(Arc::new).collect())),
        )
    }

    /// A poller of the Projects that the store says the Factory tracks, read again at every poll, each reached with its token as `vault`
    /// opens it.
    #[must_use]
    pub fn from_store(store: Arc<S>, vault: Option<Arc<Vault>>) -> Self
    where
        S: Registry + 'static,
    {
        let tracked = tracking(Arc::clone(&store), vault);
        Self::with_tracked(store, tracked)
    }

    fn with_tracked(store: Arc<S>, tracked: Arc<dyn Tracked>) -> Self {
        Self {
            store,
            projects: Arc::new(Projects(tracked)),
            outposts: Outposts::default(),
            waiting: Mutex::new(BTreeMap::new()),
            said: Mutex::new(BTreeMap::new()),
        }
    }

    /// The poller, registering an issue only when one of `outposts` says it can run the kind of Agent of the Triage Role of its Project: one
    /// that cannot would be sent a Worker it must refuse. With no Outpost named, every issue is registered.
    #[must_use]
    pub fn with_outposts(mut self, outposts: Vec<String>) -> Self {
        self.outposts = Outposts::fixed(outposts);
        self
    }

    /// The poller, registering an issue only when one of the Outposts that are registered, as that copy keeps them, can run it.
    #[must_use]
    pub fn registered_by(mut self, outposts: Outposts) -> Self {
        self.outposts = outposts;
        self
    }

    /// Whether the issue `id` is one to register: the Factory has no record of it, and an Outpost could run its Triage Worker. `runs` keeps the
    /// answer of the second for the Project, which the layers decide and not the issue, so that it is asked once.
    fn to_register(&self, id: &str, runs: &mut Option<Result<(), String>>) -> Result<bool, String> {
        if self.store.issue(id).map_err(|e| e.to_string())?.is_some() {
            return Ok(false);
        }
        if !self.outposts.ids().is_empty() {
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
        for outpost in &self.outposts.ids() {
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

    /// Bind the Triage Worker of the issue `id` to the Host that takes new work of its Role: the first Host, by Outpost and name, of the
    /// Outposts that say Hosts. With no Outpost that says Hosts the Worker is bound to none, and any Outpost may read its Command; when some do
    /// and none has room, why not.
    fn route(&self, worker: &WorkerId, id: &str) -> Result<(), String> {
        // What the Outposts say is the store's; the Role's threshold is the layers', which may ask the Forge, so only when there are Hosts.
        let mut hosted = Vec::new();
        for outpost in self.outposts.ids() {
            if let Some(hosts) = crate::hosts::restore(&*self.store, &*self.projects, &outpost)
                .map_err(|e| e.to_string())?
            {
                hosted.push((outpost, hosts));
            }
        }
        if hosted.is_empty() {
            return Ok(());
        }
        let fast = resolve(&*self.store, &*self.projects, id, TRIAGE)
            .map_err(|e| e.to_string())?
            .fast_after;
        for (outpost, hosts) in &hosted {
            if let Some(host) = hosts.place(fast, clock::now_ms()) {
                return self
                    .store
                    .bind(worker, outpost, &host)
                    .map_err(|e| e.to_string());
            }
        }
        Err(format!(
            "no Host of the Outposts takes new work of the {TRIAGE} Role: the issue is registered when one does"
        ))
    }

    /// Read each Project's open issues and register those the Factory has no record of. Blocking: the ports are.
    pub fn poll(&self) -> (Vec<Registered>, Vec<Trouble>) {
        let (tracked, mut troubles) = self.projects.0.projects();
        let mut registered = Vec::new();
        for project in &tracked {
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
                if let Err(why) = self.route(&worker, &id) {
                    waiting.entry(why).or_default().push(issue.number);
                    continue;
                }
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
        if row.state != State::Completed {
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
            .projects()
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
pub struct Projects(Arc<dyn Tracked>);

impl Files for Projects {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        let Some(found) = self.0.project(project) else {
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

impl<S: Store + Messages> Poller<S> {
    /// Read the Forge's checks on `head`, the commit at the tip of an issue's branch, and judge the `required` ones by their newest runs. A
    /// check that waits for a person to approve it is said once per `(head, check)`: a `checks_awaiting_approval` Event and a Handoff to the
    /// Project's human Inbox. What was not said, because the Forge or the store failed, is said at the next look.
    ///
    /// # Errors
    /// What went wrong: the Project is not tracked, its Forge cannot be read for checks, or the store failed.
    pub fn judge_checks(
        &self,
        project: &str,
        head: &str,
        required: &BTreeSet<String>,
    ) -> Result<Checked, String> {
        let tracked = self
            .projects
            .0
            .project(project)
            .ok_or_else(|| format!("{project} is not a Project that can be reached"))?;
        let runs = tracked
            .forge
            .check_runs(&tracked.repo, head)
            .map_err(|error| error.to_string())?;
        let verdict = judge(&runs, required);
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        let said = said.entry(project.to_owned()).or_default();
        let (failed, awaiting) = match &verdict {
            Verdict::Failed(names) => (names.clone(), BTreeSet::new()),
            Verdict::AwaitingApproval(names) => (BTreeSet::new(), names.clone()),
            Verdict::Passed | Verdict::Pending(_) => (BTreeSet::new(), BTreeSet::new()),
        };
        let fresh_failed = said.failed.fresh(head, &failed);
        let fresh_awaiting = said.awaiting.fresh(head, &awaiting);
        if !fresh_awaiting.is_empty() {
            let at = clock::now_ms();
            let checks: Vec<&str> = fresh_awaiting.iter().map(String::as_str).collect();
            let body = serde_json::json!({"project": project, "head": head, "checks": checks});
            self.store
                .record_change("checks_awaiting_approval", &body.to_string(), at)
                .map_err(|error| error.to_string())?;
            self.store
                .send_handoff(
                    project,
                    &format!(
                        "The checks {} on {head} wait for a maintainer to approve them on the Forge: they are neither passed nor failed.",
                        checks.join(", ")
                    ),
                    at,
                )
                .map_err(|error| error.to_string())?;
        }
        said.failed.keep(head, failed);
        said.awaiting.keep(head, awaiting);
        Ok(Checked {
            verdict,
            fresh: fresh_failed.into_iter().chain(fresh_awaiting).collect(),
        })
    }
}

impl<S> Poller<S> {
    /// The Projects it polls, to read their repositories with.
    #[must_use]
    pub fn projects(&self) -> Arc<Projects> {
        Arc::clone(&self.projects)
    }
}
