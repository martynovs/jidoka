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
pub(crate) fn default_ref_in(
    git: &Path,
    worktree: &Path,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
) -> String {
    git_at(git, worktree, agent_user, git_dir)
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
    retire_in(git, worktree, config, agent_user, default_ref, None)
}

pub(crate) fn retire_in(
    git: &Path,
    worktree: &Path,
    config: &TeardownConfig,
    agent_user: Option<&str>,
    default_ref: &str,
    git_dir: Option<&Path>,
) -> TeardownReport {
    let cleanup_failures = run_cleanup_commands(worktree, &config.cleanup, agent_user);
    let sweep = sweep_worktree(worktree);
    let leftovers = inspect_leftovers_as(git, worktree, default_ref, agent_user, git_dir);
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
    inspect_leftovers_as(git, worktree, default_ref, None, None)
}

fn inspect_leftovers_as(
    git: &Path,
    worktree: &Path,
    default_ref: &str,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
) -> Result<Leftovers, String> {
    let status = git_at(git, worktree, agent_user, git_dir)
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
    let rev_list = git_at(git, worktree, agent_user, git_dir)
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
    if is_squash_merged_as(git, worktree, default_ref, agent_user, git_dir)? {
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
    is_squash_merged_as(git, worktree, default_ref, None, None)
}

fn is_squash_merged_as(
    git: &Path,
    worktree: &Path,
    default_ref: &str,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
) -> Result<bool, String> {
    let base_tree = git_at(git, worktree, agent_user, git_dir)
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
    let merged = git_at(git, worktree, agent_user, git_dir)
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

/// Build a hardened `git` [`Command`], running under `sudo -n -u <user> -H` when `agent_user` is set.
fn git_cmd(git: &Path, agent_user: Option<&str>) -> Command {
    let mut cmd = if let Some(user) = agent_user {
        let mut c = Command::new("sudo");
        c.args(["-n", "-u", user, "-H", "--"]).arg(git);
        c
    } else {
        Command::new(git)
    };
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ]);
    cmd
}

fn git_at(
    git: &Path,
    worktree: &Path,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
) -> Command {
    let mut command = git_cmd(git, agent_user);
    command.arg("-C").arg(worktree);
    if let Some(git_dir) = git_dir {
        command
            .env_remove("GIT_COMMON_DIR")
            .arg("--git-dir")
            .arg(git_dir);
    }
    command
}

pub(crate) fn fetch_repo(git: &Path, repo: &Path, agent_user: Option<&str>) {
    drop(
        git_cmd(git, agent_user)
            .arg("-C")
            .arg(repo)
            .args(["fetch", "--prune", "--quiet", "origin"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .output(),
    );
}

/// Resolve the parent Git Clone root of a linked Worktree (`<repo>/.git/worktrees/<name>`).
fn parent_git_repo(worktree: &Path) -> Option<PathBuf> {
    let dot_git = worktree.join(".git");
    if !dot_git.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let raw = text.strip_prefix("gitdir: ")?;
    let raw = raw.strip_suffix('\n').unwrap_or(raw);
    let gitdir = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        worktree.join(raw)
    };
    let worktrees_dir = gitdir.parent()?;
    if worktrees_dir.file_name().and_then(std::ffi::OsStr::to_str) != Some("worktrees") {
        return None;
    }
    let repo_git = worktrees_dir.parent()?;
    if repo_git.file_name().and_then(std::ffi::OsStr::to_str) != Some(".git") {
        return None;
    }
    std::fs::canonicalize(repo_git.parent()?).ok()
}

/// Best-effort `git fetch --prune --quiet origin` on `worktree`'s parent Clone so `default_ref`
/// reflects recently merged work before Leftovers inspection.
pub fn fetch_origin(git: &Path, worktree: &Path, agent_user: Option<&str>) {
    let Some(repo) = parent_git_repo(worktree) else {
        return;
    };
    fetch_repo(git, &repo, agent_user);
}

/// Remove a clean linked Worktree, its local non-default branch, and its sibling `.session`
/// marker (and matching `.current` pointer for `fresh` Worktrees). Returns `Ok(false)` when
/// `worktree` is not a linked Worktree or `default_ref` is missing/`"HEAD"` (fail-closed).
///
/// # Errors
/// Returns an error if `git worktree remove` fails.
pub fn remove_clean_worktree(
    git: &Path,
    worktree: &Path,
    default_ref: &str,
    agent_user: Option<&str>,
) -> Result<bool, String> {
    let Some(repo) = parent_git_repo(worktree) else {
        return Ok(false);
    };
    remove_from_repo(git, &repo, worktree, default_ref, agent_user, None)
}

pub(crate) fn remove_from_repo(
    git: &Path,
    repo: &Path,
    worktree: &Path,
    default_ref: &str,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
) -> Result<bool, String> {
    if default_ref.is_empty() || default_ref == "HEAD" {
        return Ok(false);
    }
    let branch = git_at(git, worktree, agent_user, git_dir)
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            (!name.is_empty()).then_some(name)
        });
    // Omit `--force` so concurrent modifications in the TOCTOU window fail safely instead of wiping dirty files.
    let removed = git_cmd(git, agent_user)
        .arg("-C")
        .arg(repo)
        .args(["worktree", "remove"])
        .arg(worktree)
        .output()
        .map_err(|e| format!("git worktree remove failed: {e}"))?;
    if !removed.status.success() {
        return Err(format!(
            "git worktree remove exited {}: {}",
            removed.status,
            String::from_utf8_lossy(&removed.stderr).trim()
        ));
    }
    drop(
        git_cmd(git, agent_user)
            .arg("-C")
            .arg(repo)
            .args(["worktree", "prune"])
            .output(),
    );
    let default_branch = default_ref.strip_prefix("origin/").unwrap_or(default_ref);
    if let Some(branch) = branch
        && branch != "main"
        && branch != "master"
        && branch != default_branch
    {
        drop(
            git_cmd(git, agent_user)
                .arg("-C")
                .arg(repo)
                .args(["branch", "-D", &branch])
                .output(),
        );
    }
    if let Some(name) = worktree.file_name().and_then(std::ffi::OsStr::to_str) {
        drop(std::fs::remove_file(
            worktree.with_file_name(format!("{name}.session")),
        ));
        drop(std::fs::remove_file(
            crate::worktree::Worktrees::review_note(worktree),
        ));
        if let Some((base, worker_suffix)) = name.split_once('.') {
            let current_path = worktree.with_file_name(format!("{base}.current"));
            if std::fs::read_to_string(&current_path).is_ok_and(|val| val.trim() == worker_suffix) {
                drop(std::fs::remove_file(current_path));
            }
        }
    }
    Ok(true)
}

