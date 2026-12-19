//! Worktree teardown hygiene and optional `GIT_CONFIG_COUNT` AI-trailer hook chaining.
//!
//! Configuration (`.jidoka/teardown.toml`) is read exclusively from the Mirror's default branch,
//! never from an issue's Worktree.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;

/// Path of the teardown configuration file on the repository's default branch.
pub const TEARDOWN_FILE: &str = ".jidoka/teardown.toml";

/// Project-configured teardown settings loaded from the Mirror's default branch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct TeardownConfig {
    /// Shell commands run as the Agents' user inside the Worktree before retirement.
    #[serde(default)]
    pub cleanup: Vec<String>,
    /// When true, inject a read-only `core.hooksPath` via `GIT_CONFIG_COUNT` that strips
    /// vendor-injected `Co-Authored-By` trailers and chains to the repository's own hooks.
    #[serde(default)]
    pub strip_ai_trailers: bool,
}

/// Summary of retiring a Worker's Worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeardownReport {
    /// Non-fatal failures from `.jidoka/teardown.toml` cleanup commands.
    pub cleanup_failures: Vec<String>,
    /// Outcome of the birth-time-verified lingering process sweep.
    pub sweep: SweepReport,
    /// Fail-closed Leftovers inspection result.
    pub leftovers: Result<Leftovers, String>,
}

impl TeardownReport {
    /// Whether any cleanup command failed, lingering processes were unresolved, or Leftovers remain.
    #[must_use]
    pub fn has_warnings(&self) -> bool {
        !self.cleanup_failures.is_empty()
            || matches!(self.sweep, SweepReport::Unresolved(_))
            || !matches!(self.leftovers, Ok(Leftovers::Clean))
    }
}

/// Parse `.jidoka/teardown.toml`; invalid TOML yields default empty config (fail-safe).
#[must_use]
pub fn parse_config(text: &str) -> TeardownConfig {
    toml::from_str(text).unwrap_or_default()
}

/// Run `.jidoka/teardown.toml` cleanup commands inside `worktree` as `agent_user` (never as the Outpost user when `agent_user` is set).
/// Returns descriptions of any commands that failed.
#[must_use]
pub fn run_cleanup_commands(
    worktree: &Path,
    commands: &[String],
    agent_user: Option<&str>,
) -> Vec<String> {
    let mut failures = Vec::new();
    for raw in commands {
        let cmd_text = raw.trim();
        if cmd_text.is_empty() {
            continue;
        }
        let mut cmd = if let Some(user) = agent_user {
            let mut sudo = Command::new("sudo");
            sudo.args(["-n", "-u", user, "-H", "--", "sh", "-c", cmd_text]);
            sudo
        } else {
            let mut sh = Command::new("sh");
            sh.args(["-c", cmd_text]);
            sh
        };
        cmd.current_dir(worktree);
        match cmd.output() {
            Ok(out) if out.status.success() => {}
            Ok(out) => failures.push(format!(
                "cleanup `{cmd_text}` exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(err) => failures.push(format!("cleanup `{cmd_text}` failed to spawn: {err}")),
        }
    }
    failures
}

/// A lingering OS process observed holding open files or `cwd` inside a Worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    /// OS process id.
    pub pid: u32,
    /// OS birth timestamp token (Linux `/proc/<pid>/stat` starttime or macOS `ps lstart`) used to prevent PID-reuse signaling.
    pub birth_id: String,
}

/// Outcome of sweeping lingering OS processes in a Worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepReport {
    /// No lingering processes found.
    Clean,
    /// Signaled and verified lingering PIDs.
    Terminated(Vec<u32>),
    /// Process table was unreadable; nothing was signaled.
    Unresolved(String),
}

/// Compute the set of `self_pid` and all its ancestors using `parent_of`.
pub fn ancestor_pids(self_pid: u32, parent_of: impl Fn(u32) -> Option<u32>) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let mut cur = self_pid;
    while seen.insert(cur) {
        match parent_of(cur) {
            Some(ppid) if ppid > 0 && ppid != cur => cur = ppid,
            _ => break,
        }
    }
    seen
}

