//! Factory version metadata, startup reconciliation, and shell-free self-update command runner.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use jidoka_factory_store::{UpdateRequestRow, Updates};
use tokio::sync::Notify;

use crate::clock;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ERROR_LEN: usize = 512;
const MAX_TARGET_VERSION_LEN: usize = 128;

/// Package version of this `jidoka-factory` binary.
#[must_use]
pub const fn factory_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Optional git commit SHA baked into this build via `JIDOKA_BUILD_SHA`.
#[must_use]
pub fn factory_build_sha() -> Option<&'static str> {
    option_env!("JIDOKA_BUILD_SHA")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Generate a unique update request identifier.
#[must_use]
pub fn new_update_id() -> String {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let now = u64::try_from(clock::now_ms()).unwrap_or(0);
    format!("upd-{now:x}-{seq:x}")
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

/// Validate and normalize an optional `target_version` string supplied by a Factory admin.
///
/// # Errors
/// When the trimmed string exceeds 128 characters, starts with `-`, or contains characters outside
/// `[A-Za-z0-9._/@:+-]`.
pub fn validate_target_version(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_TARGET_VERSION_LEN
        || trimmed.starts_with('-')
        || !trimmed.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'@' | b':' | b'+' | b'-')
        })
    {
        return Err(
            "targetVersion must be 1..=128 ASCII chars in [A-Za-z0-9._/@:+-] and not start with '-'"
                .to_owned(),
        );
    }
    Ok(Some(trimmed.to_owned()))
}

/// Truncate an update error string to a bounded length for DB and Event storage.
#[must_use]
pub fn truncate_error(msg: &str) -> String {
    if msg.chars().count() <= MAX_ERROR_LEN {
        msg.to_owned()
    } else {
        let mut s: String = msg.chars().take(MAX_ERROR_LEN - 3).collect();
        s.push_str("...");
        s
    }
}

/// Mark any stale active (`pending` or `in_progress`) Factory self-update rows as `failed` on
/// Factory startup so a crash mid-update never permanently locks out future updates.
pub fn reconcile_stale_factory_updates(store: &impl Updates) {
    let now = clock::now_ms();
    while let Ok(Some(row)) = store.pending_update_for_factory() {
        if !matches!(
            store.fail_update(
                &row.id,
                "factory",
                "factory",
                "interrupted by Factory restart",
                now,
            ),
            Ok(true)
        ) {
            break;
        }
    }
}

/// Runs the configured Factory self-update command and signals graceful shutdown on success.
pub struct FactoryUpdater {
    command: Option<Vec<String>>,
    shutdown: Arc<Notify>,
}

impl Default for FactoryUpdater {
    fn default() -> Self {
        Self::new(None)
    }
}

impl FactoryUpdater {
    /// Construct an updater with an optional command argv.
    #[must_use]
    pub fn new(command: Option<Vec<String>>) -> Self {
        Self {
            command: command.filter(|argv| !argv.is_empty()),
            shutdown: Arc::new(Notify::new()),
        }
    }

    /// Whether a Factory self-update command is configured.
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.command.is_some()
    }

    /// Await a graceful-restart signal emitted after a Factory self-update succeeds.
    pub async fn restart_requested(&self) {
        self.shutdown.notified().await;
    }

    /// Spawn a background task to execute the configured Factory self-update command and record
    /// its `in_progress` -> `completed` / `failed` state transitions and audit Events.
    pub fn spawn_update<S: Updates + 'static>(&self, store: Arc<S>, req: UpdateRequestRow) {
        let Some(argv) = self.command.clone() else {
            return;
        };
        let shutdown = Arc::clone(&self.shutdown);
        tokio::spawn(async move {
            let id = req.id.clone();
            let from_version = req.from_version.clone();
            let target_version = req.target_version.clone();
            let s = Arc::clone(&store);
            let id_mark = id.clone();
            drop(
                tokio::task::spawn_blocking(move || {
                    s.mark_update_in_progress(
                        &id_mark,
                        "factory",
                        "factory",
                        from_version.as_deref(),
                        clock::now_ms(),
                    )
                })
                .await,
            );

            match run_command(&argv, &id, target_version.as_deref(), UPDATE_TIMEOUT).await {
                Ok(()) => {
                    let s = Arc::clone(&store);
                    let id_done = id.clone();
                    let to_ver = target_version.clone();
                    drop(
                        tokio::task::spawn_blocking(move || {
                            s.complete_update(
                                &id_done,
                                "factory",
                                "factory",
                                to_ver.as_deref(),
                                clock::now_ms(),
                            )
                        })
                        .await,
                    );
                    shutdown.notify_one();
                }
                Err(err) => {
                    let truncated = truncate_error(&err);
                    let s = Arc::clone(&store);
                    let id_fail = id.clone();
                    drop(
                        tokio::task::spawn_blocking(move || {
                            s.fail_update(
                                &id_fail,
                                "factory",
                                "factory",
                                &truncated,
                                clock::now_ms(),
                            )
                        })
                        .await,
                    );
                }
            }
        });
    }
}

/// Run an update command argv with a hard timeout that kills the subprocess on expiry.
///
/// # Errors
/// Human-readable reason if spawning, timing out, or non-zero exit occurs.
pub async fn run_command(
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
            return Err(if stderr.is_empty() {
                format!("exited with status {status}")
            } else {
                format!("exited with status {status}: {stderr}")
            });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_target_version_and_truncates_errors() {
        assert_eq!(validate_target_version(None), Ok(None));
        assert_eq!(validate_target_version(Some("   ".to_owned())), Ok(None));
        assert_eq!(
            validate_target_version(Some(" v1.2.3+sha.abc ".to_owned())),
            Ok(Some("v1.2.3+sha.abc".to_owned()))
        );
        validate_target_version(Some("-bad".to_owned())).unwrap_err();
        validate_target_version(Some("v1;rm -rf".to_owned())).unwrap_err();
        validate_target_version(Some("a".repeat(200))).unwrap_err();

        assert_eq!(truncate_error("short"), "short");
        let long = truncate_error(&"x".repeat(600));
        assert_eq!(long.len(), MAX_ERROR_LEN);
        assert!(long.ends_with("..."));
    }

    #[tokio::test]
    async fn run_command_handles_empty_missing_and_timeout() {
        run_command(&[], "u1", None, Duration::from_secs(1))
            .await
            .unwrap_err();
        run_command(
            &["/nonexistent-jidoka-binary".to_owned()],
            "u2",
            None,
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        let timed = run_command(
            &["/bin/sleep".to_owned(), "5".to_owned()],
            "u3",
            None,
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(timed.contains("timed out"));

        let failed = run_command(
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
    }
}