/// Periodically reconcile and remove clean linked Worktrees under each `<base>/worktrees/` that
/// are not currently in use by any running terminal or bound Worker in `active_cwds`.
///
/// Fetches `origin` at most once per parent Clone per sweep so `default_ref` includes newly
/// merged work, fails closed when `default_ref` is `"HEAD"`, and removes only Worktrees where
/// [`inspect_leftovers`] reports [`Leftovers::Clean`].
#[must_use]
pub fn sweep_clean_worktrees(
    git: &Path,
    bases: &[PathBuf],
    active_cwds: &BTreeSet<PathBuf>,
    agent_user: Option<&str>,
) -> usize {
    let mut fetched_repos = BTreeSet::new();
    let mut removed = 0;
    let trees = crate::worktree::Worktrees::new(git).with_agent_user(agent_user.map(str::to_owned));
    for base in bases {
        let (Ok(entries), Ok(repos)) = (
            std::fs::read_dir(base.join("worktrees")),
            std::fs::canonicalize(base.join("repos")),
        ) else {
            continue;
        };
        for entry in entries.flatten() {
            let wt = entry.path();
            if !wt.is_dir() {
                continue;
            }
            let canon = std::fs::canonicalize(&wt).unwrap_or_else(|_| wt.clone());
            if active_cwds.contains(&wt) || active_cwds.contains(&canon) {
                continue;
            }
            let Some(repo) =
                parent_git_repo(&wt).filter(|repo| repo.parent() == Some(repos.as_path()))
            else {
                continue;
            };
            let Ok(Some(git_dir)) = trees.checkout_metadata(&repo, &wt) else {
                continue;
            };
            if fetched_repos.insert(repo.clone()) {
                fetch_repo(git, &repo, agent_user);
            }
            let default_ref = default_ref_in(git, &wt, agent_user, Some(&git_dir));
            if default_ref.is_empty() || default_ref == "HEAD" {
                continue;
            }
            if matches!(
                inspect_leftovers_as(git, &wt, &default_ref, agent_user, Some(&git_dir)),
                Ok(Leftovers::Clean)
            ) && trees
                .checkout_metadata(&repo, &wt)
                .is_ok_and(|current| current.as_ref() == Some(&git_dir))
                && remove_from_repo(git, &repo, &wt, &default_ref, agent_user, Some(&git_dir))
                    .unwrap_or(false)
            {
                removed += 1;
            }
        }
    }
    removed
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
