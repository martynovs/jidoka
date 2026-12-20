//! Outpost-local Run watchdogs: content-hashed interleaved spin-loop breaker, bounded
//! Worktree mtime check, Pi failed-thinking block stripping, and startup-dialog detection.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jidoka_domain::run_watchdogs::{ProviderFault, classify_provider_error};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// Consecutive/interleaved identical failed tool completions that trigger a steering nudge.
pub const FAIL_STREAK_LIMIT: u32 = 3;

/// Consecutive/interleaved identical succeeding tool completions that trigger a steering nudge.
pub const PASS_STREAK_LIMIT: u32 = 10;

/// Maximum distinct tool-call digests retained per Worker to bound memory over long Runs.
const MAX_TRACKED_DIGESTS: usize = 1024;

/// Spin-loop breaker trigger metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpinTrigger {
    /// Repeated tool name.
    pub tool_name: String,
    /// Number of identical completions observed.
    pub count: u32,
    /// Whether the repeated completion was an error.
    pub is_error: bool,
}

/// Content-hashed interleaved tool-call repetition detector (`A -> B -> A -> B -> A`).
/// Retains only bounded SHA-256 digests and counts — never raw tool output buffers.
#[derive(Debug, Default, Clone)]
pub struct SpinLoopDetector {
    counts: BTreeMap<[u8; 32], u32>,
    order: VecDeque<[u8; 32]>,
}

impl SpinLoopDetector {
    /// Record one completed tool call and return `Some(SpinTrigger)` if its digest hits
    /// the asymmetric threshold (`3` for errors, `10` for successes).
    pub fn observe(
        &mut self,
        tool_name: &str,
        args: &Value,
        result_text: &str,
        is_error: bool,
    ) -> Option<SpinTrigger> {
        let digest = tool_call_digest(tool_name, args, result_text, is_error);
        if !self.counts.contains_key(&digest) {
            while self.counts.len() >= MAX_TRACKED_DIGESTS {
                if let Some(oldest) = self.order.pop_front() {
                    self.counts.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(digest);
        }
        let count = self.counts.entry(digest).or_insert(0);
        *count += 1;
        let limit = if is_error {
            FAIL_STREAK_LIMIT
        } else {
            PASS_STREAK_LIMIT
        };
        if *count >= limit {
            let triggered = *count;
            self.counts.remove(&digest);
            if let Some(pos) = self.order.iter().position(|d| d == &digest) {
                self.order.remove(pos);
            }
            Some(SpinTrigger {
                tool_name: tool_name.to_owned(),
                count: triggered,
                is_error,
            })
        } else {
            None
        }
    }
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            let inner: Vec<String> = entries
                .into_iter()
                .map(|(k, v)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(v)
                    )
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

fn tool_call_digest(tool_name: &str, args: &Value, result_text: &str, is_error: bool) -> [u8; 32] {
    let result_hash = Sha256::digest(result_text.as_bytes());
    let mut hasher = Sha256::new();
    hasher.update(tool_name.as_bytes());
    hasher.update(b"\0");
    hasher.update(canonical_json(args).as_bytes());
    hasher.update(b"\0");
    hasher.update(result_hash);
    hasher.update(if is_error { b"\x01" } else { b"\x00" });
    hasher.finalize().into()
}

/// Format the direct terminal steering nudge sent to a spinning Worker without closing its Run.
#[must_use]
pub fn format_spin_nudge(trigger: &SpinTrigger) -> String {
    let outcome = if trigger.is_error {
        "failing"
    } else {
        "identical"
    };
    format!(
        "[jidoka] You have repeated the same {outcome} `{}` tool call {} times. Stop repeating it, inspect what is wrong, and either take a different approach or send a Decision request via `ask`.",
        trigger.tool_name, trigger.count
    )
}

/// Chronological event parsed from a Session JSONL line.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// A completed tool call `(tool_name, args, result_text, is_error)`.
    ToolCompletion {
        /// Tool name.
        name: String,
        /// Tool arguments JSON.
        args: Value,
        /// Tool result text.
        result: String,
        /// Whether the tool call errored.
        is_error: bool,
    },
    /// A strict HTTP/machine-code provider error.
    ProviderFault(ProviderFault),
}

/// Parse Session JSONL lines in chronological order into tool completions and provider faults.
#[must_use]
pub fn parse_session_events(jsonl: &str) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    for line in jsonl.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let status = val
            .get("http_status")
            .or_else(|| val.get("status"))
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok());
        let code = val
            .get("error_code")
            .or_else(|| val.get("code"))
            .and_then(Value::as_str);
        if let Some(fault) = classify_provider_error(status, code) {
            out.push(SessionEvent::ProviderFault(fault));
            continue;
        }
        let has_tool_fields = val.get("arguments").is_some()
            || val.get("input").is_some()
            || val.get("result").is_some()
            || val.get("output").is_some();
        let Some(name) = val.get("tool_name").and_then(Value::as_str).or_else(|| {
            has_tool_fields
                .then(|| val.get("name").and_then(Value::as_str))
                .flatten()
        }) else {
            continue;
        };
        let args = val
            .get("arguments")
            .or_else(|| val.get("input"))
            .cloned()
            .unwrap_or(Value::Null);
        let result = val
            .get("result")
            .or_else(|| val.get("output"))
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .unwrap_or_default();
        let is_error = val
            .get("is_error")
            .or_else(|| val.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(SessionEvent::ToolCompletion {
            name: name.to_owned(),
            args,
            result,
            is_error,
        });
    }
    out
}

