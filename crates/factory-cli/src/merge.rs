//! Forge merge request Status comment upsert, Input comment polling, and merge-gate evaluation.

use std::collections::BTreeSet;

use jidoka_domain::finding::PostMergeAction;
use jidoka_domain::intent::{IntentKind, VisibleId, neutralise_comment};
use jidoka_domain::merge::{
    CheckPollTracker, MergeConfig, MergeDecision, MergeInput, STALE_BRANCH_REASON, evaluate,
    evaluate_with_guarded,
};
use jidoka_domain::message::Kind;
use jidoka_factory_store::{Findings, ForgeIntent, Inbox, Intents, MessageId, Messages};
use jidoka_forge::{Forge, MergeRequest, Repo};

use crate::intents::{IntentError, Outcome, execute};
use crate::layers::{Files, LayerError};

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

/// Outcome of polling merge checks with `(head_sha, check_name)` deduplication and
/// `ACTION_REQUIRED` Handoff + `checks_awaiting_approval` Event handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergePollOutcome {
    /// Merge gate decision with no deduplicated suppression.
    Decision(MergeDecision),
    /// Check failures were already reported for `(head_sha, check_name)`; stay waiting.
    FailuresAlreadyReported {
        /// Head commit SHA.
        head_sha: String,
    },
    /// `ACTION_REQUIRED` check suites hold the merge Step in a Wait; `handoff_id` is `Some` when a
    /// new `checks_awaiting_approval` Event and human Inbox Handoff were recorded on this poll.
    WaitingForApproval {
        /// Head commit SHA.
        head_sha: String,
        /// Check names awaiting approval.
        checks: Vec<String>,
        /// Newly created head-bound human Inbox Handoff id, if not already reported for this head.
        handoff_id: Option<MessageId>,
    },
}

/// Parameters for [`poll_merge_checks`].
pub struct MergePoll<'a> {
    /// Project name.
    pub project: &'a str,
    /// Merge request number on the Forge.
    pub number: u64,
    /// Project merge configuration.
    pub config: &'a MergeConfig,
    /// Whether the merge request branch is up to date with the default branch.
    pub up_to_date: bool,
    /// Count of open Input Messages on the issue.
    pub open_inputs: usize,
    /// Current epoch milliseconds.
    pub now_ms: i64,
}

/// Poll merge checks with `(head_sha, check_name)` failure deduplication and atomic
/// `checks_awaiting_approval` Event + head-bound human Inbox Handoff on `ACTION_REQUIRED`.
///
/// # Errors
/// [`IntentError`] when the Forge or store fails.
pub fn poll_merge_checks<S: Messages>(
    store: &S,
    forge: &dyn Forge,
    repo: &Repo,
    poll: &MergePoll<'_>,
    tracker: &mut CheckPollTracker,
) -> Result<MergePollOutcome, IntentError> {
    let (mr, decision) = evaluate_merge(
        forge,
        repo,
        poll.number,
        poll.config,
        poll.up_to_date,
        poll.open_inputs,
    )?;
    tracker.prune_other_heads(&mr.head_sha);
    match decision {
        MergeDecision::ReturnToDevelopment { reasons } => {
            if reasons.as_slice() == [STALE_BRANCH_REASON] {
                return Ok(MergePollOutcome::Decision(
                    MergeDecision::ReturnToDevelopment { reasons },
                ));
            }
            let new_failures = tracker.record_failures(&mr.head_sha, &reasons);
            if new_failures.is_empty() {
                Ok(MergePollOutcome::FailuresAlreadyReported {
                    head_sha: mr.head_sha,
                })
            } else {
                Ok(MergePollOutcome::Decision(
                    MergeDecision::ReturnToDevelopment {
                        reasons: new_failures,
                    },
                ))
            }
        }
        MergeDecision::AwaitingApproval { checks } => {
            let new_checks = tracker.unreported_approvals(&mr.head_sha, &checks);
            let handoff_id = if new_checks.is_empty() {
                None
            } else {
                let body = format!(
                    "Checks awaiting approval on MR #{} ({}): {}",
                    poll.number,
                    mr.head_sha,
                    new_checks.join(", ")
                );
                let id = store.record_checks_awaiting_approval(
                    poll.project,
                    &mr.head_sha,
                    &new_checks,
                    &body,
                    poll.now_ms,
                )?;
                tracker.record_approvals(&mr.head_sha, &new_checks);
                Some(id)
            };
            Ok(MergePollOutcome::WaitingForApproval {
                head_sha: mr.head_sha,
                checks,
                handoff_id,
            })
        }
        other => Ok(MergePollOutcome::Decision(other)),
    }
}

