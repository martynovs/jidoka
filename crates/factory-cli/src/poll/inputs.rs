//! Observe authorized Forge conversations without treating a Message reply as thread resolution.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use jidoka_auth::{ProjectId, forge_endpoint, forge_identity_endpoint};
use jidoka_factory_store::{
    ForgeIdentity, ForgeInputComment, Inbox, Merges, People, Registry, Store,
};
use jidoka_forge::{Comment, InputThread};
use sha2::{Digest as _, Sha256};
use url::Url;

use super::Project;
use crate::clock::now_ms;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Forge(#[from] jidoka_forge::Error),
    #[error(transparent)]
    Store(#[from] jidoka_factory_store::Error),
}

fn check_authors(
    store: &(impl People + Registry),
    project: &Project,
    allowed: &BTreeSet<String>,
) -> Result<(), Error> {
    if &authors(store, project)? != allowed {
        return Err(jidoka_forge::Error::Pending(
            "Project write Access changed while checking Forge Inputs; rechecking before applying them or merging".to_owned()
        ).into());
    }
    Ok(())
}

pub(super) fn inputs<S: Store + Merges + People + Registry>(
    store: &S,
    project: &Project,
    issue: &str,
    number: u64,
    mr: Option<u64>,
    role: Option<&str>,
) -> Result<usize, Error> {
    let inboxes = role.map_or_else(
        || vec![Inbox::Human, Inbox::Coordinator],
        |role| {
            vec![Inbox::Agent {
                issue: issue.to_owned(),
                role: role.to_owned(),
            }]
        },
    );
    let at = now_ms();
    let epoch = store.forge_input_epoch(issue)?;
    let delivery = InputDelivery {
        store,
        project: &project.id,
        issue,
        inboxes: &inboxes,
        grouped: role.is_none(),
        at,
        epoch,
    };
    let request_prefix = mr.map(|number| format!("mr:{number}:"));
    let observe_threads = || project.forge.input_threads(&project.repo, number, mr);
    let threads = observe_threads()?;
    // Offset pagination can omit a conversation when a preceding item is removed mid-read.
    if observe_threads()? != threads {
        return Err(jidoka_forge::Error::Pending(
            "Forge Inputs changed while being read; rechecking before retiring them or merging"
                .to_owned(),
        )
        .into());
    }
    let allowed = authors(store, project)?;
    let observed = authorized_snapshot(threads, request_prefix.as_deref(), &allowed)?;
    check_authors(store, project, &allowed)?;
    let (open, delivered) = delivery.apply_snapshot(observed, request_prefix.as_deref())?;
    check_authors(store, project, &allowed)?;
    if store.forge_input_epoch(issue)? != epoch {
        return Err(jidoka_factory_store::Error::StaleForgeInputSnapshot.into());
    }
    if role.is_none() && open != 0 {
        let placed = crate::coordinator::ensure(store, &project.id, at)?;
        if delivered && !placed {
            crate::coordinator::wake(store, &project.id, at)?;
        }
    }
    Ok(open)
}

struct ObservedInput {
    thread: InputThread,
    source: String,
    on_issue: bool,
    covered: usize,
    authorized: BTreeSet<u64>,
}

fn authorized_snapshot(
    threads: Vec<InputThread>,
    request_prefix: Option<&str>,
    authors: &BTreeSet<String>,
) -> Result<Vec<ObservedInput>, Error> {
    let mut observed = Vec::with_capacity(threads.len());
    let mut comment_ids = BTreeSet::new();
    for thread in threads {
        let (prefix, namespace) = match (thread.source.split(':').next(), request_prefix) {
            (Some("issue"), _) => ("", "issue-comment"),
            (Some("merge_request"), Some(prefix)) if thread.source == "merge_request:review" => {
                (prefix, "review")
            }
            (Some("merge_request"), Some(prefix)) => (prefix, "issue-comment"),
            (Some("code"), Some(prefix)) => (prefix, "code-comment"),
            _ => {
                return Err(jidoka_forge::Error::Bad(
                    "Forge Input has no observed issue or merge request scope".to_owned(),
                )
                .into());
            }
        };
        let source = format!("{prefix}{}:{}", thread.source, thread.id);
        let covered = native_coverage(&thread, authors).map_or(0, |last| last + 1);
        let mut authorized = BTreeSet::new();
        for (index, comment) in thread.comments.iter().enumerate() {
            if !comment_ids.insert((namespace, comment.id)) {
                return Err(
                    jidoka_forge::Error::Bad("duplicate Forge Input comment".to_owned()).into(),
                );
            }
            if index < covered {
                continue;
            }
            let author = thread
                .author_ids
                .get(&comment.id)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    jidoka_forge::Error::Bad(format!(
                        "Input {source} comment {} has no immutable author id",
                        comment.id
                    ))
                })?;
            if authors.contains(author) {
                authorized.insert(comment.id);
            }
        }
        observed.push(ObservedInput {
            thread,
            source,
            on_issue: prefix.is_empty(),
            covered,
            authorized,
        });
    }
    let mut sources = BTreeSet::new();
    if observed.iter().any(|one| !sources.insert(&one.source)) {
        return Err(
            jidoka_forge::Error::Bad("duplicate Forge Input conversation".to_owned()).into(),
        );
    }
    Ok(observed)
}

