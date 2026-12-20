//! Outpost version metadata, restart marker persistence, and shell-free self-update command runner.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ERROR_LEN: usize = 512;

/// Package version of this `jidoka-outpost` binary.
#[must_use]
pub const fn outpost_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Optional git commit SHA baked into this build via `JIDOKA_BUILD_SHA`.
#[must_use]
pub fn outpost_build_sha() -> Option<&'static str> {
    option_env!("JIDOKA_BUILD_SHA")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Split a configured update command string into argv tokens without invoking a shell.
///
/// # Errors
/// When the string is empty or contains only whitespace.
pub fn parse_command_argv(raw: &str) -> Result<Vec<String>, String> {
    let argv: Vec<String> = raw.split_whitespace().map(str::to_owned).collect();
    if argv.is_empty() {
        return Err("update command must not be empty".to_owned());
    }
    Ok(argv)
}

/// Path to the post-restart self-update marker file under `work_dir`.
#[must_use]
pub fn marker_path(work_dir: &Path) -> PathBuf {
    work_dir.join("pending-update.json")
}

/// Read a previously written update id marker if present and valid.
#[must_use]
pub fn read_marker(work_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(marker_path(work_dir)).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Atomically persist the update id marker before exiting for restart.
///
/// # Errors
/// [`std::io::Error`] if creating `work_dir` or writing/renaming the marker fails.
pub fn write_marker(work_dir: &Path, id: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(work_dir)?;
    let path = marker_path(work_dir);
    let tmp = work_dir.join("pending-update.json.tmp");
    let body = serde_json::json!({ "id": id }).to_string();
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// Remove the post-restart update marker file if present.
pub fn clear_marker(work_dir: &Path) {
    drop(std::fs::remove_file(marker_path(work_dir)));
}

/// Execute the configured Outpost self-update command without a shell, killing it on timeout.
///
/// # Errors
/// Human-readable reason if spawning, timing out, or non-zero exit occurs.
pub async fn run_update_command(
    argv: &[String],
    update_id: &str,
    target_version: Option<&str>,
) -> Result<(), String> {
    run_update_command_with_timeout(argv, update_id, target_version, UPDATE_TIMEOUT).await
}

/// [`run_update_command`] with an explicit timeout (useful in tests).
///
/// # Errors
/// Human-readable reason if spawning, timing out, or non-zero exit occurs.
pub async fn run_update_command_with_timeout(
    argv: &[String],
    update_id: &str,
    target_version: Option<&str>,
    timeout: Duration,
) -> Result<(), String> {
    let Some((first, rest)) = argv.split_first() else {
        return Err("update command is empty".to_owned());
    };
    let mut cmd = Command::new(first);
    cmd.args(rest)
        .env("JIDOKA_UPDATE_ID", update_id)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(target) = target_version {
        cmd.env("JIDOKA_TARGET_VERSION", target);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn update command `{first}`: {e}"))?;
    let stderr_reader = child.stderr.take().map(spawn_bounded_reader);
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("waiting on update command `{first}`: {e}"))?
        {
            if status.success() {
                return Ok(());
            }
            let err_buf = match stderr_reader {
                Some(h) => tokio::time::timeout(
                    Duration::from_millis(500),
                    tokio::task::spawn_blocking(move || h.join().ok()),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .unwrap_or_default(),
                None => String::new(),
            };
            let stderr = err_buf.trim();
            let detail = if stderr.is_empty() {
                format!("exited with status {status}")
            } else {
                format!("exited with status {status}: {stderr}")
            };
            return Err(truncate_error(&detail));
        }
        if Instant::now() >= deadline {
            drop(child.kill());
            drop(child.wait());
            return Err(format!(
                "update command timed out after {}s",
                timeout.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn spawn_bounded_reader(
    mut stream: impl std::io::Read + Send + 'static,
) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0_u8; 1024];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            if kept.len() < 4096 {
                let take = (4096 - kept.len()).min(n);
                if let Some(slice) = buf.get(..take) {
                    kept.extend_from_slice(slice);
                }
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

fn truncate_error(msg: &str) -> String {
    if msg.chars().count() <= MAX_ERROR_LEN {
        msg.to_owned()
    } else {
        let mut s: String = msg.chars().take(MAX_ERROR_LEN - 3).collect();
        s.push_str("...");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_update_command_handles_empty_missing_timeout_and_truncation() {
        run_update_command_with_timeout(&[], "u1", None, Duration::from_secs(1))
            .await
            .unwrap_err();
        run_update_command_with_timeout(
            &["/nonexistent-jidoka-binary".to_owned()],
            "u2",
            None,
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        let timed = run_update_command_with_timeout(
            &["/bin/sleep".to_owned(), "5".to_owned()],
            "u3",
            None,
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(timed.contains("timed out"));

        let failed = run_update_command_with_timeout(
            &[
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                "echo boom >&2; exit 2".to_owned(),
            ],
            "u4",
            None,
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert!(failed.contains("boom"));

        let long = truncate_error(&"e".repeat(600));
        assert_eq!(long.len(), MAX_ERROR_LEN);
        assert!(long.ends_with("..."));
    }
}
