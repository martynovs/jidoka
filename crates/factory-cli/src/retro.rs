//! Offline read-only Factory retrospective analyzers:
//! - Miss Deriver over recorded Factory Events
//! - Usage aggregation over recorded `worker_usage` rows and placed Workers ([ADR 0014](../../../docs/adr/0014-agents-report-usage-and-telemetry-over-opentelemetry.md))

use std::collections::BTreeMap;

use jidoka_domain::failure::Thing;
use jidoka_domain::message::{Inbox, Kind, Sender};
use jidoka_domain::retrospective::{MissCandidate, MissInputEvent, MissTriggerKind, derive_misses};
use jidoka_domain::usage::{TokenTotals, UsageBucket, UsageReport, UsageStatus, aggregate_usage};
use jidoka_factory_store::{Error, Event, FailureId, Failures, MessageId, Messages, Store, Usage};
use serde_json::{Value, json};

const EVENT_PAGE: u32 = 500;

/// Derive candidate missed escalations read-only from recorded Factory Events, resolving real
/// Message and Failure records from the Factory store.
///
/// # Errors
/// [`Error`] if reading the Factory store fails.
pub fn derive_misses_from_store(
    store: &(impl Store + Messages + Failures),
    window_ms: i64,
) -> Result<Vec<MissCandidate>, Error> {
    let mut events = Vec::new();
    let mut cursor = 0_u64;
    loop {
        let page = store.events(cursor, EVENT_PAGE)?;
        if page.is_empty() {
            break;
        }
        if let Some(last) = page.last() {
            if last.seq <= cursor {
                break;
            }
            cursor = last.seq;
        }
        events.extend(page);
    }
    let inputs = extract_miss_inputs(store, &events)?;
    Ok(derive_misses(&inputs, window_ms))
}

fn extract_miss_inputs(
    store: &(impl Store + Messages + Failures),
    events: &[Event],
) -> Result<Vec<MissInputEvent>, Error> {
    let mut worker_issue: BTreeMap<String, String> = BTreeMap::new();
    let mut inputs = Vec::new();

    for ev in events {
        if let Ok(body) = serde_json::from_str::<Value>(&ev.body) {
            match ev.kind.as_str() {
                "worker_placed" | "worker_superseded" => {
                    record_worker_issue(&body, &mut worker_issue);
                }
                "message_sent" => handle_message_sent(store, ev, &body, &mut inputs)?,
                "message_replied" => handle_message_replied(store, ev, &body, &mut inputs)?,
                "failure_reported" => {
                    handle_failure_reported(store, ev, &body, &worker_issue, &mut inputs)?;
                }
                kind if kind.contains("revert") => record_revert(ev, &body, kind, &mut inputs),
                _ => {}
            }
        }
    }
    Ok(inputs)
}

fn record_worker_issue(body: &Value, worker_issue: &mut BTreeMap<String, String>) {
    if let (Some(worker), Some(issue)) = (
        body.get("worker").and_then(Value::as_str),
        body.get("issue").and_then(Value::as_str),
    ) {
        worker_issue.insert(worker.to_owned(), issue.to_owned());
    }
}

fn record_revert(ev: &Event, body: &Value, kind: &str, inputs: &mut Vec<MissInputEvent>) {
    if let Some(issue) = body.get("issue").and_then(Value::as_str) {
        inputs.push(MissInputEvent::IssueTrigger {
            event_seq: ev.seq,
            issue: issue.to_owned(),
            at: ev.at,
            trigger: MissTriggerKind::Revert {
                detail: kind.to_owned(),
            },
        });
    }
}

fn issue_of_message(msg: &jidoka_factory_store::Message) -> Option<&str> {
    match (&msg.from, &msg.inbox) {
        (Some(Sender::Agent { issue, .. } | Sender::Step { issue, .. }), _)
        | (_, Inbox::Agent { issue, .. }) => Some(issue.as_str()),
        _ => None,
    }
}