struct InputDelivery<'a, S> {
    store: &'a S,
    project: &'a str,
    issue: &'a str,
    inboxes: &'a [Inbox],
    grouped: bool,
    at: i64,
    epoch: u64,
}

impl<S: Merges> InputDelivery<'_, S> {
    fn apply_snapshot(
        &self,
        observed: Vec<ObservedInput>,
        request_prefix: Option<&str>,
    ) -> Result<(usize, bool), Error> {
        let mut open = 0;
        let mut issue_snapshot = BTreeMap::new();
        let mut request_snapshot = BTreeMap::new();
        let mut delivered = false;
        for one in observed {
            if let Some(sent) = self.observe(&one)? {
                open += 1;
                delivered |= sent;
            }
            let snapshot = if one.on_issue {
                &mut issue_snapshot
            } else {
                &mut request_snapshot
            };
            snapshot.insert(one.source, one.authorized);
        }
        self.store.retire_missing_forge_inputs(
            self.project,
            self.issue,
            "issue:",
            &issue_snapshot,
            self.at,
            self.epoch,
        )?;
        if let Some(prefix) = request_prefix {
            self.store.retire_missing_forge_inputs(
                self.project,
                self.issue,
                prefix,
                &request_snapshot,
                self.at,
                self.epoch,
            )?;
        }
        Ok((open, delivered))
    }

    /// `None` means no open Inputs; `Some` records whether an Inbox copy was sent.
    fn observe(&self, observed: &ObservedInput) -> Result<Option<bool>, Error> {
        let source = &observed.source;
        if observed.covered != 0 {
            let comments = observed
                .thread
                .comments
                .iter()
                .take(observed.covered)
                .map(|comment| comment.id)
                .collect::<Vec<_>>();
            self.store.resolve_native_forge_input(
                self.project,
                self.issue,
                source,
                &comments,
                self.at,
                self.epoch,
            )?;
        }
        let mut comments = unresolved_comments(self.store, self.issue, observed, |revision| {
            self.store.deliver_forge_input(
                self.project,
                self.issue,
                source,
                revision,
                &[],
                &[],
                "",
                self.at,
                self.epoch,
            )?;
            Ok(())
        })?;
        let Some((latest, revision)) = comments.pop() else {
            return Ok(None);
        };
        if self.grouped {
            let body = input_body(self.issue, latest, &comments);
            let earlier = comments
                .into_iter()
                .map(|(_, revision)| revision)
                .collect::<Vec<_>>();
            return self.deliver(source, &revision, &earlier, &body).map(Some);
        }
        let mut sent = false;
        for (comment, revision) in comments
            .into_iter()
            .chain(std::iter::once((latest, revision)))
        {
            sent |= self.deliver(
                source,
                &revision,
                &[],
                &input_body(self.issue, comment, &[]),
            )?;
        }
        Ok(Some(sent))
    }

    fn deliver(
        &self,
        source: &str,
        comment: &ForgeInputComment,
        earlier: &[ForgeInputComment],
        body: &str,
    ) -> Result<bool, Error> {
        Ok(self.store.deliver_forge_input(
            self.project,
            self.issue,
            source,
            comment,
            earlier,
            self.inboxes,
            body,
            self.at,
            self.epoch,
        )?)
    }
}