/// Locate the active JSONL Session file for `worktree` (`.jidoka-session.jsonl` first,
/// then the most recently modified `*.jsonl` under `.pi/sessions`, `.claude`, `.codex/sessions`, or `.agy/sessions`).
#[must_use]
pub fn find_session_file(worktree: &Path) -> Option<PathBuf> {
    let direct = worktree.join(".jidoka-session.jsonl");
    if direct.is_file() {
        return Some(direct);
    }
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let mut queue = VecDeque::new();
    for rel in [
        ".pi/sessions",
        ".claude",
        ".codex/sessions",
        ".agy/sessions",
    ] {
        let root = worktree.join(rel);
        if root.is_dir() {
            queue.push_back((root, 0_usize));
        }
    }
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 5 {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| modified > *t) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Read only complete `\n`-terminated JSONL lines appended after `*offset`.
///
/// Resets `*offset` to `0` if the file was truncated/rotated, and leaves `*offset`
/// pointing right after the last `\n` so partial trailing lines and multi-byte UTF-8
/// characters are never split or lost.
pub fn read_complete_jsonl_delta(path: &Path, offset: &mut u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < *offset {
        *offset = 0;
    }
    if len == *offset {
        return None;
    }
    file.seek(SeekFrom::Start(*offset)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let last_nl = buf.iter().rposition(|&b| b == b'\n')?;
    let complete = buf.get(..=last_nl)?;
    *offset = offset.saturating_add(u64::try_from(complete.len()).unwrap_or(0));
    Some(String::from_utf8_lossy(complete).into_owned())
}

/// Kind of interactive startup dialog detected before the first `working` Event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupDialog {
    /// Worktree trust prompt or interactive sign-in picker waiting for human input.
    WaitingForHumanInput,
}

/// Detect known interactive startup dialogs in a newly started terminal's tail before any `working` Event.
#[must_use]
pub fn detect_startup_dialog(tail: &str) -> Option<StartupDialog> {
    let lower = tail.to_ascii_lowercase();
    let patterns = [
        "do you trust the files in this folder",
        "trust this workspace",
        "sign in to continue",
        "select login method",
        "choose an authentication method",
        "press enter to sign in",
    ];
    patterns
        .iter()
        .any(|p| lower.contains(p))
        .then_some(StartupDialog::WaitingForHumanInput)
}

/// Strip `type: "thinking"` content blocks from errored or aborted Pi assistant turns before resuming a Pi Session.
#[must_use]
pub fn strip_pi_failed_thinking(jsonl: &str) -> String {
    let mut lines = Vec::new();
    for line in jsonl.lines() {
        let Ok(mut val) = serde_json::from_str::<Value>(line) else {
            lines.push(line.to_owned());
            continue;
        };
        let is_failed_assistant = val.get("role").and_then(Value::as_str) == Some("assistant")
            && (val.get("error").is_some_and(|e| {
                !matches!(e, Value::Null | Value::Bool(false)) && e.as_str() != Some("")
            }) || matches!(
                val.get("stopReason").and_then(Value::as_str),
                Some("error" | "aborted")
            ));
        let mut modified = false;
        if is_failed_assistant
            && let Some(arr) = val.get_mut("content").and_then(Value::as_array_mut)
        {
            let before = arr.len();
            arr.retain(|block| block.get("type").and_then(Value::as_str) != Some("thinking"));
            modified = arr.len() != before;
        }
        if modified {
            lines.push(serde_json::to_string(&val).unwrap_or_else(|_| line.to_owned()));
        } else {
            lines.push(line.to_owned());
        }
    }
    let mut out = lines.join("\n");
    if jsonl.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Whether `worktree` has file modifications strictly after `started_at` (past a 5-second
/// checkout grace window so initial Worktree setup never suppresses startup-dialog detection).
#[must_use]
pub fn worktree_active_since(worktree: &Path, started_at: SystemTime, now: SystemTime) -> bool {
    let Ok(elapsed) = now.duration_since(started_at) else {
        return false;
    };
    let Some(window) = elapsed.checked_sub(Duration::from_secs(5)) else {
        return false;
    };
    !window.is_zero()
        && worktree_recently_modified(worktree, now, window.min(Duration::from_secs(30)), 4, 256)
}

/// Depth- and entry-bounded BFS mtime check on `worktree` (skipping `.git`).
/// Returns `true` if any file was modified within `quiet_window` of `now`.
#[must_use]
pub fn worktree_recently_modified(
    worktree: &Path,
    now: SystemTime,
    quiet_window: Duration,
    max_depth: usize,
    max_entries: usize,
) -> bool {
    if quiet_window.is_zero() || max_entries == 0 {
        return false;
    }
    let mut visited = 0usize;
    let mut queue = VecDeque::from([(worktree.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = queue.pop_front() {
        if depth > max_depth || visited >= max_entries {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name() == ".git" {
                continue;
            }
            visited += 1;
            if visited > max_entries {
                return false;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.modified().is_ok_and(|m| match now.duration_since(m) {
                Ok(age) => age < quiet_window,
                // Treat concurrent writes (m >= now) as recently modified.
                Err(_) => true,
            }) {
                return true;
            }
            if meta.is_dir() && depth < max_depth {
                queue.push_back((entry.path(), depth + 1));
            }
        }
    }
    false
}
