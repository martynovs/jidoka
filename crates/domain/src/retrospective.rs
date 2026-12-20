//! Pure offline retrospective analyzers:
//! 1. **Miss Deriver**: scans recorded Factory Events for Coordinator decisions that did not
//!    escalate and were followed within 24 hours on the same issue by a Failure, revert, or human
//!    Input.
//! 2. **Session refusal-friction miner**: scans collected Agent Sessions for refused MCP calls and
//!    refused `done` reports, measuring recovery turns and tool calls spent.

use std::collections::{BTreeMap, BTreeSet};

/// Default Miss Deriver window: 24 hours in milliseconds.
pub const DEFAULT_MISS_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// Downstream outcome that flags a non-escalated Coordinator decision as a candidate miss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissTriggerKind {
    /// A Failure recorded on a Worker for the same issue.
    Failure {
        /// Failure kind (e.g. `"silent"`, `"wrq_unavailable"`).
        kind: String,
    },
    /// A human `Input` sent to the same issue.
    HumanInput,
    /// A revert Event recorded for the same issue.
    Revert {
        /// Event kind or detail describing the revert.
        detail: String,
    },
}

/// Normalized Factory Event input to [`derive_misses`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissInputEvent {
    /// A Coordinator replied to a Worker request.
    CoordinatorDecision {
        /// Factory Event sequence number.
        event_seq: u64,
        /// Replied Message id.
        message_id: u64,
        /// Issue id (`project#number`).
        issue: String,
        /// Project name.
        project: String,
        /// Decision timestamp in milliseconds.
        at: i64,
        /// Short summary of the Coordinator's decision.
        summary: String,
    },
    /// An Escalation Message referring to a Worker request.
    Escalation {
        /// Escalation Message id.
        message_id: u64,
        /// Referenced Worker request Message id, if set.
        refers_id: Option<u64>,
    },
    /// A downstream Failure, human Input, or revert on `issue`.
    IssueTrigger {
        /// Factory Event sequence number.
        event_seq: u64,
        /// Issue id (`project#number`).
        issue: String,
        /// Trigger timestamp in milliseconds.
        at: i64,
        /// What happened after the decision.
        trigger: MissTriggerKind,
    },
}

/// A candidate missed escalation derived offline from recorded Factory Events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissCandidate {
    /// Factory Event sequence of the Coordinator decision.
    pub decision_event_seq: u64,
    /// Message id of the Coordinator decision.
    pub message_id: u64,
    /// Issue id (`project#number`).
    pub issue: String,
    /// Project name.
    pub project: String,
    /// Timestamp when the Coordinator decided (ms).
    pub decided_at: i64,
    /// Factory Event sequence of the downstream trigger.
    pub trigger_event_seq: u64,
    /// Downstream trigger kind.
    pub trigger: MissTriggerKind,
    /// Timestamp of the downstream trigger (ms).
    pub trigger_at: i64,
    /// Elapsed milliseconds between decision and trigger.
    pub delay_ms: i64,
    /// Summary of the Coordinator decision.
    pub summary: String,
}

/// Identify every Coordinator decision that did not escalate and was followed within `window_ms`
/// on the same issue by a Failure, revert, or human Input.
#[must_use]
pub fn derive_misses(events: &[MissInputEvent], window_ms: i64) -> Vec<MissCandidate> {
    let mut escalated: BTreeSet<u64> = BTreeSet::new();
    let mut decisions = Vec::new();
    let mut triggers_by_issue: BTreeMap<&str, Vec<(u64, i64, &MissTriggerKind)>> = BTreeMap::new();

    for event in events {
        match event {
            MissInputEvent::Escalation {
                message_id,
                refers_id,
            } => {
                escalated.insert(*message_id);
                if let Some(ref_id) = refers_id {
                    escalated.insert(*ref_id);
                }
            }
            MissInputEvent::CoordinatorDecision { .. } => decisions.push(event),
            MissInputEvent::IssueTrigger {
                event_seq,
                issue,
                at,
                trigger,
            } => {
                triggers_by_issue
                    .entry(issue.as_str())
                    .or_default()
                    .push((*event_seq, *at, trigger));
            }
        }
    }

    let mut misses = Vec::new();
    for event in decisions {
        let MissInputEvent::CoordinatorDecision {
            event_seq,
            message_id,
            issue,
            project,
            at: decided_at,
            summary,
        } = event
        else {
            continue;
        };
        if escalated.contains(message_id) {
            continue;
        }
        let Some(triggers) = triggers_by_issue.get(issue.as_str()) else {
            continue;
        };
        for &(trigger_seq, trigger_at, trigger) in triggers {
            if trigger_at >= *decided_at && trigger_at.saturating_sub(*decided_at) <= window_ms {
                misses.push(MissCandidate {
                    decision_event_seq: *event_seq,
                    message_id: *message_id,
                    issue: issue.clone(),
                    project: project.clone(),
                    decided_at: *decided_at,
                    trigger_event_seq: trigger_seq,
                    trigger: trigger.clone(),
                    trigger_at,
                    delay_ms: trigger_at.saturating_sub(*decided_at),
                    summary: summary.clone(),
                });
            }
        }
    }

    misses.sort_by_key(|m| (m.decided_at, m.decision_event_seq, m.trigger_event_seq));
    misses
}