/// Read Project-configured extra Guarded path globs from `.jidoka/guarded.toml` on the default branch.
///
/// # Errors
/// [`LayerError`] when reading or parsing `.jidoka/guarded.toml` fails.
pub fn read_extra_guarded_paths(
    files: &dyn Files,
    project: &str,
) -> Result<Vec<String>, LayerError> {
    let Some(raw) = files
        .read(project, ".jidoka/guarded.toml")
        .map_err(LayerError::Files)?
    else {
        return Ok(Vec::new());
    };
    let table: toml::Table = raw
        .parse()
        .map_err(|e: toml::de::Error| LayerError::Files(format!(".jidoka/guarded.toml: {e}")))?;
    let Some(paths) = table.get("paths") else {
        return Ok(Vec::new());
    };
    let arr = paths.as_array().ok_or_else(|| {
        LayerError::Files(".jidoka/guarded.toml: `paths` must be an array".to_owned())
    })?;
    arr.iter()
        .map(|v| {
            v.as_str().map(str::to_owned).ok_or_else(|| {
                LayerError::Files(".jidoka/guarded.toml: each path must be a string".to_owned())
            })
        })
        .collect()
}

fn has_open_guarded_handoff<S: Messages>(
    store: &S,
    project: &str,
    head_sha: &str,
    prefix: &str,
) -> Result<bool, IntentError> {
    let mut after = MessageId(0);
    loop {
        let page = store.inbox(Some(project), &Inbox::Human, true, after, 100)?;
        if page.is_empty() {
            return Ok(false);
        }
        for (id, msg) in &page {
            if msg.kind == Kind::Handoff
                && msg.body.starts_with(prefix)
                && store.message_extras(*id)?.head.as_deref() == Some(head_sha)
            {
                return Ok(true);
            }
            after = *id;
        }
        if page.len() < 100 {
            return Ok(false);
        }
    }
}

/// Result of evaluating the merge gate with Guarded-path enforcement, pinning the checked `head_sha`
/// so a subsequent `forge.merge` cannot merge a different commit than the one checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedMergeCheck {
    /// Commit SHA checked against rules, check runs, and Guarded paths.
    pub head_sha: String,
    /// Merge gate decision for `head_sha`.
    pub decision: MergeDecision,
    /// Newly opened head-bound human Inbox Handoff id, if any.
    pub handoff_id: Option<MessageId>,
}

