//! Forge merge request comments, Guarded path configuration, and post-merge Handoffs.

use jidoka_domain::finding::PostMergeAction;
use jidoka_domain::intent::{IntentKind, VisibleId, neutralise_comment};
use jidoka_domain::message::Kind;
use jidoka_factory_store::{Findings, ForgeIntent, Inbox, Intents, MessageId, Messages};
use jidoka_forge::{Forge, Repo};

use crate::intents::{IntentError, Outcome, execute};
use crate::layers::{Files, LayerError, parse_table};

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
    let table = parse_table(&raw, ".jidoka/guarded.toml").map_err(LayerError::Files)?;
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