fn unresolved_comments<'a>(
    store: &impl Merges,
    issue: &str,
    observed: &'a ObservedInput,
    mut resolved: impl FnMut(&ForgeInputComment) -> Result<(), Error>,
) -> Result<Vec<(&'a Comment, ForgeInputComment)>, Error> {
    let mut comments = Vec::new();
    for comment in observed
        .thread
        .comments
        .iter()
        .skip(observed.covered)
        .filter(|comment| observed.authorized.contains(&comment.id))
    {
        let revision = ForgeInputComment {
            id: comment.id,
            revision: STANDARD_NO_PAD.encode(Sha256::digest(comment.body.as_bytes())),
        };
        if store.forge_input_resolved(issue, &observed.source, &revision)? {
            resolved(&revision)?;
        } else {
            comments.push((comment, revision));
        }
    }
    Ok(comments)
}

fn input_body(issue: &str, latest: &Comment, earlier: &[(&Comment, ForgeInputComment)]) -> String {
    if earlier.is_empty() {
        return format!("{issue} · @{}: {}", latest.author, latest.body);
    }
    let mut body = format!("{issue} · Forge Input thread:");
    for comment in earlier
        .iter()
        .map(|&(comment, _)| comment)
        .chain(std::iter::once(latest))
    {
        body.push_str("\n\n@");
        body.push_str(&comment.author);
        body.push_str(": ");
        body.push_str(&comment.body);
    }
    body
}

fn native_coverage(thread: &InputThread, authors: &BTreeSet<String>) -> Option<usize> {
    if !thread.resolved || !authors.contains(thread.resolver_id.as_ref()?) {
        return None;
    }
    let through = thread.resolved_through?;
    thread
        .comments
        .iter()
        .position(|comment| comment.id == through)
}

fn authors<S: People + Registry>(store: &S, project: &Project) -> Result<BTreeSet<String>, Error> {
    let Some(address) = forge_endpoint(&project.address) else {
        return Ok(BTreeSet::new());
    };
    let directory = store.directory(&[])?;
    let id = ProjectId(project.id.clone());
    let forges = store.forge_identities()?;
    let matching: BTreeSet<_> = forges
        .iter()
        .filter(|source| same_forge(source, &project.kind, &address))
        .map(|source| source.name.as_str())
        .collect();
    Ok(directory
        .users()
        .into_iter()
        .filter(|user| {
            directory.may_answer(user.id, &id) && matching.contains(user.account.forge.as_str())
        })
        .map(|user| user.account.id)
        .collect())
}

// Forgejo and Gitea share the same userinfo and repository API paths at an instance.
fn input_namespace(kind: &str) -> &str {
    if kind == "gitea" { "forgejo" } else { kind }
}