/// Evaluate the merge gate including Guarded paths (read from default branch) and open a
/// head-bound human Inbox Handoff when Guarded paths are touched and not yet approved for `head_sha`.
///
/// `approved_head` must match the live `mr.head_sha` fetched from the Forge; if new commits landed
/// after an earlier approval, approval does not carry over.
///
/// # Errors
/// [`IntentError`] when the Forge or store fails.
pub fn check_guarded_merge<S: Messages>(
    store: &S,
    forge: &dyn Forge,
    repo: &Repo,
    poll: &MergePoll<'_>,
    extra_guarded: &[String],
    approved_head: Option<&str>,
) -> Result<GuardedMergeCheck, IntentError> {
    let mr = forge.merge_request(repo, poll.number)?;
    let rules = forge.repo_rules(repo)?;
    let checks = forge.check_runs(repo, &mr.head_sha)?;
    let input = MergeInput {
        config: poll.config,
        rules: &rules,
        checks: &checks,
        up_to_date: poll.up_to_date,
        open_inputs: poll.open_inputs,
    };
    let base = evaluate(&input);
    let head_approved = approved_head == Some(mr.head_sha.as_str());
    if !matches!(base, MergeDecision::Ready { .. }) || head_approved {
        return Ok(GuardedMergeCheck {
            head_sha: mr.head_sha,
            decision: base,
            handoff_id: None,
        });
    }
    let changed_files = forge.merge_request_files(repo, poll.number)?;
    let decision = evaluate_with_guarded(&input, &changed_files, extra_guarded, false);
    if let MergeDecision::GuardedPathsApproval { ref paths } = decision {
        let prefix = format!("Guarded paths touched on MR #{} (", poll.number);
        if has_open_guarded_handoff(store, poll.project, &mr.head_sha, &prefix)? {
            return Ok(GuardedMergeCheck {
                head_sha: mr.head_sha,
                decision,
                handoff_id: None,
            });
        }
        let body = format!("{prefix}{}): {}", mr.head_sha, paths.join(", "));
        let id = store.send_handoff_for_head(poll.project, &mr.head_sha, &body, poll.now_ms)?;
        return Ok(GuardedMergeCheck {
            head_sha: mr.head_sha,
            decision,
            handoff_id: Some(id),
        });
    }
    Ok(GuardedMergeCheck {
        head_sha: mr.head_sha,
        decision,
        handoff_id: None,
    })
}

/// Emit all persisted post-merge human-only actions for `issue` as open Handoffs in the Project's human Inbox.
///
/// # Errors
/// [`IntentError`] when a stored action is invalid or the store fails.
pub fn emit_post_merge_handoffs<S: Findings + Messages>(
    store: &S,
    issue: &str,
    project: &str,
    mr_number: u64,
    now_ms: i64,
) -> Result<Vec<MessageId>, IntentError> {
    let actions = store.post_merge_actions(issue)?;
    record_post_merge_handoffs(store, project, mr_number, &actions, now_ms)
}

fn has_handoff_body<S: Messages>(
    store: &S,
    project: &str,
    body: &str,
) -> Result<bool, IntentError> {
    let mut after = MessageId(0);
    loop {
        let page = store.inbox(Some(project), &Inbox::Human, false, after, 100)?;
        if page.is_empty() {
            return Ok(false);
        }
        for (id, msg) in &page {
            if msg.kind == Kind::Handoff && msg.body == body {
                return Ok(true);
            }
            after = *id;
        }
        if page.len() < 100 {
            return Ok(false);
        }
    }
}

/// Persist verified post-merge human-only actions as durable Handoffs in the Project's human Inbox
/// (idempotent: actions already recorded as Handoffs — open or closed — in the Project's human Inbox are skipped).
///
/// # Errors
/// [`IntentError`] when an action has an empty `action` or `why_only_human`, or when the store fails.
pub fn record_post_merge_handoffs<S: Messages>(
    store: &S,
    project: &str,
    mr_number: u64,
    actions: &[PostMergeAction],
    now_ms: i64,
) -> Result<Vec<MessageId>, IntentError> {
    for action in actions {
        action
            .validate()
            .map_err(|msg| IntentError::Invalid(msg.to_owned()))?;
    }
    let mut ids = Vec::with_capacity(actions.len());
    for action in actions {
        let body = format!(
            "Post-merge action for MR #{mr_number}: {}\nWhy only human: {}",
            action.action, action.why_only_human
        );
        if has_handoff_body(store, project, &body)? {
            continue;
        }
        ids.push(store.send_handoff(project, &body, now_ms)?);
    }
    Ok(ids)
}
