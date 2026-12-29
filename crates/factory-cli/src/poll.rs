//! Tracking the Forges ([ADR 0008](../../../docs/adr/0008-the-factory-polls-forges-and-takes-no-webhooks.md)): the Factory polls each
//! adopted Project's Forge and registers an issue it has no record of, which goes through a Job in the Triage Role
//! ([work](../../../docs/work.md#from-an-issue-to-jobs)): in one transaction the issue is recorded and a Triage Worker placed for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use jidoka_factory_store::{
    CommandId, Error as StoreError, Failures, Findings, Fleet, HostPlacement, Intents, Issue, Key,
    Merges, Messages, People, ProjectRow, Quotas, Registry, Store, WorkerId, project_token,
};
use jidoka_forge::{Forge, Repo};
use jidoka_forge_forgejo::Forgejo;
use jidoka_forge_github::Github;
use jidoka_forge_gitlab::Gitlab;
use jidoka_secrets::Vault;

use crate::clock;
use crate::faults;
use crate::hosts::{self, Selection};
use crate::layers::{Files, resolve};
use crate::outposts::Outposts;
pub(crate) mod forge_keys;
mod inputs;
mod landing;

/// The Role whose Job chooses the Pipeline of an issue the Factory has no record of.
pub const TRIAGE: &str = "triage";

/// The label the Factory puts on the Forge's issue when its Pipeline has completed.
pub const COMPLETED: &str = "completed";

/// A Project the Factory tracks.
pub struct Project {
    id: String,
    kind: String,
    repo: Repo,
    forge: Box<dyn Forge>,
    close_on_completion: bool,
    /// The address of its Forge, which names the Forge in a Failure; the Projects on one Forge share it.
    address: String,
}