/// Birth-time-verified lingering process sweep with injectable OS primitives.
///
/// Skips `self_pid` and its ancestors, verifies each PID's `birth_id` before `SIGTERM` (15)
/// and again after `wait_grace` before `SIGKILL` (9). If `holders` is `Err`, signals nothing
/// and returns [`SweepReport::Unresolved`].
pub fn sweep_with(
    holders: Result<Vec<ProcessInfo>, String>,
    self_pid: u32,
    parent_of: impl Fn(u32) -> Option<u32>,
    birth_of: impl Fn(u32) -> Option<String>,
    signal: impl Fn(u32, i32) -> bool,
    wait_grace: impl Fn(),
) -> SweepReport {
    let holders = match holders {
        Ok(list) => list,
        Err(why) => return SweepReport::Unresolved(why),
    };
    let ancestors = ancestor_pids(self_pid, parent_of);
    let mut signaled = Vec::new();
    for proc in holders {
        if ancestors.contains(&proc.pid) {
            continue;
        }
        if birth_of(proc.pid).as_deref() == Some(proc.birth_id.as_str()) && signal(proc.pid, 15) {
            signaled.push(proc);
        }
    }
    if signaled.is_empty() {
        return SweepReport::Clean;
    }
    wait_grace();
    for proc in &signaled {
        if birth_of(proc.pid).as_deref() == Some(proc.birth_id.as_str()) {
            let _ = signal(proc.pid, 9);
        }
    }
    SweepReport::Terminated(signaled.into_iter().map(|p| p.pid).collect())
}

/// Parse `/proc/<pid>/stat` fields: returns `(ppid, starttime_ticks)`.
#[must_use]
pub fn parse_proc_stat(stat: &str) -> Option<(u32, String)> {
    let rest = stat.rsplit_once(") ")?.1;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse::<u32>().ok()?;
    // Field 22 (starttime) is index 19 after ') ' (which starts at field 3 = state).
    let birth = fields.nth(17)?.to_owned();
    Some((ppid, birth))
}

#[cfg(target_os = "linux")]
fn os_parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat(&stat).map(|(ppid, _)| ppid)
}

#[cfg(target_os = "linux")]
fn os_birth_of(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat(&stat).map(|(_, birth)| birth)
}

#[cfg(target_os = "linux")]
fn os_holders(worktree: &Path) -> Result<Vec<ProcessInfo>, String> {
    let root = worktree
        .canonicalize()
        .map_err(|e| format!("canonicalize {}: {e}", worktree.display()))?;
    let entries = std::fs::read_dir("/proc").map_err(|e| format!("read /proc: {e}"))?;
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let proc_dir = entry.path();
        let holds_cwd =
            std::fs::read_link(proc_dir.join("cwd")).is_ok_and(|p| p.starts_with(&root));
        let holds_fd = !holds_cwd
            && std::fs::read_dir(proc_dir.join("fd")).is_ok_and(|fds| {
                fds.flatten()
                    .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|p| p.starts_with(&root)))
            });
        if (holds_cwd || holds_fd)
            && let Some(birth_id) = os_birth_of(pid)
        {
            found.push(ProcessInfo { pid, birth_id });
        }
    }
    Ok(found)
}

#[cfg(not(target_os = "linux"))]
fn os_parent_of(pid: u32) -> Option<u32> {
    let out = Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn os_birth_of(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(not(target_os = "linux"))]
fn os_holders(worktree: &Path) -> Result<Vec<ProcessInfo>, String> {
    let out = Command::new("lsof")
        .args(["-t", "+D"])
        .arg(worktree)
        .output()
        .map_err(|e| format!("lsof failed: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && !stderr.trim().is_empty() {
        return Err(format!("lsof exited {}: {}", out.status, stderr.trim()));
    }
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Ok(pid) = line.trim().parse::<u32>()
            && let Some(birth_id) = os_birth_of(pid)
        {
            found.push(ProcessInfo { pid, birth_id });
        }
    }
    Ok(found)
}

fn os_signal(pid: u32, sig: i32) -> bool {
    Command::new("kill")
        .args([&format!("-{sig}"), &pid.to_string()])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Sweep lingering OS processes holding open files or `cwd` inside `worktree` using OS primitives.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "synchronous SIGTERM-to-SIGKILL grace period inside blocking teardown"
)]
pub fn sweep_worktree(worktree: &Path) -> SweepReport {
    sweep_with(
        os_holders(worktree),
        std::process::id(),
        os_parent_of,
        os_birth_of,
        os_signal,
        || std::thread::sleep(Duration::from_millis(200)),
    )
}