fn handle_message_sent(
    store: &impl Messages,
    ev: &Event,
    body: &Value,
    inputs: &mut Vec<MissInputEvent>,
) -> Result<(), Error> {
    let Some(id) = body.get("id").and_then(Value::as_u64) else {
        return Ok(());
    };
    let Some(msg) = store.message(MessageId(id))? else {
        return Ok(());
    };
    match msg.kind {
        Kind::Escalation => {
            inputs.push(MissInputEvent::Escalation {
                message_id: id,
                refers_id: msg.refers.map(|r| r.0),
            });
        }
        Kind::Input => {
            if let Some(issue) = issue_of_message(&msg) {
                inputs.push(MissInputEvent::IssueTrigger {
                    event_seq: ev.seq,
                    issue: issue.to_owned(),
                    at: ev.at,
                    trigger: MissTriggerKind::HumanInput,
                });
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_message_replied(
    store: &impl Messages,
    ev: &Event,
    body: &Value,
    inputs: &mut Vec<MissInputEvent>,
) -> Result<(), Error> {
    // Coordinator replies have `user: null` (human replies carry a User id).
    if body.get("user").is_some_and(|v| !v.is_null()) {
        return Ok(());
    }
    if let Some(id) = body.get("id").and_then(Value::as_u64)
        && let Some(msg) = store.message(MessageId(id))?
        && msg.kind == Kind::DecisionRequest
        && msg.inbox == Inbox::Coordinator
        && let Some(issue) = issue_of_message(&msg)
    {
        let delivered_body = match body.get("delivered").and_then(Value::as_u64) {
            Some(did) => store.message(MessageId(did))?.map(|m| m.body),
            None => None,
        };
        let summary = delivered_body
            .as_deref()
            .unwrap_or(&msg.body)
            .lines()
            .next()
            .unwrap_or("")
            .to_owned();
        inputs.push(MissInputEvent::CoordinatorDecision {
            event_seq: ev.seq,
            message_id: id,
            issue: issue.to_owned(),
            project: msg.project.unwrap_or_default(),
            at: ev.at,
            summary,
        });
    }
    Ok(())
}

fn handle_failure_reported(
    store: &impl Failures,
    ev: &Event,
    body: &Value,
    worker_issue: &BTreeMap<String, String>,
    inputs: &mut Vec<MissInputEvent>,
) -> Result<(), Error> {
    if let Some(id) = body.get("id").and_then(Value::as_u64)
        && let Some(failure) = store.failure(FailureId(id))?
        && failure.subject.thing == Thing::Worker
        && let Some(issue) = worker_issue.get(&failure.subject.name)
    {
        inputs.push(MissInputEvent::IssueTrigger {
            event_seq: ev.seq,
            issue: issue.clone(),
            at: ev.at,
            trigger: MissTriggerKind::Failure { kind: failure.kind },
        });
    }
    Ok(())
}

/// Format derived Miss candidates as JSON or human-readable text.
#[must_use]
pub fn render_misses(misses: &[MissCandidate], as_json: bool) -> String {
    if as_json {
        let items: Vec<Value> = misses
            .iter()
            .map(|m| {
                let trigger = match &m.trigger {
                    MissTriggerKind::Failure { kind } => format!("failure:{kind}"),
                    MissTriggerKind::HumanInput => "human_input".to_owned(),
                    MissTriggerKind::Revert { detail } => format!("revert:{detail}"),
                };
                json!({
                    "decision_event_seq": m.decision_event_seq,
                    "message_id": m.message_id,
                    "issue": m.issue,
                    "project": m.project,
                    "decided_at": m.decided_at,
                    "trigger_event_seq": m.trigger_event_seq,
                    "trigger": trigger,
                    "trigger_at": m.trigger_at,
                    "delay_ms": m.delay_ms,
                    "summary": m.summary,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_owned());
    }
    if misses.is_empty() {
        return "No candidate missed escalations found.\n".to_owned();
    }
    let lines: Vec<String> = misses
        .iter()
        .map(|m| {
            let trigger = match &m.trigger {
                MissTriggerKind::Failure { kind } => format!("failure({kind})"),
                MissTriggerKind::HumanInput => "human_input".to_owned(),
                MissTriggerKind::Revert { detail } => format!("revert({detail})"),
            };
            format!(
                "{} msg#{} -> {} (+{}ms): {}",
                m.issue, m.message_id, trigger, m.delay_ms, m.summary
            )
        })
        .collect();
    format!("{}\n", lines.join("\n"))
}

/// Aggregate recorded Usage against placed Workers from the Factory store.
///
/// # Errors
/// [`Error`] if reading the Factory store fails.
pub fn aggregate_usage_from_store(
    store: &impl Usage,
    project: Option<&str>,
    issue: Option<&str>,
) -> Result<UsageReport, Error> {
    let workers = store.placed_workers(project, issue)?;
    let records = store.usage_records(project, issue)?;
    Ok(aggregate_usage(&workers, &records))
}

fn totals_json(t: &TokenTotals) -> Value {
    json!({
        "input_tokens": t.input_tokens,
        "output_tokens": t.output_tokens,
        "cache_read_tokens": t.cache_read_tokens,
        "cache_creation_tokens": t.cache_creation_tokens,
        "total_tokens": t.total_tokens(),
        "calls": t.calls,
    })
}

fn bucket_json(b: &UsageBucket) -> Value {
    json!({
        "known_workers": b.known_workers,
        "unknown_workers": b.unknown_workers,
        "total_tokens": b.has_known_usage().then(|| b.totals.total_tokens()),
    })
}

/// Format a [`UsageReport`] as JSON or human-readable text.
#[must_use]
pub fn render_usage(report: &UsageReport, as_json: bool) -> String {
    if as_json {
        render_usage_json(report)
    } else {
        render_usage_text(report)
    }
}

fn render_usage_json(report: &UsageReport) -> String {
    let workers: Vec<Value> = report
        .workers
        .iter()
        .map(|w| match &w.status {
            UsageStatus::Known { totals, by_model } => {
                let models: BTreeMap<&str, Value> = by_model
                    .iter()
                    .map(|(m, t)| (m.as_str(), totals_json(t)))
                    .collect();
                json!({
                    "worker": w.worker,
                    "issue": w.issue,
                    "role": w.role,
                    "project": w.project,
                    "status": "known",
                    "input_tokens": totals.input_tokens,
                    "output_tokens": totals.output_tokens,
                    "cache_read_tokens": totals.cache_read_tokens,
                    "cache_creation_tokens": totals.cache_creation_tokens,
                    "calls": totals.calls,
                    "by_model": models,
                })
            }
            UsageStatus::Unknown { reason } => json!({
                "worker": w.worker,
                "issue": w.issue,
                "role": w.role,
                "project": w.project,
                "status": "unknown",
                "reason": reason,
            }),
        })
        .collect();
    let by_issue: BTreeMap<&str, Value> = report
        .by_issue
        .iter()
        .map(|(k, b)| (k.as_str(), bucket_json(b)))
        .collect();
    let by_role: BTreeMap<&str, Value> = report
        .by_role
        .iter()
        .map(|(k, b)| (k.as_str(), bucket_json(b)))
        .collect();
    let by_project: BTreeMap<&str, Value> = report
        .by_project
        .iter()
        .map(|(k, b)| (k.as_str(), bucket_json(b)))
        .collect();
    let by_model: BTreeMap<&str, Value> = report
        .by_model
        .iter()
        .map(|(k, t)| (k.as_str(), totals_json(t)))
        .collect();
    serde_json::to_string_pretty(&json!({
        "workers": workers,
        "by_issue": by_issue,
        "by_role": by_role,
        "by_project": by_project,
        "by_model": by_model,
    }))
    .unwrap_or_else(|_| "{}".to_owned())
}

fn render_usage_text(report: &UsageReport) -> String {
    if report.workers.is_empty() {
        return "No Workers recorded.\n".to_owned();
    }
    let mut lines: Vec<String> = report
        .workers
        .iter()
        .map(|w| match &w.status {
            UsageStatus::Known { totals, .. } => format!(
                "{} ({} / {}) tokens={} (in={} out={} cache_r={} cache_c={} calls={})",
                w.worker,
                w.issue,
                w.role,
                totals.total_tokens(),
                totals.input_tokens,
                totals.output_tokens,
                totals.cache_read_tokens,
                totals.cache_creation_tokens,
                totals.calls
            ),
            UsageStatus::Unknown { reason } => {
                format!(
                    "{} ({} / {}) usage=unknown ({reason})",
                    w.worker, w.issue, w.role
                )
            }
        })
        .collect();
    for (role, bucket) in &report.by_role {
        let tok = if bucket.has_known_usage() {
            bucket.totals.total_tokens().to_string()
        } else {
            "unknown".to_owned()
        };
        lines.push(format!(
            "role:{role} tokens={tok} known={} unknown={}",
            bucket.known_workers,
            bucket.unknown_workers.len()
        ));
    }
    for (model, totals) in &report.by_model {
        lines.push(format!(
            "model:{model} tokens={} calls={}",
            totals.total_tokens(),
            totals.calls
        ));
    }
    format!("{}\n", lines.join("\n"))
}
