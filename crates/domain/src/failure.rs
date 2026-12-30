//! Failures ([events](../../../mdbook/events/failures.md)): a fault in the machinery is one record however many Events report it, until it is
//! resolved, and the Inboxes that are told of it by an Alert depend on what it is a fault of.

use std::collections::BTreeMap;

use crate::message::{Book, Inbox};

/// A Failure's number in its [`Failures`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FailureId(pub u64);

/// What kind of thing a fault is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thing {
    /// A Host of an Outpost.
    Host,
    /// An Outpost.
    Outpost,
    /// A Forge.
    Forge,
    /// A Worker that is not the Coordinator's.
    Worker,
    /// A Project's Coordinator's Worker.
    Coordinator,
    /// The `wrq` job queue.
    Wrq,
}

/// What a fault is of: one of these, or one of these as seen by one Project.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Subject {
    /// What kind of thing it is.
    pub thing: Thing,
    /// Its name: a Host's, an Outpost's, a Forge's address, a Worker's id.
    pub name: String,
    /// The Outpost that has a Host, whose name is its own and no other Outpost's; the Outpost itself has none.
    pub outpost: Option<String>,
    /// The Project that sees the fault, when only one does.
    pub seen_by: Option<String>,
}

/// How a Failure ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// The Factory saw the cause clear, or the Worker sent a working Event again.
    Cleared,
    /// The Worker was replaced.
    Replaced,
    /// A person or their Manager closed it.
    Closed,
}

/// Whether a Failure is still a fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// It is.
    Open,
    /// It is not: it stays recorded, and a later Event of its kind on its subject is another Failure.
    Resolved(Resolution),
}

/// A Failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What kind of fault: `disk_full`, `silent`, `crash`, ...
    pub kind: String,
    /// What it is a fault of.
    pub subject: Subject,
    /// How many Events reported it.
    pub events: u64,
    /// Whether it is still a fault.
    pub standing: Standing,
}

/// Why [`Failures`] refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// There is no such Failure.
    NoSuchFailure,
    /// The Failure is resolved already.
    NotOpen,
    /// A Host, an Outpost or a Forge is resolved when the Factory sees the cause clear, and by nothing else.
    OnlyCleared,
}

/// What an Event of a fault did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reported {
    /// The Failure it joined or opened.
    pub id: FailureId,
    /// Whether it opened it. A later report may concern additional Inboxes.
    pub opened: bool,
}

/// The Failures of a Factory and the rules that move them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failures {
    all: BTreeMap<FailureId, Failure>,
    next: u64,
}

impl Default for Failures {
    fn default() -> Self {
        Self {
            all: BTreeMap::new(),
            next: 1,
        }
    }
}

impl Failures {
    /// The Failures as they were stored: each, and the number the next one gets.
    #[must_use]
    pub fn restore(all: BTreeMap<FailureId, Failure>, next: FailureId) -> Self {
        Self { all, next: next.0 }
    }

    /// Every Failure.
    #[must_use]
    pub fn all(&self) -> &BTreeMap<FailureId, Failure> {
        &self.all
    }

    /// The number the next Failure gets.
    #[must_use]
    pub fn next_id(&self) -> FailureId {
        FailureId(self.next)
    }

    /// The open Failure of a kind of fault on a subject, if there is one.
    #[must_use]
    pub fn open_of(&self, kind: &str, subject: &Subject) -> Option<FailureId> {
        self.all
            .iter()
            .find(|(_, failure)| {
                failure.standing == Standing::Open
                    && failure.kind == kind
                    && failure.subject == *subject
            })
            .map(|(id, _)| *id)
    }

    /// An Event of a fault: it joins the open Failure of that kind on that subject, or opens one.
    pub fn report(&mut self, kind: &str, subject: &Subject) -> Reported {
        if let Some(id) = self.open_of(kind, subject) {
            if let Some(failure) = self.all.get_mut(&id) {
                failure.events += 1;
            }
            return Reported { id, opened: false };
        }
        let id = FailureId(self.next);
        self.next += 1;
        self.all.insert(
            id,
            Failure {
                kind: kind.to_owned(),
                subject: subject.clone(),
                events: 1,
                standing: Standing::Open,
            },
        );
        Reported { id, opened: true }
    }

    /// End a Failure.
    ///
    /// # Errors
    /// [`Refusal::NoSuchFailure`], [`Refusal::NotOpen`], or [`Refusal::OnlyCleared`] for a Host, an Outpost or a Forge ended any other way.
    pub fn resolve(&mut self, id: FailureId, how: Resolution) -> Result<(), Refusal> {
        let failure = self.all.get_mut(&id).ok_or(Refusal::NoSuchFailure)?;
        if failure.standing != Standing::Open {
            return Err(Refusal::NotOpen);
        }
        let clears_only = matches!(
            failure.subject.thing,
            Thing::Host | Thing::Outpost | Thing::Forge | Thing::Wrq
        );
        if clears_only && how != Resolution::Cleared {
            return Err(Refusal::OnlyCleared);
        }
        failure.standing = Standing::Resolved(how);
        Ok(())
    }
}