/// Resolve the Worktree's upstream default branch ref (e.g. `origin/main`), falling back to `"HEAD"`.
#[must_use]
pub fn default_ref_of(git: &Path, worktree: &Path) -> String {
    Command::new(git)
        .arg("-C")
        .arg(worktree)
        .args([
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "HEAD".to_owned())
}

/// Run the full Worktree retirement pipeline: project cleanup commands (as `agent_user`),
/// birth-time-verified lingering process sweep, and fail-closed Leftovers inspection.
#[must_use]
pub fn retire_worktree(
    git: &Path,
    worktree: &Path,
    config: &TeardownConfig,
    agent_user: Option<&str>,
    default_ref: &str,
) -> TeardownReport {
    let cleanup_failures = run_cleanup_commands(worktree, &config.cleanup, agent_user);
    let sweep = sweep_worktree(worktree);
    let leftovers = inspect_leftovers(git, worktree, default_ref);
    TeardownReport {
        cleanup_failures,
        sweep,
        leftovers,
    }
}

/// Leftovers inspection result for a Worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leftovers {
    /// Working tree is clean and all local commits are present on (or squash-merged into) the default branch.
    Clean,
    /// Uncommitted changes or untracked files exist (`git status --porcelain --untracked-files=all`).
    Dirty(String),
    /// Local commits exist that have not landed on the default branch.
    UnpushedCommits,
}

/// Inspect a Worktree for Leftovers fail-closed using `git status --porcelain --untracked-files=all`
/// and `git merge-tree --write-tree` squash-merge equivalence against `default_ref`.
///
/// # Errors
/// Returns an error if any `git` command fails to run or returns an unexpected status.
pub fn inspect_leftovers(
    git: &Path,
    worktree: &Path,
    default_ref: &str,
) -> Result<Leftovers, String> {
    let status = Command::new(git)
        .arg("-C")
        .arg(worktree)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .map_err(|e| format!("git status failed: {e}"))?;
    if !status.status.success() {
        return Err(format!(
            "git status exited {}: {}",
            status.status,
            String::from_utf8_lossy(&status.stderr).trim()
        ));
    }
    let porcelain = String::from_utf8_lossy(&status.stdout).trim().to_owned();
    if !porcelain.is_empty() {
        return Ok(Leftovers::Dirty(porcelain));
    }
    let rev_list = Command::new(git)
        .arg("-C")
        .arg(worktree)
        .args(["rev-list", "--count", &format!("{default_ref}..HEAD")])
        .output()
        .map_err(|e| format!("git rev-list failed: {e}"))?;
    if !rev_list.status.success() {
        return Err(format!(
            "git rev-list exited {}: {}",
            rev_list.status,
            String::from_utf8_lossy(&rev_list.stderr).trim()
        ));
    }
    let ahead: u64 = String::from_utf8_lossy(&rev_list.stdout)
        .trim()
        .parse()
        .map_err(|e| format!("git rev-list count parse failed: {e}"))?;
    if ahead == 0 {
        return Ok(Leftovers::Clean);
    }
    if is_squash_merged(git, worktree, default_ref)? {
        Ok(Leftovers::Clean)
    } else {
        Ok(Leftovers::UnpushedCommits)
    }
}

/// Verify via `git merge-tree --write-tree` whether `HEAD` produces no diff against `default_ref`
/// (true when a Forge squash-merged and deleted the issue branch).
///
/// # Errors
/// Returns an error if `git rev-parse` or `git merge-tree` fails to spawn or `default_ref` is invalid.
pub fn is_squash_merged(git: &Path, worktree: &Path, default_ref: &str) -> Result<bool, String> {
    let base_tree = Command::new(git)
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", &format!("{default_ref}^{{tree}}")])
        .output()
        .map_err(|e| format!("git rev-parse failed: {e}"))?;
    if !base_tree.status.success() {
        return Err(format!(
            "git rev-parse exited {}: {}",
            base_tree.status,
            String::from_utf8_lossy(&base_tree.stderr).trim()
        ));
    }
    let merged = Command::new(git)
        .arg("-C")
        .arg(worktree)
        .args(["merge-tree", "--write-tree", default_ref, "HEAD"])
        .output()
        .map_err(|e| format!("git merge-tree failed: {e}"))?;
    if !merged.status.success() {
        return Ok(false);
    }
    let expected = String::from_utf8_lossy(&base_tree.stdout);
    let actual = String::from_utf8_lossy(&merged.stdout);
    Ok(actual.lines().next().map(str::trim) == expected.lines().next().map(str::trim))
}

