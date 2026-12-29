//! Outpost-local Run watchdogs: content-hashed interleaved spin-loop breaker, bounded
//! Worktree mtime check, Pi failed-thinking block stripping, and startup-dialog detection.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read as _, Seek as _, Write};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::process::Command;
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
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                if depth < 5 {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !metadata.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| modified > *t) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

pub(crate) fn find_session_file_as(user: Option<&str>, worktree: &Path) -> Option<PathBuf> {
    let Some(user) = user else {
        return find_session_file(worktree);
    };
    let command = crate::agent_files::helper_command(user, "agent-find-session");
    find_session_with_helper(command.ok()?, worktree)
}

fn find_session_with_helper(mut command: Command, worktree: &Path) -> Option<PathBuf> {
    const MAX_PATH_BYTES: u64 = 4096;
    command.arg(std::path::absolute(worktree).ok()?);
    let mut bytes = Vec::new();
    let len = crate::agent_files::helper_output(command, |stdout| {
        stdout.take(MAX_PATH_BYTES + 1).read_to_end(&mut bytes)
    })
    .ok()?;
    (len != 0 && len as u64 <= MAX_PATH_BYTES).then(|| PathBuf::from(OsString::from_vec(bytes)))
}

pub(crate) fn write_session_path(worktree: &Path, out: &mut dyn Write) -> io::Result<()> {
    if let Some(path) = find_session_file(worktree) {
        out.write_all(path.as_os_str().as_bytes())?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionDiscard {
    start: u64,
    cursor: crate::agent_files::FileCursor,
}

pub(crate) enum SessionDelta {
    Chunk(String),
    Discarding,
}

pub(crate) fn read_complete_jsonl_delta_as(
    user: Option<&str>,
    path: &Path,
    offset: &mut u64,
    discard: &mut Option<SessionDiscard>,
) -> Option<SessionDelta> {
    const SESSION_READ_LIMIT: usize = 32 * 1024 * 1024;
    const SESSION_SCAN_LIMIT: u64 = 4 * 1024 * 1024;

    if let Some(state) = *discard {
        let (next, found) = crate::agent_files::scan_for_newline(
            user,
            path,
            state.cursor.offset,
            SESSION_SCAN_LIMIT,
        )
        .ok()?;
        if next.identity == state.cursor.identity && next.offset >= state.cursor.offset {
            if found {
                tracing::warn!(
                    path = %path.display(),
                    offset = state.start,
                    bytes = next.offset - state.start,
                    limit = SESSION_READ_LIMIT,
                    "Skipped a Session record exceeding the read limit"
                );
                *offset = next.offset;
                *discard = None;
                return Some(SessionDelta::Chunk(String::new()));
            }
            *discard = Some(SessionDiscard {
                cursor: next,
                ..state
            });
            return (next.offset > state.cursor.offset).then_some(SessionDelta::Discarding);
        }
        *discard = None;
    }

    let (mut cursor, mut contents) =
        crate::agent_files::read_from(user, path, *offset, SESSION_READ_LIMIT as u64).ok()?;
    let start = cursor.offset;
    *offset = start;
    let Some(last_nl) = contents.iter().rposition(|&byte| byte == b'\n') else {
        if contents.len() < SESSION_READ_LIMIT {
            return None;
        }
        cursor.offset = start.checked_add(SESSION_READ_LIMIT as u64)?;
        *discard = Some(SessionDiscard { start, cursor });
        return Some(SessionDelta::Discarding);
    };
    contents.truncate(last_nl + 1);
    *offset = start.checked_add(contents.len() as u64)?;
    Some(SessionDelta::Chunk(
        String::from_utf8(contents)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()),
    ))
}

/// Read only complete `\n`-terminated JSONL lines appended after `*offset`.
///
/// An offset beyond the current file length resets to `0`. Each read ends at the
/// last complete line in its 32 MiB window. A larger complete record is skipped
/// with an empty delta and an offset at the next record.
pub fn read_complete_jsonl_delta(path: &Path, offset: &mut u64) -> Option<String> {
    let mut discard = None;
    loop {
        match read_complete_jsonl_delta_as(None, path, offset, &mut discard)? {
            SessionDelta::Chunk(chunk) => return Some(chunk),
            SessionDelta::Discarding => (),
        }
    }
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

fn cleaned_pi_record(line: &[u8]) -> Option<Value> {
    let mut value = serde_json::from_slice::<Value>(line).ok()?;
    let failed = value.get("role").and_then(Value::as_str) == Some("assistant")
        && (value.get("error").is_some_and(|error| {
            !matches!(error, Value::Null | Value::Bool(false)) && error.as_str() != Some("")
        }) || matches!(
            value.get("stopReason").and_then(Value::as_str),
            Some("error" | "aborted")
        ));
    if !failed {
        return None;
    }
    let content = value.get_mut("content")?.as_array_mut()?;
    let before = content.len();
    content.retain(|block| block.get("type").and_then(Value::as_str) != Some("thinking"));
    (content.len() != before).then_some(value)
}

fn line_ending(line: &[u8]) -> &'static str {
    if line.ends_with(b"\r\n") {
        "\r\n"
    } else if line.ends_with(b"\n") {
        "\n"
    } else {
        ""
    }
}

/// Strip `type: "thinking"` content blocks from errored or aborted Pi assistant turns before resuming a Pi Session.
#[must_use]
pub fn strip_pi_failed_thinking(jsonl: &str) -> String {
    let mut out = String::new();
    for line in jsonl.split_inclusive('\n') {
        if let Some(cleaned) = cleaned_pi_record(line.as_bytes()) {
            out.push_str(&cleaned.to_string());
            out.push_str(line_ending(line.as_bytes()));
        } else {
            out.push_str(line);
        }
    }
    out
}

fn copy_record_end(source: &mut impl BufRead, target: &mut dyn Write) -> io::Result<bool> {
    loop {
        let bytes = source.fill_buf()?;
        if bytes.is_empty() {
            return Ok(false);
        }
        let newline = bytes.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(bytes.len(), |index| index + 1);
        target.write_all(bytes.get(..count).unwrap_or(bytes))?;
        source.consume(count);
        if newline.is_some() {
            return Ok(true);
        }
    }
}

fn rewrite_pi_session(path: &Path, offset: u64) -> io::Result<Option<u64>> {
    crate::agent_files::rewrite_unchanged(path, |source, target, len| {
        if offset == 0 || offset > len {
            return Ok(None);
        }
        let mut source = BufReader::new(source);
        let mut prefix = (&mut source).take(offset);
        let mut output = BufWriter::new(target);
        let mut line = Vec::new();
        let mut changed = false;
        while prefix.limit() != 0 {
            let start = offset - prefix.limit();
            line.clear();
            (&mut prefix)
                .take(32 * 1024 * 1024)
                .read_until(b'\n', &mut line)?;
            if !line.ends_with(b"\n") {
                let mut sink = io::sink();
                let target: &mut dyn Write = if changed { &mut output } else { &mut sink };
                target.write_all(&line)?;
                if !copy_record_end(&mut prefix, target)? {
                    return Ok(None);
                }
                continue;
            }
            if let Some(cleaned) = cleaned_pi_record(&line) {
                if !changed && start != 0 {
                    let next = offset - prefix.limit();
                    let reader = &mut **prefix.get_mut();
                    reader.rewind()?;
                    if io::copy(&mut (&mut *reader).take(start), &mut output)? != start {
                        return Ok(None);
                    }
                    reader.seek(io::SeekFrom::Start(next))?;
                }
                serde_json::to_writer(&mut output, &cleaned)?;
                output.write_all(line_ending(&line).as_bytes())?;
                changed = true;
            } else if changed {
                output.write_all(&line)?;
            }
        }
        if !changed {
            return Ok(None);
        }
        let corrected = output.stream_position()?;
        if io::copy(&mut source.take(len - offset), &mut output)? != len - offset {
            return Ok(None);
        }
        output.flush()?;
        Ok(Some(corrected))
    })
}

pub(crate) fn write_pi_repair_result(
    path: &Path,
    offset: u64,
    out: &mut dyn Write,
) -> io::Result<()> {
    match rewrite_pi_session(path, offset) {
        Ok(Some(corrected)) => {
            out.write_all(&[1])?;
            out.write_all(&corrected.to_le_bytes())
        }
        Ok(None) => out.write_all(&[0]),
        Err(error) if error.kind() == ErrorKind::WouldBlock => out.write_all(&[2]),
        Err(error) => Err(error),
    }
}

/// The Agent writing this Session must be quiescent before replacing it.
pub(crate) fn strip_pi_failed_thinking_as(
    user: Option<&str>,
    path: &Path,
    offset: u64,
) -> io::Result<Option<u64>> {
    let Some(user) = user else {
        return rewrite_pi_session(path, offset);
    };
    let command = crate::agent_files::helper_command(user, "agent-strip-pi");
    repair_pi_with_helper(command?, path, offset)
}

fn repair_pi_with_helper(
    mut command: Command,
    path: &Path,
    offset: u64,
) -> io::Result<Option<u64>> {
    command
        .arg(std::path::absolute(path)?)
        .arg(offset.to_string());
    crate::agent_files::helper_output_with_timeout(command, Duration::from_secs(30), |stdout| {
        let mut changed = [0];
        stdout.read_exact(&mut changed)?;
        match changed {
            [0] => Ok(None),
            [1] => {
                let mut offset = [0; 8];
                stdout.read_exact(&mut offset)?;
                Ok(Some(u64::from_le_bytes(offset)))
            }
            [2] => Err(ErrorKind::WouldBlock.into()),
            _ => Err(ErrorKind::InvalidData.into()),
        }
    })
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

#[cfg(test)]
mod tests {
    use super::{
        copy_record_end, find_session_file_as, find_session_with_helper, read_complete_jsonl_delta,
        repair_pi_with_helper, strip_pi_failed_thinking_as, write_pi_repair_result,
        write_session_path,
    };
    use crate::agent_files::{shell, tests::Scratch};
    use serde_json::Value;
    use std::ffi::OsString;
    use std::fs;
    use std::io::{self, BufReader, ErrorKind, Seek as _, Write as _};
    use std::os::unix::ffi::OsStringExt as _;

    #[test]
    fn session_helper_preserves_path_bytes_and_rejects_an_oversized_reply() {
        let dir = Scratch::new().unwrap();
        let reply = dir.0.join("reply");
        let discover = || find_session_with_helper(shell(None, r#"/bin/cat "$1/reply""#), &dir.0);
        let mut bytes = Vec::new();
        write_session_path(&dir.0, &mut bytes).unwrap();
        assert_eq!(bytes, b"");
        fs::write(&reply, &bytes).unwrap();
        assert_eq!(discover(), None);

        let sessions = dir.0.join(".pi/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join(OsString::from_vec(b"run \xff.jsonl".to_vec()));
        fs::write(&path, b"{}\n").unwrap();
        write_session_path(&dir.0, &mut bytes).unwrap();
        fs::write(&reply, &bytes).unwrap();
        assert_eq!(discover(), Some(path));
        fs::write(&reply, vec![b'x'; 4097]).unwrap();
        assert_eq!(discover(), None);
    }

    #[test]
    fn an_unavailable_agent_helper_never_falls_back_to_the_outpost_user() {
        let dir = Scratch::new().unwrap();
        let path = dir.0.join(".jidoka-session.jsonl");
        let failed =
            b"{\"role\":\"assistant\",\"error\":true,\"content\":[{\"type\":\"thinking\"}]}\n";
        fs::write(&path, failed).unwrap();
        let user = Some("invalid\0user");
        assert_eq!(find_session_file_as(user, &dir.0), None);
        strip_pi_failed_thinking_as(user, &path, failed.len() as u64).unwrap_err();
        assert_eq!(fs::read(path).unwrap(), failed);
    }

    #[test]
    fn pi_helper_returns_the_repaired_offset_and_distinguishes_retry_from_corruption() {
        let dir = Scratch::new().unwrap();
        let path = dir.0.join("session");
        let failed =
            b"{\"role\":\"assistant\",\"error\":true,\"content\":[{\"type\":\"thinking\"}]}\r\n";
        let offset = failed.len() as u64;
        let receive = |bytes: &[u8]| {
            fs::write(dir.0.join(format!("session.{offset}")), bytes).unwrap();
            repair_pi_with_helper(shell(None, r#"/bin/cat "$1.$2""#), &path, offset)
        };
        let mut reply = Vec::new();
        let missing = write_pi_repair_result(&path, offset, &mut reply).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        assert_eq!(reply, b"");

        fs::write(&path, failed).unwrap();
        write_pi_repair_result(&path, offset, &mut reply).unwrap();
        let repaired = fs::read(&path).unwrap();
        assert!(repaired.ends_with(b"\r\n"));
        assert_eq!(
            serde_json::from_slice::<Value>(&repaired).unwrap(),
            serde_json::json!({"role":"assistant", "error":true, "content":[]})
        );
        let corrected = repaired.len() as u64;
        assert_eq!(receive(&reply).unwrap(), Some(corrected));

        reply.clear();
        write_pi_repair_result(&path, corrected, &mut reply).unwrap();
        assert_eq!(receive(&reply).unwrap(), None);
        assert_eq!(receive(&[2]).unwrap_err().kind(), ErrorKind::WouldBlock);
        assert_eq!(receive(&[3]).unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(
            receive(&[1, 0]).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn oversized_record_copy_stops_at_the_first_newline_or_reports_a_partial_record() {
        let mut source = BufReader::with_capacity(2, b"tail\nnext".as_slice());
        let mut target = Vec::new();
        assert!(copy_record_end(&mut source, &mut target).unwrap());
        assert_eq!(target, b"tail\n");
        target.clear();
        assert!(!copy_record_end(&mut source, &mut target).unwrap());
        assert_eq!(target, b"next");
    }

    #[test]
    fn delta_skips_an_oversized_record_without_consuming_the_next_one() {
        let dir = Scratch::new().unwrap();
        let path = dir.0.join("session.jsonl");
        let mut file = fs::File::create(&path).unwrap();
        let end = 32 * 1024 * 1024;
        file.seek(io::SeekFrom::Start(end)).unwrap();
        file.write_all(b"\n{}\n").unwrap();
        let mut offset = 0;
        assert_eq!(
            read_complete_jsonl_delta(&path, &mut offset).as_deref(),
            Some("")
        );
        assert_eq!(offset, end + 1);
        assert_eq!(
            read_complete_jsonl_delta(&path, &mut offset).as_deref(),
            Some("{}\n")
        );
        assert_eq!(offset, end + 4);
    }
}