/// What an Outpost established about one Agent installation or a Worktree's complete preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvisioningOutcome {
    /// Installation (including CLI verification for an Agent) succeeded.
    Installed,
    /// Mise or the installed binary could not be used.
    InstallFailed,
    /// The Agent failed CLI verification.
    CliFailed,
    /// The configuration no longer requires the installation.
    Withdrawn,
}

impl ProvisioningOutcome {
    /// The Cause reported by a failed attempt, independent of any diagnostic text.
    pub fn cause(self) -> Option<&'static str> {
        match self {
            Self::InstallFailed => Some("install_failed"),
            Self::CliFailed => Some("cli_failed"),
            Self::Installed | Self::Withdrawn => None,
        }
    }
}

/// One still-failing installation on a Host. Only its Project and the Outpost can see a Worktree's diagnostics.
pub struct InstallationFault {
    /// The Project of the bound Worktree, absent for an Agent installation.
    pub project: Option<String>,
    /// Whether the fault identifies a file the Project can fix.
    pub file: bool,
    /// A bounded diagnostic, not installer output.
    pub detail: String,
}

/// Refresh one Alert per Inbox as affected installations join or leave an open Host Failure.
/// `before` contains just this Failure's Alerts. A Project never learns another Project's tool or file.
pub fn provisioning_alerts(
    before: &Book,
    id: FailureId,
    subject: &Subject,
    projects: &[String],
    sources: &[InstallationFault],
) -> Book {
    let mut recipients = concerned(subject, projects);
    for project in sources
        .iter()
        .filter(|s| s.file)
        .filter_map(|s| s.project.as_ref())
    {
        for inbox in [Inbox::Coordinator, Inbox::Human] {
            let concern = Concern {
                project: Some(project.clone()),
                inbox,
            };
            if !recipients.contains(&concern) {
                recipients.push(concern);
            }
        }
    }
    let body = |project: Option<&str>| {
        let mut text = format!("Provisioning failed on Host {}", subject.name);
        for source in sources {
            if project.is_none() || source.project.is_none() || source.project.as_deref() == project
            {
                text.push('\n');
                text.push_str(&source.detail);
            }
        }
        text
    };
    let mut messages = before.messages().clone();
    for message in messages.values_mut() {
        message.body = body(message.project.as_deref());
        recipients.retain(|c| c.project != message.project || c.inbox != message.inbox);
    }
    let mut after = Book::restore(messages, before.next_id());
    for concern in recipients {
        let project = concern.project.as_deref();
        after.alert(project, concern.inbox, id, &body(project));
    }
    after
}

/// An Inbox that an Alert of a Failure is delivered to, and the Project it belongs to, none for an Outpost's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Concern {
    /// The Project, when the Inbox is a Project's.
    pub project: Option<String>,
    /// The Inbox.
    pub inbox: Inbox,
}

/// The Inboxes concerned by a Failure, given the Projects it affects: the Projects with a Worker or Worktree on a Host, the Projects on a
/// Forge, the Project of a Worker.
///
/// - A Host or an Outpost belongs to no Project: its Alert goes to the Outpost's Inbox, and informs the Coordinator of each affected Project.
///   When one Project sees it, as with a file only that Project can fix, that Project's human Inbox and Coordinator hear too.
/// - A Forge: the human Inbox and the Coordinator of each affected Project.
/// - A Worker: the Coordinator and the human Inbox of its Project. A Coordinator's Worker cannot act on its own: the human Inbox only.
#[must_use]
pub fn concerned(subject: &Subject, projects: &[String]) -> Vec<Concern> {
    let project = |name: &String, inbox: Inbox| Concern {
        project: Some(name.clone()),
        inbox,
    };
    let seen: Vec<String> = subject.seen_by.iter().cloned().collect();
    match subject.thing {
        Thing::Host | Thing::Outpost => {
            let mut concerned = vec![Concern {
                project: None,
                inbox: Inbox::Outpost(
                    subject
                        .outpost
                        .clone()
                        .unwrap_or_else(|| subject.name.clone()),
                ),
            }];
            concerned.extend(
                projects
                    .iter()
                    .map(|name| project(name, Inbox::Coordinator)),
            );
            for name in seen.iter().filter(|name| !projects.contains(name)) {
                concerned.push(project(name, Inbox::Coordinator));
            }
            concerned.extend(seen.iter().map(|name| project(name, Inbox::Human)));
            concerned
        }
        Thing::Forge => {
            let affected = if seen.is_empty() { projects } else { &seen };
            affected
                .iter()
                .flat_map(|name| {
                    [
                        project(name, Inbox::Human),
                        project(name, Inbox::Coordinator),
                    ]
                })
                .collect()
        }
        Thing::Worker => projects
            .iter()
            .flat_map(|name| {
                [
                    project(name, Inbox::Coordinator),
                    project(name, Inbox::Human),
                ]
            })
            .collect(),
        Thing::Coordinator | Thing::Wrq => projects
            .iter()
            .map(|name| project(name, Inbox::Human))
            .collect(),
    }
}