/// Discard Leftovers in `worktree`, using `git clean -ffdq` so nested `.git` repositories are removed.
///
/// # Errors
/// Returns an error if `git reset --hard` or `git clean -ffdq` fails.
pub fn discard_leftovers(git: &Path, worktree: &Path) -> Result<(), String> {
    for args in [&["reset", "--hard", "HEAD"][..], &["clean", "-ffdq"][..]] {
        let out = Command::new(git)
            .arg("-C")
            .arg(worktree)
            .args(args)
            .output()
            .map_err(|e| format!("git {} failed: {e}", args.join(" ")))?;
        if !out.status.success() {
            return Err(format!(
                "git {} exited {}: {}",
                args.join(" "),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    Ok(())
}

const COMMIT_MSG_HOOK: &str = r#"#!/bin/sh
set -eu
MSG_FILE="$1"
TMP_FILE=$(mktemp)
trap 'rm -f "$TMP_FILE"' EXIT
rc=0
grep -viE '^Co-Authored-By:[[:space:]]*(Claude([[:space:]]|<)|Codex([[:space:]]|<)|OpenAI([[:space:]]|<)|Anthropic([[:space:]]|<)|GitHub Copilot|Copilot([[:space:]]|<)|Cursor([[:space:]]|<)|Gemini([[:space:]]|<)|Antigravity([[:space:]]|<)|Pi([[:space:]]|<)|OpenCode([[:space:]]|<)|.*@(anthropic|openai)\.com)' "$MSG_FILE" > "$TMP_FILE" || rc=$?
if [ "$rc" -gt 1 ]; then
    exit "$rc"
fi
cp "$TMP_FILE" "$MSG_FILE"
rm -f "$TMP_FILE"

if [ "${JIDOKA_HOOK_CHAINED:-0}" != "1" ]; then
    export JIDOKA_HOOK_CHAINED=1
    REPO_HOOKS=$(git config --local --get core.hooksPath 2>/dev/null || true)
    if [ -n "$REPO_HOOKS" ]; then
        case "$REPO_HOOKS" in
            /*) NEXT="$REPO_HOOKS/commit-msg" ;;
            *) NEXT="$(git rev-parse --show-toplevel)/$REPO_HOOKS/commit-msg" ;;
        esac
    else
        GIT_DIR=$(git rev-parse --git-common-dir 2>/dev/null || echo ".git")
        NEXT="$GIT_DIR/hooks/commit-msg"
    fi
    if [ -x "$NEXT" ] && [ "$NEXT" != "$0" ]; then
        exec "$NEXT" "$@"
    fi
fi
"#;

const CHAIN_HOOK: &str = r#"#!/bin/sh
set -eu
HOOK_NAME=$(basename "$0")
if [ "${JIDOKA_HOOK_CHAINED:-0}" != "1" ]; then
    export JIDOKA_HOOK_CHAINED=1
    REPO_HOOKS=$(git config --local --get core.hooksPath 2>/dev/null || true)
    if [ -n "$REPO_HOOKS" ]; then
        case "$REPO_HOOKS" in
            /*) NEXT="$REPO_HOOKS/$HOOK_NAME" ;;
            *) NEXT="$(git rev-parse --show-toplevel)/$REPO_HOOKS/$HOOK_NAME" ;;
        esac
    else
        GIT_DIR=$(git rev-parse --git-common-dir 2>/dev/null || echo ".git")
        NEXT="$GIT_DIR/hooks/$HOOK_NAME"
    fi
    if [ -x "$NEXT" ] && [ "$NEXT" != "$0" ]; then
        exec "$NEXT" "$@"
    fi
fi
"#;

/// Prepare a read-only hooks directory (`0o555`) for `GIT_CONFIG_COUNT` (`core.hooksPath`) that
/// strips AI `Co-Authored-By` trailers in `commit-msg` and chains to all standard repository hooks
/// without recursion.
///
/// # Errors
/// Returns an error if the directory or hook scripts cannot be written.
pub fn ensure_trailer_hook_dir(dir: &Path) -> Result<PathBuf, String> {
    let hooks: [(&str, &str); 8] = [
        ("commit-msg", COMMIT_MSG_HOOK),
        ("pre-commit", CHAIN_HOOK),
        ("prepare-commit-msg", CHAIN_HOOK),
        ("post-commit", CHAIN_HOOK),
        ("pre-push", CHAIN_HOOK),
        ("pre-rebase", CHAIN_HOOK),
        ("post-checkout", CHAIN_HOOK),
        ("post-merge", CHAIN_HOOK),
    ];
    let up_to_date = hooks.iter().all(|(name, body)| {
        std::fs::read_to_string(dir.join(name)).is_ok_and(|existing| existing == *body)
    });
    if up_to_date {
        return Ok(dir.to_path_buf());
    }
    if dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    } else {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    for (name, body) in hooks {
        let path = dir.join(name);
        let tmp = dir.join(format!(".{name}.tmp.{}", std::process::id()));
        std::fs::write(&tmp, body).map_err(|e| format!("{}: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o555))
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
        }
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(dir.to_path_buf())
}