/// One normalized step extracted from a collected Agent Session JSONL file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStep {
    /// An assistant message/turn.
    AssistantTurn,
    /// A tool invocation by the Agent.
    ToolCall {
        /// Tool name (e.g. `"done"`, `"ask"`, `"push"`).
        tool: String,
    },
    /// A tool result returned to the Agent.
    ToolResult {
        /// Tool name (may be empty if the Session format omits it on results).
        tool: String,
        /// Whether the tool call returned an error / refusal.
        is_error: bool,
        /// Result text or error message.
        message: String,
    },
    /// A Factory `"done refused:"` Reply observed in the Session (e.g. from `inbox`).
    DoneRefusal {
        /// Refusal text.
        message: String,
    },
}

/// Aggregated recovery friction for one refusal pattern across collected Sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalPatternSummary {
    /// Normalized refusal pattern identifier (e.g. `"done:missing_evidence"`).
    pub pattern: String,
    /// Number of times this refusal pattern occurred.
    pub occurrences: u64,
    /// Total assistant turns spent recovering after this refusal pattern.
    pub total_recovery_turns: u64,
    /// Total tool calls spent recovering after this refusal pattern.
    pub total_recovery_tool_calls: u64,
    /// Representative refusal message.
    pub sample_message: String,
    /// Distinct Worker identifiers that hit this refusal pattern.
    pub workers: Vec<String>,
}

/// Classify a refused MCP tool call or `done` refusal into a stable pattern key.
#[must_use]
pub fn classify_refusal(tool: &str, message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.contains("done refused:") || tool.eq_ignore_ascii_case("done") {
        let done_rules = [
            ("wrq job", "done:evidence_mismatch"),
            ("unanswered", "done:findings_invalid"),
            ("finding", "done:findings_invalid"),
            ("outcome", "done:invalid_outcome"),
            ("pipeline", "done:unknown_pipeline"),
            ("evidence", "done:invalid_evidence_arg"),
        ];
        for (needle, label) in done_rules {
            if lower.contains(needle) {
                return label.to_owned();
            }
        }
        return "done:refused".to_owned();
    }
    let clean_tool = if tool.is_empty() { "unknown" } else { tool };
    let suffix = if lower.contains("has no tool") || lower.contains("unknown tool") {
        "ungranted_tool"
    } else if ["must be", "missing", "invalid", "required"]
        .iter()
        .any(|k| lower.contains(k))
    {
        "invalid_args"
    } else {
        "refused"
    };
    format!("mcp:{clean_tool}:{suffix}")
}

struct ActiveRefusal {
    tool: String,
    pattern: String,
    sample_message: String,
    turns: u64,
    tool_calls: u64,
}

struct PatternAcc {
    occurrences: u64,
    total_recovery_turns: u64,
    total_recovery_tool_calls: u64,
    sample_message: String,
    workers: BTreeSet<String>,
}

