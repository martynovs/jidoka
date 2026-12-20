//! Typed review Findings gating, revisit answering, dispute-limit Coordinator Decision requests,
//! and per-reviewer `last_reviewed_head` / `base_head` tracking.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::finding::{
    DEFAULT_DISPUTE_LIMIT, FindingAnswer, FindingGate, FindingReport, FindingStatus,
    PostMergeAction, Severity,
};
use jidoka_domain::pipeline::Outcome;
use jidoka_factory_store::{Error, Findings, FindingsCommit, NewFinding};
use serde_json::Value;

use crate::layers::project_of;

/// Structured payload attached to an `agent_done` Event for gated review Steps or revisits.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DoneFindingsPayload {
    /// Newly reported Findings from this Step visit.
    pub findings: Vec<FindingReport>,
    /// Answers to previously open Findings, keyed by persisted Finding id.
    pub answers: BTreeMap<u64, FindingAnswer>,
    /// Commit SHA reviewed (persisted as `last_reviewed_head`).
    pub head_sha: Option<String>,
    /// Base commit SHA at the time of review (persisted as `base_head` for `git range-diff`).
    pub base_head: Option<String>,
    /// Declared post-merge human-only actions (each requires non-empty `why_only_human`).
    pub post_merge_actions: Vec<PostMergeAction>,
}

/// Reason a [`DoneFindingsPayload`] was refused.
#[derive(Debug)]
pub enum FindingsError {
    /// Invalid Finding, answer, or post-merge action payload.
    Invalid(String),
    /// One or more open blocking Findings were not answered on revisit.
    Unanswered {
        /// Ids of open blocking Findings missing from `answers`.
        missing_ids: Vec<u64>,
    },
    /// Underlying store failure.
    Store(Error),
}

impl From<Error> for FindingsError {
    fn from(error: Error) -> Self {
        Self::Store(error)
    }
}

fn validate_payload(payload: &DoneFindingsPayload) -> Result<(), FindingsError> {
    for finding in &payload.findings {
        finding
            .validate()
            .map_err(|msg| FindingsError::Invalid(msg.to_owned()))?;
    }
    for answer in payload.answers.values() {
        answer
            .validate()
            .map_err(|msg| FindingsError::Invalid(msg.to_owned()))?;
    }
    for action in &payload.post_merge_actions {
        action
            .validate()
            .map_err(|msg| FindingsError::Invalid(msg.to_owned()))?;
    }
    Ok(())
}

/// Pure read-only validation and atomic [`FindingsCommit`] planning for a Step `done` payload.
///
/// Validates findings/answers/post-merge actions, enforces that all open blocking Findings are
/// answered and that all answer IDs refer to open Findings, computes the mechanical gate outcome,
/// and builds the [`FindingsCommit`] to commit atomically inside [`Findings::advance_with_findings`].
///
/// # Errors
/// [`FindingsError`] on invalid payloads, unanswered open blocking Findings, or store failure.
pub fn plan_done_findings<S: Findings>(
    store: &S,
    issue: &str,
    step: &str,
    role: &str,
    gate: Option<&FindingGate>,
    payload: &DoneFindingsPayload,
    dispute_limit: u32,
) -> Result<(Option<Outcome>, FindingsCommit), FindingsError> {
    validate_payload(payload)?;
    let open = store.open_findings(issue, gate.map(|_| role))?;
    let missing_ids: Vec<u64> = open
        .iter()
        .filter(|f| f.blocking && !payload.answers.contains_key(&f.id))
        .map(|f| f.id)
        .collect();
    if !missing_ids.is_empty() {
        return Err(FindingsError::Unanswered { missing_ids });
    }
    let open_ids: BTreeSet<u64> = open.iter().map(|f| f.id).collect();
    for id in payload.answers.keys() {
        if !open_ids.contains(id) {
            return Err(FindingsError::Invalid(format!(
                "answer references unknown or already-closed Finding #{id}"
            )));
        }
    }
    let limit = dispute_limit.max(1);
    let mut commit = FindingsCommit::default();
    let mut remaining_blocking = false;
    for existing in &open {
        let Some(answer) = payload.answers.get(&existing.id) else {
            continue;
        };
        let is_owner = existing.role == role;
        let (next_status, next_bounce) = match answer {
            FindingAnswer::Fixed if is_owner => (FindingStatus::Fixed, existing.bounce_count),
            FindingAnswer::Withdrawn if is_owner => {
                (FindingStatus::Withdrawn, existing.bounce_count)
            }
            FindingAnswer::Fixed | FindingAnswer::Withdrawn => {
                (FindingStatus::Open, existing.bounce_count)
            }
            FindingAnswer::StillPresent
            | FindingAnswer::Disputed { .. }
            | FindingAnswer::OutOfScope { .. } => {
                (FindingStatus::Open, existing.bounce_count.saturating_add(1))
            }
        };
        commit.updates.push((existing.id, next_status, next_bounce));
        if next_status == FindingStatus::Open && existing.blocking {
            remaining_blocking = true;
            if next_bounce == limit
                && let Some(project) = project_of(issue)
            {
                let body = format!(
                    "Blocking Finding #{} on {issue} ({} at {}) reached dispute limit ({next_bounce}/{limit}): {}",
                    existing.id, existing.role, existing.location, existing.problem
                );
                commit.dispute_escalations.push((project.to_owned(), body));
            }
        }
    }
    for report in &payload.findings {
        let blocking = gate.is_some_and(|g| g.blocks(report));
        remaining_blocking |= blocking;
        commit.new_findings.push(NewFinding {
            issue: issue.to_owned(),
            step: step.to_owned(),
            role: role.to_owned(),
            categories: report.categories.clone(),
            severity: report.severity,
            location: report.location.clone(),
            problem: report.problem.clone(),
            fix: report.fix.clone(),
            blocking,
        });
    }
    let computed_outcome = gate.map(|_| {
        if remaining_blocking {
            Outcome("changes_requested".to_owned())
        } else {
            Outcome("approved".to_owned())
        }
    });
    if computed_outcome.as_ref().map(|o| o.0.as_str()) == Some("approved") {
        commit.close_non_blocking_step = Some(step.to_owned());
    }
    if let Some(head) = payload
        .head_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let base = payload
            .base_head
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        commit.review_head = Some((role.to_owned(), head.to_owned(), base));
    }
    commit
        .post_merge_actions
        .clone_from(&payload.post_merge_actions);
    Ok((computed_outcome, commit))
}

