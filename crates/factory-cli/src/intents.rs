//! ADR 0015 Intent recording and reconcile-before-send execution for non-repeatable Forge writes.

use jidoka_domain::intent::{
    IntentKind, contains_visible_id, format_with_visible_id, neutralise_comment,
};
use jidoka_domain::merge::MergeMethod;
use jidoka_factory_store::{ForgeIntent, Intents};
use jidoka_forge::{Forge, MergeRequestState, Repo};

/// Whether an Intent wrote to the Forge or was already satisfied during pre-send reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The write was absent on the Forge and was sent.
    Sent,
    /// Reconciliation found the object already present on the Forge; no duplicate write was sent.
    Reconciled,
}

/// Why executing or reconciling an Intent failed.
#[derive(Debug)]
pub enum IntentError {
    /// The Factory store failed.
    Store(jidoka_factory_store::Error),
    /// The Forge API failed.
    Forge(jidoka_forge::Error),
    /// The Intent's target or payload was malformed.
    Invalid(String),
}

impl std::fmt::Display for IntentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => write!(f, "store: {e}"),
            Self::Forge(e) => write!(f, "forge: {e}"),
            Self::Invalid(msg) => write!(f, "invalid intent: {msg}"),
        }
    }
}

impl std::error::Error for IntentError {}

impl From<jidoka_factory_store::Error> for IntentError {
    fn from(error: jidoka_factory_store::Error) -> Self {
        Self::Store(error)
    }
}

impl From<jidoka_forge::Error> for IntentError {
    fn from(error: jidoka_forge::Error) -> Self {
        Self::Forge(error)
    }
}

/// Record `intent`, reconcile against current Forge state, send only if absent, and mark completed.
///
/// # Errors
/// [`IntentError`] when the store, Forge, or Intent payload fails.
pub fn execute<S: Intents>(
    store: &S,
    forge: &dyn Forge,
    repo: &Repo,
    intent: &ForgeIntent,
    now_ms: i64,
) -> Result<Outcome, IntentError> {
    store.record_intent(intent)?;
    let outcome = match intent.kind {
        IntentKind::CreateIssue => execute_create_issue(forge, repo, intent)?,
        IntentKind::Comment => execute_comment(forge, repo, intent)?,
        IntentKind::OpenMergeRequest => execute_open_mr(forge, repo, intent)?,
        IntentKind::Merge => execute_merge(forge, repo, intent)?,
    };
    store.complete_intent(&intent.id, now_ms)?;
    Ok(outcome)
}

fn execute_create_issue(
    forge: &dyn Forge,
    repo: &Repo,
    intent: &ForgeIntent,
) -> Result<Outcome, IntentError> {
    let payload: serde_json::Value = serde_json::from_str(&intent.body)
        .map_err(|e| IntentError::Invalid(format!("create_issue json: {e}")))?;
    let title = payload
        .get("title")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| IntentError::Invalid("create_issue missing title".to_owned()))?;
    let raw_body = payload
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if forge
        .open_issues(repo)?
        .iter()
        .any(|issue| contains_visible_id(&issue.body, &intent.visible_id))
    {
        return Ok(Outcome::Reconciled);
    }
    let safe_body = format_with_visible_id(&neutralise_comment(raw_body), &intent.visible_id);
    forge.create_issue(repo, title, &safe_body)?;
    Ok(Outcome::Sent)
}

fn execute_comment(
    forge: &dyn Forge,
    repo: &Repo,
    intent: &ForgeIntent,
) -> Result<Outcome, IntentError> {
    let (is_mr, raw_num) = intent
        .target
        .strip_prefix("mr:")
        .map_or((false, intent.target.as_str()), |n| (true, n));
    let number: u64 = raw_num.parse().map_err(|e| {
        IntentError::Invalid(format!("invalid comment target {:?}: {e}", intent.target))
    })?;
    if forge
        .list_comments(repo, number)?
        .iter()
        .any(|c| contains_visible_id(&c.body, &intent.visible_id))
    {
        return Ok(Outcome::Reconciled);
    }
    let safe_body = format_with_visible_id(&neutralise_comment(&intent.body), &intent.visible_id);
    if is_mr {
        forge.comment_merge_request(repo, number, &safe_body)?;
    } else {
        forge.comment(repo, number, &safe_body)?;
    }
    Ok(Outcome::Sent)
}

fn execute_open_mr(
    forge: &dyn Forge,
    repo: &Repo,
    intent: &ForgeIntent,
) -> Result<Outcome, IntentError> {
    if forge.find_merge_request(repo, &intent.target)?.is_some() {
        return Ok(Outcome::Reconciled);
    }
    let payload: serde_json::Value = serde_json::from_str(&intent.body)
        .map_err(|e| IntentError::Invalid(format!("open_merge_request json: {e}")))?;
    let base_branch = payload
        .get("base_branch")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| IntentError::Invalid("open_merge_request missing base_branch".to_owned()))?;
    let title = payload
        .get("title")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| IntentError::Invalid("open_merge_request missing title".to_owned()))?;
    let raw_body = payload
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let draft = payload
        .get("draft")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let safe_body = format_with_visible_id(&neutralise_comment(raw_body), &intent.visible_id);
    forge.open_merge_request(repo, &intent.target, base_branch, title, &safe_body, draft)?;
    Ok(Outcome::Sent)
}

fn execute_merge(
    forge: &dyn Forge,
    repo: &Repo,
    intent: &ForgeIntent,
) -> Result<Outcome, IntentError> {
    let number: u64 = intent.target.parse().map_err(|e| {
        IntentError::Invalid(format!("invalid merge target {:?}: {e}", intent.target))
    })?;
    let mr = forge.merge_request(repo, number)?;
    if mr.state == MergeRequestState::Merged {
        return Ok(Outcome::Reconciled);
    }
    let payload: serde_json::Value = serde_json::from_str(&intent.body)
        .map_err(|e| IntentError::Invalid(format!("merge json: {e}")))?;
    let sha = payload
        .get("expected_head_sha")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| IntentError::Invalid("merge missing expected_head_sha".to_owned()))?;
    let method_name = payload
        .get("method")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| IntentError::Invalid("merge missing method".to_owned()))?;
    let method = MergeMethod::from_name(method_name)
        .ok_or_else(|| IntentError::Invalid(format!("unknown merge method {method_name:?}")))?;
    forge.merge(repo, number, sha, method)?;
    Ok(Outcome::Sent)
}
