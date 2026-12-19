//! Forge merge request Status comment upsert, Input comment polling, and merge-gate evaluation.

use std::collections::BTreeSet;

use jidoka_domain::intent::{IntentKind, VisibleId, neutralise_comment};
use jidoka_domain::merge::{MergeConfig, MergeDecision, MergeInput, evaluate};
use jidoka_factory_store::{ForgeIntent, Inbox, Intents, MessageId, Messages};
use jidoka_forge::{Forge, MergeRequest, Repo};

use crate::intents::{IntentError, Outcome, execute};

/// Visible marker included in every Status comment so the Factory finds and rewrites it in place.
pub const STATUS_MARKER: &str = "ji:status";

/// Parameters for upserting a merge request's Status comment.
pub struct StatusUpdate<'a> {
    /// Project name.
    pub project: &'a str,
    /// Merge request number.
    pub number: u64,
    /// Rendered Status comment body.
    pub body: &'a str,
    /// Deterministic Intent id if creating the Status comment for the first time.
    pub intent_id: &'a str,
    /// Visible id for the creation Intent.
    pub visible_id: VisibleId,
    /// Current epoch milliseconds.
    pub now_ms: i64,
}

/// Upsert the single Status comment on a merge request: rewrites the existing `ji:status` comment in place, or records and reconciles a
/// `Comment` Intent when none exists yet.
///
/// # Errors
/// [`IntentError`] when the store or Forge fails.
pub fn upsert_status_comment<S: Intents>(
    store: &S,
    forge: &dyn Forge,
    repo: &Repo,
    update: &StatusUpdate<'_>,
) -> Result<Outcome, IntentError> {
    let safe = neutralise_comment(update.body);
    let marked = if safe.contains(STATUS_MARKER) {
        safe
    } else {
        format!("{}\n\n{STATUS_MARKER}", safe.trim_end())
    };
    if let Some(existing) = forge
        .list_comments(repo, update.number)?
        .into_iter()
        .find(|c| c.body.contains(STATUS_MARKER))
    {
        forge.update_comment(repo, update.number, existing.id, &marked)?;
        return Ok(Outcome::Sent);
    }
    let intent = ForgeIntent {
        id: update.intent_id.to_owned(),
        project: update.project.to_owned(),
        kind: IntentKind::Comment,
        target: format!("mr:{}", update.number),
        visible_id: update.visible_id.clone(),
        body: marked,
        decided_at: update.now_ms,
        completed_at: None,
    };
    execute(store, forge, repo, &intent, update.now_ms)
}

/// Context for polling Forge comments as typed `Input` Messages.
pub struct InputPoll<'a> {
    /// Project name.
    pub project: &'a str,
    /// Factory issue id (`project#number`).
    pub issue_id: &'a str,
    /// Issue or merge request number on the Forge.
    pub number: u64,
    /// Active Role at the issue's current Step, or `None` when no Agent holds the Step.
    pub active_role: Option<&'a str>,
    /// Login of the Factory's own Forge token account (ignored so Factory comments are never re-ingested as Inputs).
    pub bot_login: &'a str,
    /// Usernames with write or admin Access on this Project.
    pub allowed_authors: &'a BTreeSet<String>,
    /// Current epoch milliseconds.
    pub now_ms: i64,
}

/// Poll comments on an issue or merge request, delivering new comments from Users with write/admin Access as `Input` Messages to the active
/// Role's Inbox (or to both human and Coordinator Inboxes when no Agent holds the Step).
///
/// # Errors
/// [`IntentError`] when the Forge or store fails.
pub fn poll_inputs<S: Messages>(
    store: &S,
    forge: &dyn Forge,
    repo: &Repo,
    poll: &InputPoll<'_>,
    seen_ids: &mut BTreeSet<u64>,
) -> Result<Vec<MessageId>, IntentError> {
    let comments = forge.list_comments(repo, poll.number)?;
    let mut delivered = Vec::new();
    for comment in comments {
        if comment.author == poll.bot_login
            || !poll.allowed_authors.contains(&comment.author)
            || !seen_ids.insert(comment.id)
        {
            continue;
        }
        let body = format!("@{}: {}", comment.author, comment.body);
        if let Some(role) = poll.active_role {
            let id = store.send_input(
                poll.project,
                Inbox::Agent {
                    issue: poll.issue_id.to_owned(),
                    role: role.to_owned(),
                },
                &body,
                poll.now_ms,
            )?;
            delivered.push(id);
        } else {
            delivered.push(store.send_input(poll.project, Inbox::Human, &body, poll.now_ms)?);
            delivered.push(store.send_input(
                poll.project,
                Inbox::Coordinator,
                &body,
                poll.now_ms,
            )?);
        }
    }
    Ok(delivered)
}

/// Fetch live merge request state, repository rules, and commit check runs from `forge`, and evaluate the merge gate.
///
/// # Errors
/// [`jidoka_forge::Error`] when the Forge fails.
pub fn evaluate_merge(
    forge: &dyn Forge,
    repo: &Repo,
    number: u64,
    config: &MergeConfig,
    up_to_date: bool,
    open_inputs: usize,
) -> Result<(MergeRequest, MergeDecision), jidoka_forge::Error> {
    let mr = forge.merge_request(repo, number)?;
    let rules = forge.repo_rules(repo)?;
    let checks = forge.check_runs(repo, &mr.head_sha)?;
    let decision = evaluate(&MergeInput {
        config,
        rules: &rules,
        checks: &checks,
        up_to_date,
        open_inputs,
    });
    Ok((mr, decision))
}