impl Project {
    /// A Project tracked through `forge` of the configured kind.
    #[must_use]
    pub fn new(id: &str, kind: &str, repo: Repo, forge: Box<dyn Forge>) -> Self {
        Self {
            id: id.to_owned(),
            kind: kind.to_owned(),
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
    let mut project = Project::new(
        &row.id,
        &row.forge,
        Repo {
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        forge,
    )
    .at(row.url.trim_end_matches('/'));
    project.close_on_completion = row.close_on_completion;
    Ok(project)
}

/// A Trouble from finding or connecting to a tracked Project.
pub struct TrackingTrouble {
    /// Why the Project or the Project list could not be reached.
    pub trouble: Trouble,
    /// The Forge of a Project that could not be reached.
    pub forge: Option<String>,
}

/// The Projects the Factory tracks, as they are now.
pub trait Tracked: Send + Sync {
    /// Every Project that can be reached through its Forge, and a Trouble for each that cannot.
    fn projects(&self) -> (Vec<Arc<Project>>, Vec<TrackingTrouble>);

    /// The Project with an id, if it is tracked and can be reached.
    fn project(&self, id: &str) -> Option<Arc<Project>>;
}

/// A fixed list of Projects.
struct Fixed(Vec<Arc<Project>>);

impl Tracked for Fixed {
    fn projects(&self) -> (Vec<Arc<Project>>, Vec<TrackingTrouble>) {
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
    fn projects(&self) -> (Vec<Arc<Project>>, Vec<TrackingTrouble>) {
        let rows = match self.store.projects() {
            Ok(rows) => rows,
            Err(error) => {
                let trouble = Trouble {
                    project: String::new(),
                    what: format!("the Projects could not be read: {error}"),
                    again: false,
                };
                return (
                    Vec::new(),
                    vec![TrackingTrouble {
                        trouble,
                        forge: None,
                    }],
                );
            }
        };
        let (mut reached, mut troubles) = (Vec::new(), Vec::new());
        let mut active = BTreeSet::new();
        for row in rows {
            match self.reach(&row) {
                Ok(project) => {
                    active.insert(row.id);
                    reached.push(project);
                }
                Err(what) => {
                    let address = row.url.trim_end_matches('/');
                    let forge = if address.is_empty() { &row.id } else { address }.to_owned();
                    troubles.push(TrackingTrouble {
                        trouble: Trouble {
                            project: row.id,
                            what,
                            again: false,
                        },
                        forge: Some(forge),
                    });
                }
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

enum Registration {
    Recorded(Option<CommandId>),
    Wait(String),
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
    outposts: Outposts,
    require_host: bool,
    /// What each Project's issues waited for at the last poll that found them waiting.
    waiting: Mutex<BTreeMap<String, String>>,
    poll_lock: Mutex<()>,
    wrq: Arc<dyn crate::wrq::WrqClient>,
}

impl<
    S: Store + Failures + Fleet + Intents + Findings + Messages + Merges + People + Quotas + Registry,
> Poller<S>
{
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
            require_host: false,
            waiting: Mutex::new(BTreeMap::new()),
            poll_lock: Mutex::new(()),
            wrq: Arc::new(crate::wrq::NoWrq),
        }
    }

    /// Use the Factory's `wrq` connection to recheck Evidence before merging.
    #[must_use]
    pub fn with_wrq(mut self, wrq: Arc<dyn crate::wrq::WrqClient>) -> Self {
        self.wrq = wrq;
        self
    }

    /// The poller, registering an issue only when one of `outposts` says it can run the kind of Agent of the Triage Role of its Project: one
    /// that cannot would be sent a Worker it must refuse. With no Outpost named, every issue is registered.
    #[must_use]
    pub fn with_outposts(mut self, outposts: Vec<String>) -> Self {
        self.outposts = Outposts::fixed(outposts);
        self
    }

    /// Register an issue only when its Triage Worker can be placed on a Host of a registered Outpost.
    #[must_use]
    pub fn registered_by(mut self, outposts: Outposts) -> Self {
        self.outposts = outposts;
        self.require_host = true;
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

    fn triage_outposts(&self, id: &str, now: i64) -> Result<Vec<String>, StoreError> {
        let outposts = self.outposts.ids();
        if self.require_host {
            hosts::routed(
                &*self.store,
                &self.store.directory(&[])?,
                &outposts,
                id,
                now,
            )
        } else {
            Ok(outposts)
        }
    }

    fn triage_runs(&self, id: &str) -> Result<(), String> {
        let role = resolve(&*self.store, &*self.projects, id, TRIAGE).map_err(|e| e.to_string())?;
        let outposts = self
            .triage_outposts(id, clock::now_ms())
            .map_err(|e| e.to_string())?;
        let Some((kind, failure)) =
            hosts::missing(&*self.store, &outposts, &role).map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let kind = kind.name();
        if let Some(id) = failure {
            return Err(format!(
                "waiting for {kind} for the {TRIAGE} Role: provisioning Failure {}",
                id.0
            ));
        }
        Err(format!(
            "no Outpost says it can run {kind}, the kind of Agent of the {TRIAGE} Role: the issue is registered when one does"
        ))
    }

    fn register(
        &self,
        issue: &Issue,
        worker: WorkerId,
        id: &str,
    ) -> Result<Registration, StoreError> {
        let now = clock::now_ms();
        let outposts = self.triage_outposts(id, now)?;
        if outposts.is_empty() {
            return if self.require_host {
                Err(StoreError::NoHost)
            } else {
                self.store
                    .adopt_issue(issue, TRIAGE, worker, now)
                    .map(Registration::Recorded)
            };
        }
        let key = Key {
            issue: id.to_owned(),
            role: TRIAGE.to_owned(),
        };
        let role = resolve(&*self.store, &*self.projects, id, TRIAGE)?;
        let target = match hosts::select(&*self.store, &outposts, &key, role, None, now)? {
            Selection::Place(target) => target,
            Selection::Wait(jidoka_domain::strategy::WaitReason::QuotaExhausted {
                earliest_reset_ms,
            }) => {
                return Ok(Registration::Wait(hosts::quota_wait(
                    TRIAGE,
                    earliest_reset_ms,
                )));
            }
            Selection::Wait(_) => return Err(StoreError::NoHost),
        };
        let Some(host) = target.host.as_deref() else {
            return if self.require_host {
                Err(StoreError::NoHost)
            } else {
                self.store
                    .adopt_issue(issue, TRIAGE, worker, now)
                    .map(Registration::Recorded)
            };
        };
        self.store
            .adopt_placed_issue(
                issue,
                TRIAGE,
                &worker,
                HostPlacement {
                    outpost: &target.outpost,
                    host,
                    kind: target.kind,
                    fast_after: target.fast_after,
                },
                now,
            )
            .map(Registration::Recorded)
    }

    fn no_triage_host(&self) -> Result<String, StoreError> {
        let pressured = crate::hosts::pressured_names(&*self.store, &self.outposts.ids())?;
        let absent = format!("no Host of the Outposts takes new work of the {TRIAGE} Role");
        Ok(if pressured.is_empty() {
            absent
        } else {
            format!(
                "host_pressured: {absent} (pressured: {})",
                pressured.join(", ")
            )
        })
    }

    /// Read each Project's open issues and register those the Factory has no record of. Blocking: the ports are.
    pub fn poll(&self) -> (Vec<Registered>, Vec<Trouble>) {
        let _poll = self
            .poll_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (tracked, unreachable) = self.projects.0.projects();
        let mut troubles = self.unreached(unreachable);
        let mut registered = Vec::new();
        for project in &tracked {
            troubles.extend(forge_keys::poll(&*self.store, project));
            let issues = project.forge.inspect_open_issues(&project.repo);
            let mut observed =
                self.follow_confidential_listing(project, issues.confidential, &mut troubles);
            if let Some(error) = issues.confidential_incomplete {
                troubles.push(Trouble {
                    project: project.id.clone(),
                    what: format!("cannot finish reading confidential Forge issues: {error}"),
                    again: false,
                });
            }
            let shared = match issues.shared {
                Ok(issues) => issues,
                Err(error) => {
                    troubles.push(Trouble {
                        project: project.id.clone(),
                        what: error.to_string(),
                        again: false,
                    });
                    troubles.extend(self.forge_down(project, &error));
                    troubles.extend(self.follow_absent_courses(project, &observed));
                    continue;
                }
            };
            troubles.extend(self.forge_up(project));
            // What the layers say of the Triage Role is the Project's, so it is asked once, for the first issue the Factory has no record of.
            let mut runs: Option<Result<(), String>> = None;
            let mut waiting: BTreeMap<String, Vec<u64>> = BTreeMap::new();
            // Number 0 is the Project's own, where its Coordinator works: no issue of a Forge has it.
            for issue in shared.into_iter().filter(|issue| issue.number != 0) {
                let id = format!("{}#{}", project.id, issue.number);
                if observed.contains(&id) {
                    continue;
                }
                match self.to_register(&id, &mut runs) {
                    Ok(true) => {}
                    Ok(false) => {
                        troubles.extend(self.follow_course(project, &issue, &id));
                        observed.insert(id);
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
                match self.register(&first, worker, &id) {
                    Ok(Registration::Recorded(Some(command))) => registered.push(Registered {
                        project: project.id.clone(),
                        number: issue.number,
                        command: command.0,
                    }),
                    Ok(Registration::Recorded(None)) => {}
                    Ok(Registration::Wait(why)) => {
                        waiting.entry(why).or_default().push(issue.number);
                    }
                    Err(StoreError::NoHost) => match self.no_triage_host() {
                        Ok(why) => waiting.entry(why).or_default().push(issue.number),
                        Err(error) => troubles.push(Trouble {
                            project: project.id.clone(),
                            what: format!("issue {}: {error}", issue.number),
                            again: false,
                        }),
                    },
                    Err(error) => troubles.push(Trouble {
                        project: project.id.clone(),
                        what: format!("issue {}: {error}", issue.number),
                        again: false,
                    }),
                }
            }
            troubles.extend(self.follow_absent_courses(project, &observed));
            troubles.extend(self.waiting(&project.id, waiting));
        }
        (registered, troubles)
    }

    fn unreached(&self, tracking: Vec<TrackingTrouble>) -> Vec<Trouble> {
        let mut troubles = Vec::with_capacity(tracking.len());
        for TrackingTrouble { trouble, forge } in tracking {
            if let Some(forge) = forge
                && let Err(error) = forge_keys::unavailable(&*self.store, &forge, &trouble)
            {
                troubles.push(Trouble {
                    project: trouble.project.clone(),
                    what: error.to_string(),
                    again: false,
                });
            }
            troubles.push(trouble);
        }
        troubles
    }

    fn trouble(project: &Project, issue: &str, what: &str) -> Trouble {
        Trouble {
            project: project.id.clone(),
            what: format!("issue {issue}: {what}"),
            again: false,
        }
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

impl Projects {
    /// Read the live merge request to validate a human decision.
    ///
    /// # Errors
    /// The Project or merge request could not be read.
    pub fn merge_request(
        &self,
        project: &str,
        number: u64,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        let found = self
            .0
            .project(project)
            .ok_or_else(|| jidoka_forge::Error::NotFound(format!("Project {project:?}")))?;
        found.forge.merge_request(&found.repo, number)
    }
}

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

    fn issue_body(&self, project: &str, number: u64) -> Option<String> {
        let found = self.0.project(project)?;
        match found.forge.open_issues(&found.repo) {
            Ok(issues) => issues
                .into_iter()
                .find(|issue| issue.number == number)
                .map(|issue| issue.body)
                .filter(|body| !body.trim().is_empty()),
            Err(error) => {
                tracing::warn!(project, number, %error, "issue body could not be read for Brief");
                None
            }
        }
    }
}

impl crate::wrq::BranchTrees for Projects {
    fn head_tree(&self, project: &str, branch: &str) -> Result<Option<String>, String> {
        let Some(found) = self.0.project(project) else {
            return Err(format!("unknown Project {project:?}"));
        };
        found
            .forge
            .branch_head_tree(&found.repo, branch)
            .map_err(|e| e.to_string())
    }

    fn revision(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<Option<jidoka_forge::Revision>, String> {
        let Some(found) = self.0.project(project) else {
            return Err(format!("unknown Project {project:?}"));
        };
        found
            .forge
            .branch_revision(&found.repo, branch)
            .map_err(|e| e.to_string())
    }
}

impl<S> Poller<S> {
    /// The Projects it polls, to read their repositories with.
    #[must_use]
    pub fn projects(&self) -> Arc<Projects> {
        Arc::clone(&self.projects)
    }
}
