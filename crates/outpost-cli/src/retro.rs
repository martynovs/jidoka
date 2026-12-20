//! Offline read-only Outpost Session refusal-friction miner
//! ([ADR 0020](../../../docs/adr/0020-the-outpost-collects-each-session-from-the-agents-own-files.md)).

use std::collections::BTreeMap;

use jidoka_domain::retrospective::{RefusalPatternSummary, SessionStep, mine_refusal_friction};
use jidoka_outpost_store::{Error, Sessions};
use serde_json::{Value, json};

/// Parse a collected Agent Session JSONL stream (Claude Code, Codex, Pi, or `agy`) into normalized
/// [`SessionStep`] entries for refusal-friction analysis.
#[must_use]
pub fn parse_session_steps(jsonl: &str) -> Vec<SessionStep> {
    let mut steps = Vec::new();
    let mut tool_ids: BTreeMap<String, String> = BTreeMap::new();
    for line in jsonl.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Unwrap Claude Code / Pi `{"message": {...}}` and Codex `{"payload": {...}}` envelopes.
        if let Some(msg) = val.get("message").filter(|v| v.is_object()) {
            extract_line_steps(msg, &mut tool_ids, &mut steps);
        } else if let Some(payload) = val.get("payload").filter(|v| v.is_object()) {
            extract_line_steps(payload, &mut tool_ids, &mut steps);
        } else {
            extract_line_steps(&val, &mut tool_ids, &mut steps);
        }
    }
    steps
}

fn extract_line_steps(
    val: &Value,
    tool_ids: &mut BTreeMap<String, String>,
    steps: &mut Vec<SessionStep>,
) {
    let role = val.get("role").and_then(Value::as_str).unwrap_or_default();
    let kind = val.get("type").and_then(Value::as_str).unwrap_or_default();

    if role == "assistant" || kind == "assistant" {
        steps.push(SessionStep::AssistantTurn);
    }

    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        for block in arr {
            extract_content_block(block, tool_ids, steps);
        }
    }
    if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let tool = call
                .get("name")
                .or_else(|| call.get("function").and_then(|f| f.get("name")))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !tool.is_empty() {
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    tool_ids.insert(id.to_owned(), tool.to_owned());
                }
                steps.push(SessionStep::ToolCall {
                    tool: tool.to_owned(),
                });
            }
        }
    }

    if matches!(kind, "tool_use" | "tool_call" | "function_call")
        && let Some(tool) = val.get("name").and_then(Value::as_str)
    {
        if let Some(id) = val
            .get("id")
            .or_else(|| val.get("call_id"))
            .and_then(Value::as_str)
        {
            tool_ids.insert(id.to_owned(), tool.to_owned());
        }
        steps.push(SessionStep::ToolCall {
            tool: tool.to_owned(),
        });
    }

    if matches!(kind, "tool_result" | "function_call_output")
        || matches!(role, "tool" | "toolResult")
    {
        let tool = resolve_result_tool(val, tool_ids);
        let message = extract_text(
            val.get("content")
                .or_else(|| val.get("result"))
                .or_else(|| val.get("output")),
        );
        let is_error = is_error_result(val, &message);
        push_tool_result(tool, is_error, message, steps);
    }
}

fn extract_content_block(
    block: &Value,
    tool_ids: &mut BTreeMap<String, String>,
    steps: &mut Vec<SessionStep>,
) {
    let btype = block
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(btype, "tool_use" | "toolCall")
        && let Some(tool) = block.get("name").and_then(Value::as_str)
    {
        if let Some(id) = block.get("id").and_then(Value::as_str) {
            tool_ids.insert(id.to_owned(), tool.to_owned());
        }
        steps.push(SessionStep::ToolCall {
            tool: tool.to_owned(),
        });
    } else if btype == "tool_result" {
        let tool = resolve_result_tool(block, tool_ids);
        let message = extract_text(block.get("content"));
        let is_error = is_error_result(block, &message);
        push_tool_result(tool, is_error, message, steps);
    }
}

fn resolve_result_tool(val: &Value, tool_ids: &BTreeMap<String, String>) -> String {
    val.get("name")
        .or_else(|| val.get("toolName"))
        .or_else(|| val.get("tool_name"))
        .or_else(|| val.get("tool"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            val.get("tool_use_id")
                .or_else(|| val.get("call_id"))
                .and_then(Value::as_str)
                .and_then(|id| tool_ids.get(id).cloned())
        })
        .unwrap_or_default()
}

fn push_tool_result(tool: String, is_error: bool, message: String, steps: &mut Vec<SessionStep>) {
    if message.contains("done refused:") {
        steps.push(SessionStep::DoneRefusal { message });
    } else {
        steps.push(SessionStep::ToolResult {
            tool,
            is_error,
            message,
        });
    }
}

fn is_error_result(val: &Value, message: &str) -> bool {
    val.get("is_error")
        .or_else(|| val.get("isError"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || val
            .get("error")
            .is_some_and(|e| !matches!(e, Value::Null | Value::Bool(false)))
        || message.contains("-32602")
}

fn extract_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().or_else(|| v.get("text").and_then(Value::as_str)))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Mine refusal friction across all collected Sessions in the Outpost store.
///
/// # Errors
/// [`Error`] if reading the Outpost store fails.
pub fn mine_sessions_from_store(
    store: &impl Sessions,
) -> Result<Vec<RefusalPatternSummary>, Error> {
    let list = store.list_sessions()?;
    let mut parsed = Vec::with_capacity(list.len());
    for rec in list {
        let content = store.session_content(&rec.worker)?;
        let steps = parse_session_steps(&content);
        parsed.push((rec.worker.0, steps));
    }
    Ok(mine_refusal_friction(&parsed))
}

/// Format ranked refusal-friction patterns as JSON or human-readable text.
#[must_use]
pub fn render_friction(patterns: &[RefusalPatternSummary], as_json: bool) -> String {
    if as_json {
        let items: Vec<Value> = patterns
            .iter()
            .map(|p| {
                json!({
                    "pattern": p.pattern,
                    "occurrences": p.occurrences,
                    "total_recovery_turns": p.total_recovery_turns,
                    "total_recovery_tool_calls": p.total_recovery_tool_calls,
                    "sample_message": p.sample_message,
                    "workers": p.workers,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_owned());
    }
    if patterns.is_empty() {
        return "No refusal friction recorded across collected Sessions.\n".to_owned();
    }
    let lines: Vec<String> = patterns
        .iter()
        .map(|p| {
            format!(
                "{} occurrences={} recovery_turns={} recovery_tool_calls={} sample={:?}",
                p.pattern,
                p.occurrences,
                p.total_recovery_turns,
                p.total_recovery_tool_calls,
                p.sample_message
            )
        })
        .collect();
    format!("{}\n", lines.join("\n"))
}