/// Scan collected Sessions for refused MCP calls and refused `done` reports, measuring follow-up
/// recovery turns and tool calls and ranking patterns by total recovery effort.
#[must_use]
pub fn mine_refusal_friction(
    sessions: &[(String, Vec<SessionStep>)],
) -> Vec<RefusalPatternSummary> {
    let mut acc: BTreeMap<String, PatternAcc> = BTreeMap::new();

    for (worker, steps) in sessions {
        let mut active: Option<ActiveRefusal> = None;
        for step in steps {
            apply_session_step(&mut acc, worker, &mut active, step);
        }
        if let Some(prev) = active.take() {
            record_friction(&mut acc, worker, prev);
        }
    }

    let mut out: Vec<RefusalPatternSummary> = acc
        .into_iter()
        .map(|(pattern, data)| RefusalPatternSummary {
            pattern,
            occurrences: data.occurrences,
            total_recovery_turns: data.total_recovery_turns,
            total_recovery_tool_calls: data.total_recovery_tool_calls,
            sample_message: data.sample_message,
            workers: data.workers.into_iter().collect(),
        })
        .collect();
    out.sort_by(|a, b| {
        b.total_recovery_turns
            .cmp(&a.total_recovery_turns)
            .then_with(|| {
                b.total_recovery_tool_calls
                    .cmp(&a.total_recovery_tool_calls)
            })
            .then_with(|| b.occurrences.cmp(&a.occurrences))
            .then_with(|| a.pattern.cmp(&b.pattern))
    });
    out
}

fn open_refusal(
    acc: &mut BTreeMap<String, PatternAcc>,
    worker: &str,
    active: &mut Option<ActiveRefusal>,
    tool: &str,
    message: &str,
) {
    if let Some(prev) = active.take() {
        record_friction(acc, worker, prev);
    }
    *active = Some(ActiveRefusal {
        tool: tool.to_owned(),
        pattern: classify_refusal(tool, message),
        sample_message: truncate_sample(message),
        turns: 0,
        tool_calls: 0,
    });
}

fn apply_session_step(
    acc: &mut BTreeMap<String, PatternAcc>,
    worker: &str,
    active: &mut Option<ActiveRefusal>,
    step: &SessionStep,
) {
    match step {
        SessionStep::AssistantTurn => {
            if let Some(cur) = active.as_mut() {
                cur.turns = cur.turns.saturating_add(1);
            }
        }
        SessionStep::ToolCall { .. } => {
            if let Some(cur) = active.as_mut() {
                cur.tool_calls = cur.tool_calls.saturating_add(1);
            }
        }
        SessionStep::ToolResult {
            tool,
            is_error: false,
            message,
        } => {
            if message.contains("done refused:") {
                open_refusal(acc, worker, active, "done", message);
            } else if active
                .as_ref()
                .is_some_and(|cur| !tool.is_empty() && cur.tool.eq_ignore_ascii_case(tool))
                && let Some(prev) = active.take()
            {
                record_friction(acc, worker, prev);
            }
        }
        SessionStep::ToolResult {
            tool,
            is_error: true,
            message,
        } => open_refusal(acc, worker, active, tool, message),
        SessionStep::DoneRefusal { message } => open_refusal(acc, worker, active, "done", message),
    }
}

fn record_friction(acc: &mut BTreeMap<String, PatternAcc>, worker: &str, item: ActiveRefusal) {
    let entry = acc.entry(item.pattern).or_insert_with(|| PatternAcc {
        occurrences: 0,
        total_recovery_turns: 0,
        total_recovery_tool_calls: 0,
        sample_message: item.sample_message,
        workers: BTreeSet::new(),
    });
    entry.occurrences = entry.occurrences.saturating_add(1);
    entry.total_recovery_turns = entry.total_recovery_turns.saturating_add(item.turns);
    entry.total_recovery_tool_calls = entry
        .total_recovery_tool_calls
        .saturating_add(item.tool_calls);
    entry.workers.insert(worker.to_owned());
}