fn parse_optional_sha(body: &Value, key: &str) -> Result<Option<String>, String> {
    let Some(val) = body.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let s = val
        .as_str()
        .ok_or_else(|| format!("{key} must be a string"))?
        .trim();
    if !(7..=64).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{key} must be 7..=64 ASCII hex characters"));
    }
    Ok(Some(s.to_owned()))
}

fn parse_optional_json_str<'a>(body: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    let Some(val) = body.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    val.as_str()
        .map(Some)
        .ok_or_else(|| format!("{key} must be a JSON string"))
}

/// Parse an optional structured [`DoneFindingsPayload`] from an `agent_done` Event JSON body.
/// Returns `Ok(None)` when the Event carries no structured Findings, answers, review head, or post-merge actions.
///
/// # Errors
/// Description when any structured JSON field is malformed.
pub fn parse_event_payload(body: &Value) -> Result<Option<DoneFindingsPayload>, String> {
    let head_sha = parse_optional_sha(body, "head_sha")?;
    let base_head = parse_optional_sha(body, "base_head")?;
    let findings = parse_findings_json(parse_optional_json_str(body, "findings_json")?)?;
    let answers = parse_answers_json(parse_optional_json_str(body, "answers_json")?)?;
    let post_merge_actions =
        parse_post_merge_json(parse_optional_json_str(body, "post_merge_actions_json")?)?;
    if head_sha.is_none()
        && base_head.is_none()
        && findings.is_empty()
        && answers.is_empty()
        && post_merge_actions.is_empty()
    {
        return Ok(None);
    }
    Ok(Some(DoneFindingsPayload {
        findings,
        answers,
        head_sha,
        base_head,
        post_merge_actions,
    }))
}

fn parse_findings_json(raw: Option<&str>) -> Result<Vec<FindingReport>, String> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let arr: Vec<Value> = serde_json::from_str(raw).map_err(|e| format!("findings_json: {e}"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let categories = item
            .get("categories")
            .and_then(Value::as_array)
            .ok_or_else(|| "findings_json: categories must be an array".to_owned())?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "findings_json: category must be a string".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let severity = item
            .get("severity")
            .and_then(Value::as_str)
            .and_then(Severity::from_name)
            .ok_or_else(|| "findings_json: invalid severity".to_owned())?;
        out.push(FindingReport {
            categories,
            severity,
            location: item
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            problem: item
                .get("problem")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            fix: item
                .get("fix")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        });
    }
    Ok(out)
}

fn parse_answers_json(raw: Option<&str>) -> Result<BTreeMap<u64, FindingAnswer>, String> {
    let Some(raw) = raw else {
        return Ok(BTreeMap::new());
    };
    let map: serde_json::Map<String, Value> =
        serde_json::from_str(raw).map_err(|e| format!("answers_json: {e}"))?;
    let mut out = BTreeMap::new();
    for (id_str, val) in map {
        let id: u64 = id_str
            .parse()
            .map_err(|e| format!("answers_json: invalid Finding id {id_str:?}: {e}"))?;
        let answer = match val {
            Value::String(s) if s == "still_present" => FindingAnswer::StillPresent,
            Value::String(s) if s == "fixed" => FindingAnswer::Fixed,
            Value::String(s) if s == "withdrawn" => FindingAnswer::Withdrawn,
            Value::Object(obj) if obj.len() == 1 => {
                if let Some(reason) = obj.get("disputed").and_then(Value::as_str) {
                    FindingAnswer::Disputed {
                        reason: reason.to_owned(),
                    }
                } else if let Some(reason) = obj.get("out_of_scope").and_then(Value::as_str) {
                    FindingAnswer::OutOfScope {
                        reason: reason.to_owned(),
                    }
                } else {
                    return Err("answers_json: invalid answer object".to_owned());
                }
            }
            _ => return Err("answers_json: invalid answer value".to_owned()),
        };
        out.insert(id, answer);
    }
    Ok(out)
}

fn parse_post_merge_json(raw: Option<&str>) -> Result<Vec<PostMergeAction>, String> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let arr: Vec<Value> =
        serde_json::from_str(raw).map_err(|e| format!("post_merge_actions_json: {e}"))?;
    Ok(arr
        .into_iter()
        .map(|item| PostMergeAction {
            action: item
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            why_only_human: item
                .get("why_only_human")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
        .collect())
}

/// Default dispute limit re-exported for callers.
pub const DISPUTE_LIMIT: u32 = DEFAULT_DISPUTE_LIMIT;