fn same_forge(source: &ForgeIdentity, kind: &str, endpoint: &Url) -> bool {
    input_namespace(&source.kind) == input_namespace(kind)
        && forge_identity_endpoint(&source.kind, &source.url, source.api.as_deref()).as_ref()
            == Some(endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_from_a_former_writer_must_be_rechecked_before_delivery() {
        let store = jidoka_factory_store_sqlite::Sqlite::memory().unwrap();
        let address = "https://github.example";
        let project = Project::new(
            "widgets",
            "github",
            jidoka_forge::Repo {
                owner: "acme".to_owned(),
                name: "widgets".to_owned(),
            },
            Box::new(jidoka_forge_github::Github::new(address, "")),
        )
        .at(address);
        let previous = BTreeSet::from(["42".to_owned()]);
        assert!(
            matches!(check_authors(&store, &project, &previous), Err(Error::Forge(jidoka_forge::Error::Pending(why))) if why.contains("write Access changed"))
        );
    }

    #[test]
    fn gitea_projects_recognize_their_instance_bootstrapped_as_forgejo() {
        let address = "https://git.example";
        let from_bootstrap = ForgeIdentity {
            name: "work".to_owned(),
            kind: "forgejo".to_owned(),
            url: address.to_owned(),
            api: None,
        };
        let endpoint = forge_endpoint(address).unwrap();
        assert!(same_forge(&from_bootstrap, "gitea", &endpoint));
        assert!(!same_forge(&from_bootstrap, "gitlab", &endpoint));
    }

    #[test]
    fn default_ports_are_equivalent_but_ports_and_instance_paths_stay_distinct() {
        let source = ForgeIdentity {
            name: "work".to_owned(),
            kind: "forgejo".to_owned(),
            url: "https://FORGE.example:443/work/".to_owned(),
            api: Some("https://api.example:443/instance/api/v1/".to_owned()),
        };
        for url in [
            "https://forge.example/work",
            "https://forge.example:443/work/",
        ] {
            assert!(
                same_forge(&source, "forgejo", &forge_endpoint(url).unwrap()),
                "{url}"
            );
        }
        for url in [
            "https://forge.example:444/work",
            "https://forge.example",
            "https://forge.example/work/api/v1",
            "https://forge.example/other",
            "https://api.example/instance",
            "https://api.example/instance/api/v1",
        ] {
            assert!(
                !same_forge(&source, "forgejo", &forge_endpoint(url).unwrap()),
                "{url}"
            );
        }
    }

    #[test]
    fn the_same_endpoint_does_not_share_account_ids_between_provider_kinds() {
        let source = ForgeIdentity {
            name: "work".to_owned(),
            kind: "gitlab".to_owned(),
            url: "https://forge.example/work".to_owned(),
            api: None,
        };
        let endpoint = forge_endpoint(&source.url).unwrap();
        assert!(same_forge(&source, "gitlab", &endpoint));
        assert!(!same_forge(&source, "forgejo", &endpoint));
    }

    #[test]
    fn github_uses_the_same_identity_endpoint_as_sign_in() {
        let mut source = ForgeIdentity {
            name: "work".to_owned(),
            kind: "github".to_owned(),
            url: "https://web.example/work".to_owned(),
            api: Some("https://enterprise.example:443/instance/api/v3".to_owned()),
        };
        assert!(same_forge(
            &source,
            "github",
            &forge_endpoint("https://enterprise.example/instance/api/v3").unwrap()
        ));
        assert!(!same_forge(
            &source,
            "github",
            &forge_endpoint("https://enterprise.example/instance").unwrap()
        ));
        assert!(!same_forge(
            &source,
            "github",
            &forge_endpoint(&source.url).unwrap()
        ));
        source.api = None;
        assert!(same_forge(
            &source,
            "github",
            &forge_endpoint("https://api.github.com").unwrap()
        ));
        assert!(!same_forge(
            &source,
            "github",
            &forge_endpoint("https://enterprise.example/instance").unwrap()
        ));
    }

    #[test]
    fn native_resolution_names_only_the_prefix_an_authorized_resolver_covered() {
        let authors = BTreeSet::from(["owner-id".to_owned()]);
        let mut thread = InputThread {
            source: "code".to_owned(),
            id: 1,
            comments: (1..=2)
                .map(|id| Comment {
                    id,
                    author: "owner".to_owned(),
                    body: "Please revisit".to_owned(),
                })
                .collect(),
            author_ids: std::collections::BTreeMap::new(),
            resolved: true,
            resolver_id: Some("other-id".to_owned()),
            resolved_through: Some(2),
        };
        assert_eq!(native_coverage(&thread, &authors), None);
        thread.resolver_id = Some("owner-id".to_owned());
        thread.resolved_through = None;
        assert_eq!(native_coverage(&thread, &authors), None);
        thread.resolved_through = Some(1);
        assert_eq!(native_coverage(&thread, &authors), Some(0));
        thread.resolved_through = Some(2);
        assert_eq!(native_coverage(&thread, &authors), Some(1));
        thread.resolved_through = Some(3);
        assert_eq!(native_coverage(&thread, &authors), None);
        thread.resolved_through = Some(2);
        thread.resolved = false;
        assert_eq!(native_coverage(&thread, &authors), None);
    }
}