fn truncate_sample(message: &str) -> String {
    let line = message.lines().next().unwrap_or("").trim();
    if line.chars().count() <= 160 {
        line.to_owned()
    } else {
        let mut s: String = line.chars().take(157).collect();
        s.push_str("...");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_misses_within_window_and_skips_escalated_or_late() {
        let hour = 3_600_000_i64;
        let events = vec![
            MissInputEvent::CoordinatorDecision {
                event_seq: 1,
                message_id: 10,
                issue: "p#1".to_owned(),
                project: "p".to_owned(),
                at: 10 * hour,
                summary: "proceed without human".to_owned(),
            },
            MissInputEvent::CoordinatorDecision {
                event_seq: 2,
                message_id: 11,
                issue: "p#1".to_owned(),
                project: "p".to_owned(),
                at: 10 * hour,
                summary: "escalated decision".to_owned(),
            },
            MissInputEvent::Escalation {
                message_id: 12,
                refers_id: Some(11),
            },
            // Within 24h on p#1 -> miss for message 10 only.
            MissInputEvent::IssueTrigger {
                event_seq: 3,
                issue: "p#1".to_owned(),
                at: 13 * hour,
                trigger: MissTriggerKind::Failure {
                    kind: "silent".to_owned(),
                },
            },
            // Within 24h human Input on p#1 -> miss for message 10.
            MissInputEvent::IssueTrigger {
                event_seq: 4,
                issue: "p#1".to_owned(),
                at: 20 * hour,
                trigger: MissTriggerKind::HumanInput,
            },
            // Beyond 24h -> ignored.
            MissInputEvent::IssueTrigger {
                event_seq: 5,
                issue: "p#1".to_owned(),
                at: 35 * hour,
                trigger: MissTriggerKind::Revert {
                    detail: "reverted".to_owned(),
                },
            },
            // Different issue -> ignored.
            MissInputEvent::IssueTrigger {
                event_seq: 6,
                issue: "p#2".to_owned(),
                at: 11 * hour,
                trigger: MissTriggerKind::HumanInput,
            },
        ];

        let misses = derive_misses(&events, DEFAULT_MISS_WINDOW_MS);
        assert_eq!(misses.len(), 2);
        assert_eq!(misses[0].message_id, 10);
        assert_eq!(misses[0].delay_ms, 3 * hour);
        assert_eq!(misses[1].message_id, 10);
        assert_eq!(misses[1].trigger, MissTriggerKind::HumanInput);
    }

    #[test]
    fn mines_and_ranks_refusal_friction_patterns() {
        let s1 = vec![
            SessionStep::DoneRefusal {
                message: "done refused: missing required wrq job `gate`".to_owned(),
            },
            SessionStep::AssistantTurn,
            SessionStep::ToolCall {
                tool: "bash".to_owned(),
            },
            SessionStep::AssistantTurn,
            SessionStep::ToolCall {
                tool: "done".to_owned(),
            },
            SessionStep::ToolResult {
                tool: "done".to_owned(),
                is_error: false,
                message: "ok".to_owned(),
            },
            SessionStep::ToolResult {
                tool: "ask".to_owned(),
                is_error: true,
                message: "question must be non-empty".to_owned(),
            },
            SessionStep::AssistantTurn,
            SessionStep::ToolCall {
                tool: "ask".to_owned(),
            },
            SessionStep::ToolResult {
                tool: "ask".to_owned(),
                is_error: false,
                message: "sent".to_owned(),
            },
            // Unresolved refusal at end of Session with a >160-char message (hits truncation + session-end flush).
            SessionStep::ToolResult {
                tool: "push".to_owned(),
                is_error: true,
                message: "x".repeat(200),
            },
        ];
        let ranked = mine_refusal_friction(&[("w1".to_owned(), s1)]);
        assert_eq!(ranked.len(), 3);
        assert!(ranked.iter().any(|p| p.sample_message.ends_with("...")));
        assert_eq!(ranked[0].pattern, "done:evidence_mismatch");
        assert_eq!(ranked[0].total_recovery_turns, 2);
        assert_eq!(ranked[0].total_recovery_tool_calls, 2);
        assert_eq!(ranked[1].pattern, "mcp:ask:invalid_args");
        assert_eq!(ranked[1].total_recovery_turns, 1);

        assert_eq!(
            classify_refusal("done", "done refused: unanswered findings"),
            "done:findings_invalid"
        );
        assert_eq!(
            classify_refusal("done", "done refused: unknown pipeline"),
            "done:unknown_pipeline"
        );
        assert_eq!(
            classify_refusal("done", "done refused: invalid outcome"),
            "done:invalid_outcome"
        );
        assert_eq!(
            classify_refusal("done", "done refused: bad evidence"),
            "done:invalid_evidence_arg"
        );
        assert_eq!(classify_refusal("done", "other"), "done:refused");
        assert_eq!(
            classify_refusal("push", "this Agent has no tool push"),
            "mcp:push:ungranted_tool"
        );
        assert_eq!(classify_refusal("", "blocked"), "mcp:unknown:refused");
    }
}
