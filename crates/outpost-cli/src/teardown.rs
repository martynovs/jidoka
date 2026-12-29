//! Worktree teardown hygiene and optional `GIT_CONFIG_COUNT` AI-trailer hook chaining.
//!
//! Configuration (`.jidoka/teardown.toml`) is read exclusively from the Mirror's default branch,
//! never from an issue's Worktree.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;

use crate::{
    agent_files,
    worktree::{AGENT_GIT_CONFIG, Worktrees, agent_git_env},
};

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
        match agent_files::command(agent_user, "/bin/sh")
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .current_dir(worktree)
            .args(["-c", cmd_text])
            .output()
        {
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
fn os_birth_as(pid: u32, agent_user: Option<&str>) -> Option<String> {
    let path = format!("/proc/{pid}/stat");
    let stat = if agent_user.is_some() {
        agent_files::read(agent_user, Path::new(&path), METADATA_LIMIT).ok()?
    } else {
        std::fs::read(path).ok()?
    };
    parse_proc_stat(std::str::from_utf8(&stat).ok()?).map(|(_, birth)| birth)
}

#[cfg(target_os = "linux")]
fn os_holders(worktree: &Path, agent_user: Option<&str>) -> Result<Vec<ProcessInfo>, String> {
    let root = worktree
        .canonicalize()
        .map_err(|e| format!("canonicalize {}: {e}", worktree.display()))?;
    if let Some(user) = agent_user {
        return agent_holders(&root, user);
    }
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
            && let Some(birth_id) = os_birth_as(pid, None)
        {
            found.push(ProcessInfo { pid, birth_id });
        }
    }
    Ok(found)
}

#[cfg(target_os = "linux")]
fn agent_holders(root: &Path, user: &str) -> Result<Vec<ProcessInfo>, String> {
    // Outpost cannot inspect other users' procfs links even on a normally configured Host.
    let scan = r#"
        set -efu
        root=$1
        process_stat() {
            if stat=$(/bin/cat "$proc/stat" 2>/dev/null); then
                set -- ${stat##*) }
                case "$1" in Z|X|x) return 1;; esac
                birth=${20}
            elif [ ! -d "$proc" ]; then
                return 1
            else
                echo "cannot inspect $proc/stat" >&2
                exit 2
            fi
        }
        check_link() {
            if dest=$(/usr/bin/readlink -n -- "$1" 2>/dev/null && printf .); then
                dest=${dest%.}
                dest=${dest% (deleted)}
                case "$dest" in "$root"|"$root"/*) holding=yes;; esac
            elif [ -L "$1" ]; then
                unknown=yes
            fi
        }

        uid=$(/usr/bin/id -u)
        pids=$(/bin/ps -u "$uid" -o pid=)
        for pid in $pids; do
            proc=/proc/$pid
            process_stat || continue
            before=$birth
            holding=no
            unknown=no
            check_link "$proc/cwd"
            if [ "$holding" = no ]; then
                if fds=$(/bin/ls -1 -- "$proc/fd" 2>/dev/null); then
                    for fd in $fds; do
                        check_link "$proc/fd/$fd"
                        [ "$holding" = no ] || break
                    done
                else
                    unknown=yes
                fi
            fi
            process_stat || continue
            if [ "$before" != "$birth" ]; then
                echo "Agent process $pid changed identity during Worktree inspection" >&2
                exit 2
            fi
            if [ "$holding" = yes ]; then
                printf '%s %s\n' "$pid" "$birth"
            elif [ "$unknown" = yes ]; then
                echo "cannot inspect Agent process $pid for Worktree activity" >&2
                exit 2
            fi
        done
    "#;
    let out = agent_files::shell(Some(user), scan)
        .arg(root)
        .output()
        .map_err(|why| why.to_string())?;
    parse_agent_holders(&out)
}

#[cfg(target_os = "linux")]
fn parse_agent_holders(out: &std::process::Output) -> Result<Vec<ProcessInfo>, String> {
    if !out.status.success() {
        return Err(format!(
            "Agent process inspection exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = std::str::from_utf8(&out.stdout).map_err(|why| why.to_string())?;
    text.lines()
        .map(|line| {
            let (pid, birth) = line
                .split_once(' ')
                .ok_or("invalid Agent process identity")?;
            Ok(ProcessInfo {
                pid: pid.parse::<u32>().map_err(|why| why.to_string())?,
                birth_id: birth.to_owned(),
            })
        })
        .collect()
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
fn os_birth_as(pid: u32, _agent_user: Option<&str>) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(not(target_os = "linux"))]
fn os_holders(worktree: &Path, agent_user: Option<&str>) -> Result<Vec<ProcessInfo>, String> {
    let out = agent_files::command(agent_user, "lsof")
        .args(["-t", "+D"])
        .arg(worktree)
        .output()
        .map_err(|e| format!("lsof failed: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() || (!out.status.success() && out.status.code() != Some(1)) {
        return Err(format!("lsof exited {}: {}", out.status, stderr.trim()));
    }
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Ok(pid) = line.trim().parse::<u32>()
            && let Some(birth_id) = os_birth_as(pid, None)
        {
            found.push(ProcessInfo { pid, birth_id });
        }
    }
    Ok(found)
}

fn os_signal(pid: u32, sig: i32, agent_user: Option<&str>) -> bool {
    agent_files::command(agent_user, "kill")
        .args([&format!("-{sig}"), &pid.to_string()])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Sweep lingering OS processes holding open files or `cwd` inside `worktree` using OS primitives.
#[must_use]
pub fn sweep_worktree(worktree: &Path) -> SweepReport {
    sweep_worktree_as(worktree, None)
}
#[expect(
    clippy::disallowed_methods,
    reason = "synchronous SIGTERM-to-SIGKILL grace period inside blocking teardown"
)]
fn sweep_worktree_as(worktree: &Path, agent_user: Option<&str>) -> SweepReport {
    sweep_with(
        os_holders(worktree, agent_user),
        std::process::id(),
        os_parent_of,
        |pid| os_birth_as(pid, agent_user),
        |pid, sig| os_signal(pid, sig, agent_user),
        || std::thread::sleep(Duration::from_millis(200)),
    )
}

/// Run the full Worktree retirement pipeline: project cleanup commands (as `agent_user`),
/// birth-time-verified lingering process sweep, and fail-closed Leftovers inspection.
#[must_use]
pub fn retire_worktree(
    git: &Path,
    worktree: &Path,
    config: &TeardownConfig,
    agent_user: Option<&str>,
    default_oid: &str,
) -> TeardownReport {
    retire_in(git, worktree, config, agent_user, default_oid, None)
}

pub(crate) fn retire_in(
    git: &Path,
    worktree: &Path,
    config: &TeardownConfig,
    agent_user: Option<&str>,
    default_oid: &str,
    git_dir: Option<&Path>,
) -> TeardownReport {
    let cleanup_failures = run_cleanup_commands(worktree, &config.cleanup, agent_user);
    let sweep = sweep_worktree_as(worktree, agent_user);
    let leftovers = if is_oid(default_oid) {
        inspect_leftovers_as(git, worktree, default_oid, agent_user, git_dir)
    } else {
        Err("no verified Mirror default commit".to_owned())
    };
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

pub(crate) fn inspect_leftovers_as(
    git: &Path,
    worktree: &Path,
    default_ref: &str,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
) -> Result<Leftovers, String> {
    let status = git_at(git, worktree, agent_user, git_dir)
        .args([
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])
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
        let out = git_at(git, worktree, None, None)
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
    let mut cmd = agent_git_env(agent_user);
    cmd.args(["GIT_NO_LAZY_FETCH=1", "GIT_GRAFT_FILE=/dev/null"])
        .arg(git)
        .arg("--no-optional-locks")
        .args(AGENT_GIT_CONFIG);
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
            .arg("--git-dir")
            .arg(git_dir)
            .arg("--work-tree")
            .arg(worktree);
    }
    command
}

const METADATA_LIMIT: usize = 4096;

fn metadata_path(bytes: &[u8]) -> Option<&Path> {
    let value = std::str::from_utf8(bytes).ok()?;
    let value = value.strip_suffix('\n').unwrap_or(value);
    (!value.is_empty() && !value.contains(['\0', '\n', '\r'])).then(|| Path::new(value))
}

fn linked_git_dir(worktree: &Path, agent_user: Option<&str>) -> Option<PathBuf> {
    if !std::fs::symlink_metadata(worktree).ok()?.is_dir() {
        return None;
    }
    let dot_git = worktree.join(".git");
    if !std::fs::symlink_metadata(&dot_git).ok()?.is_file() {
        return None;
    }
    let text = agent_files::read(agent_user, &dot_git, METADATA_LIMIT).ok()?;
    let metadata = worktree.join(metadata_path(text.strip_prefix(b"gitdir: ")?)?);
    std::fs::canonicalize(metadata).ok()
}

fn registered_common_dir(
    metadata: &Path,
    worktree: &Path,
    agent_user: Option<&str>,
) -> Option<PathBuf> {
    let backlink = agent_files::read(agent_user, &metadata.join("gitdir"), METADATA_LIMIT).ok()?;
    let backlink = metadata.join(metadata_path(&backlink)?);
    let common = agent_files::read(agent_user, &metadata.join("commondir"), METADATA_LIMIT).ok()?;
    if !backlink.ends_with(".git")
        || std::fs::canonicalize(backlink.parent()?).ok()?
            != std::fs::canonicalize(worktree).ok()?
    {
        return None;
    }
    std::fs::canonicalize(metadata.join(metadata_path(&common)?)).ok()
}

/// Resolve only a linked Worktree whose Git metadata points back to its own checkout.
pub(crate) fn parent_git_repo(worktree: &Path, agent_user: Option<&str>) -> Option<PathBuf> {
    let metadata = linked_git_dir(worktree, agent_user)?;
    let worktrees_dir = metadata.parent()?;
    let repo_git = worktrees_dir.parent()?;
    if !worktrees_dir.ends_with("worktrees") || !repo_git.ends_with(".git") {
        return None;
    }
    if registered_common_dir(&metadata, worktree, agent_user)? != repo_git {
        return None;
    }
    Some(repo_git.parent()?.to_path_buf())
}

/// Enumerate inactive linked Worktrees without inspecting or changing their Git history.
pub(crate) fn sweep_candidates(
    bases: &[PathBuf],
    active_cwds: &BTreeSet<PathBuf>,
    agent_user: Option<&str>,
) -> Vec<(PathBuf, PathBuf)> {
    let canonical_active: BTreeSet<_> = active_cwds
        .iter()
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect();
    let mut candidates = Vec::new();
    for base in bases {
        let trees = base.join("worktrees");
        let repos = base.join("repos");
        if ![&trees, &repos]
            .into_iter()
            .all(|path| std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()))
        {
            continue;
        }
        let (Ok(entries), Ok(repos)) = (std::fs::read_dir(trees), std::fs::canonicalize(repos))
        else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let worktree = entry.path();
            let Ok(canonical) = std::fs::canonicalize(&worktree) else {
                continue;
            };
            if active_cwds.iter().any(|cwd| cwd.starts_with(&worktree))
                || canonical_active
                    .iter()
                    .any(|cwd| cwd.starts_with(&canonical))
            {
                continue;
            }
            if let Some(repo) = parent_git_repo(&worktree, agent_user)
                .filter(|repo| repo.parent() == Some(repos.as_path()))
            {
                candidates.push((worktree, repo));
            }
        }
    }
    candidates
}

pub(crate) fn worktree_has_holders(
    worktree: &Path,
    agent_user: Option<&str>,
) -> Result<bool, String> {
    os_holders(worktree, agent_user).map(|holders| !holders.is_empty())
}

fn is_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Remove a clean linked Worktree using a verified Mirror default OID, preserving local refs.
///
/// # Errors
/// Returns an error when Git metadata or clean state cannot be verified or removal fails.
pub fn remove_clean_worktree(
    git: &Path,
    worktree: &Path,
    default_oid: &str,
    agent_user: Option<&str>,
) -> Result<bool, String> {
    let Some(repo) = parent_git_repo(worktree, agent_user) else {
        return Ok(false);
    };
    remove_from_repo(git, &repo, worktree, default_oid, agent_user, None, None)
}

pub(crate) fn remove_from_repo(
    git: &Path,
    repo: &Path,
    worktree: &Path,
    default_oid: &str,
    agent_user: Option<&str>,
    git_dir: Option<&Path>,
    expected_branch: Option<&str>,
) -> Result<bool, String> {
    if !is_oid(default_oid) {
        return Ok(false);
    }
    let trees = Worktrees::new(git).with_agent_user(agent_user.map(str::to_owned));
    let Some(metadata) = trees.checkout_metadata(repo, worktree)? else {
        return Ok(false);
    };
    if git_dir.is_some_and(|expected| expected != metadata.as_path()) {
        return Ok(false);
    }
    let at_checkout = || git_at(git, worktree, agent_user, Some(&metadata));
    let at_clone = || {
        let mut command = git_cmd(git, agent_user);
        command.arg("-C").arg(repo).arg("--git-dir=.git");
        command
    };
    let checkout_head = || {
        let out = at_checkout()
            .args(["rev-parse", "--verify", "HEAD^{commit}"])
            .output()
            .map_err(|why| why.to_string())?;
        let head = String::from_utf8(out.stdout).map_err(|why| why.to_string())?;
        if !out.status.success() || !is_oid(head.trim()) {
            return Err("cannot verify the Worktree's HEAD".to_owned());
        }
        Ok(head)
    };
    let head = checkout_head()?;
    let branch = expected_branch
        .filter(|name| !matches!(*name, "main" | "master"))
        .map(|name| format!("refs/heads/{name}"))
        .filter(|reference| {
            at_checkout()
                .args(["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])
                .output()
                .is_ok_and(|out| {
                    out.status.success()
                        && out.stdout.strip_suffix(b"\n") == Some(reference.as_bytes())
                })
        });
    if inspect_leftovers_as(git, worktree, default_oid, agent_user, Some(&metadata))?
        != Leftovers::Clean
        || trees.checkout_metadata(repo, worktree)?.as_ref() != Some(&metadata)
        || checkout_head()? != head
    {
        return Ok(false);
    }

    if agent_user.is_some() && !os_holders(worktree, agent_user)?.is_empty() {
        return Ok(false);
    }
    // No --force: Git must also confirm the Worktree is unlocked and still clean.
    let removed = at_clone()
        .args(["worktree", "remove", "--"])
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
    if !matches!(
        std::fs::symlink_metadata(worktree),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    ) {
        return Ok(false);
    }

    if let Some(branch) = branch {
        delete_unused_branch(at_clone, &branch, head.trim());
    }
    remove_worktree_notes(worktree, agent_user);
    Ok(true)
}

fn delete_unused_branch(at_clone: impl Fn() -> Command, branch: &str, head: &str) {
    let Ok(list) = at_clone()
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
    else {
        return;
    };
    if !list.status.success()
        || list
            .stdout
            .split(|byte| *byte == 0)
            .any(|field| field.strip_prefix(b"branch ") == Some(branch.as_bytes()))
    {
        return;
    }
    drop(
        at_clone()
            .args(["update-ref", "--no-deref", "-d", branch, head])
            .output(),
    );
}

fn remove_worktree_notes(worktree: &Path, agent_user: Option<&str>) {
    if let Some(name) = worktree.file_name().and_then(std::ffi::OsStr::to_str) {
        drop(agent_files::remove(
            agent_user,
            &worktree.with_file_name(format!("{name}.session")),
        ));
        drop(agent_files::remove(
            agent_user,
            &Worktrees::review_note(worktree),
        ));
        let (base, suffix) = name.split_once('.').unwrap_or((name, ""));
        if !suffix.is_empty() {
            let current = worktree.with_file_name(format!("{base}.current"));
            if agent_files::read(agent_user, &current, METADATA_LIMIT)
                .is_ok_and(|value| value.strip_suffix(b"\n").unwrap_or(&value) == suffix.as_bytes())
            {
                drop(agent_files::remove(agent_user, &current));
            }
        }
        let read_only = worktree.with_file_name(format!("{base}.read-only-current"));
        if agent_files::read(agent_user, &read_only, METADATA_LIMIT).is_ok_and(|value| {
            std::str::from_utf8(&value)
                .ok()
                .and_then(|text| text.split_once('\n'))
                .is_some_and(|(_, selected)| selected == suffix)
        }) {
            drop(agent_files::remove(agent_user, &read_only));
        }
    }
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
    ensure_trailer_hook_dir_as(dir, None)
}

pub(crate) fn ensure_trailer_hook_dir_as(
    dir: &Path,
    agent_user: Option<&str>,
) -> Result<PathBuf, String> {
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
        agent_files::read(agent_user, &dir.join(name), body.len())
            .is_ok_and(|existing| existing == body.as_bytes())
    });
    if up_to_date {
        return Ok(dir.to_path_buf());
    }
    let chmod = |mode: &str| {
        let output = agent_files::command(agent_user, "chmod")
            .arg(mode)
            .arg(dir)
            .output()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!("{}: chmod exited {}", dir.display(), output.status))
        }
    };
    agent_files::create_dir_all(agent_user, dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    chmod("0755")?;
    for (name, body) in hooks {
        let path = dir.join(name);
        agent_files::write(agent_user, &path, body.as_bytes(), true)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    chmod("0555")?;
    Ok(dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::{METADATA_LIMIT, delete_unused_branch, git_cmd, sweep_candidates};
    use std::{
        collections::BTreeSet,
        fs,
        path::{Path, PathBuf},
    };

    fn temp_dir() -> PathBuf {
        let mut random = [0; 8];
        getrandom::fill(&mut random).unwrap();
        let path =
            std::env::temp_dir().join(format!("jidoka-teardown-{:x}", u64::from_ne_bytes(random)));
        fs::create_dir(&path).unwrap();
        path
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn holder_inspection_never_treats_partial_results_as_a_complete_sweep() {
        let inspect = |script: &str| {
            let out = super::agent_files::shell(None, script).output().unwrap();
            super::parse_agent_holders(&out)
        };
        assert_eq!(
            inspect("printf '123 456\\n'").unwrap(),
            vec![super::ProcessInfo {
                pid: 123,
                birth_id: "456".to_owned()
            }]
        );
        assert_eq!(
            inspect("printf '123 456\\n789\\n'").unwrap_err(),
            "invalid Agent process identity"
        );
        let failure =
            inspect("printf '123 456\\n'; echo 'identity changed' >&2; exit 2").unwrap_err();
        assert!(failure.contains("identity changed"), "{failure}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unavailable_agent_inspection_never_uses_the_outpost_process_view() {
        use std::process::{Command, Stdio};

        let dir = crate::agent_files::tests::Scratch::new().unwrap();
        let user = Some("invalid\0user");
        super::worktree_has_holders(&dir.0, user).unwrap_err();

        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let birth = super::os_birth_as(child.id(), None);
        let inaccessible = super::os_birth_as(child.id(), user);
        assert!(child.wait().unwrap().success());
        assert!(birth.is_some());
        assert_eq!(inaccessible, None);
    }

    #[test]
    fn candidates_require_host_clone_and_reciprocal_metadata_and_skip_active_cwds() {
        let base = temp_dir();
        let repo = base.join("repos/project");
        let outside = base.join("outside/project");
        let worktrees = base.join("worktrees");
        let link = |name: &str, clone: &Path| {
            let path = worktrees.join(name);
            let metadata = clone.join(".git/worktrees").join(name);
            fs::create_dir_all(&path).unwrap();
            fs::create_dir_all(&metadata).unwrap();
            fs::write(
                path.join(".git"),
                format!("gitdir: {}\n", metadata.display()),
            )
            .unwrap();
            fs::write(metadata.join("commondir"), "../..\n").unwrap();
            fs::write(
                metadata.join("gitdir"),
                format!("{}\n", path.join(".git").display()),
            )
            .unwrap();
            path
        };
        let idle = link("idle", &repo);
        let active = link("active", &repo);
        let forged = link("forged", &repo);
        let redirected = link("redirected", &repo);
        fs::write(
            repo.join(".git/worktrees/redirected/commondir"),
            "../../..\n",
        )
        .unwrap();
        assert_eq!(super::parent_git_repo(&redirected, None), None);
        let oversized = link("oversized", &repo);
        let misplaced = link("misplaced", &outside);
        let nested = active.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::copy(active.join(".git"), forged.join(".git")).unwrap();
        fs::write(oversized.join(".git"), vec![b'x'; METADATA_LIMIT + 1]).unwrap();
        fs::write(worktrees.join("marker.session"), "").unwrap();
        fs::write(
            idle.join("local-changes"),
            "must not be inspected or modified",
        )
        .unwrap();
        assert_eq!(
            sweep_candidates(std::slice::from_ref(&base), &BTreeSet::from([nested]), None),
            vec![(idle.clone(), fs::canonicalize(repo).unwrap())]
        );
        assert!(idle.join("local-changes").exists());
        assert!(misplaced.exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn branch_deletion_requires_the_expected_oid_and_no_checkout() {
        let base = temp_dir();
        let at_clone = || {
            let mut command = git_cmd(Path::new("git"), None);
            command.current_dir(&base).args([
                "-c",
                "user.name=Jidoka",
                "-c",
                "user.email=jidoka@example.com",
            ]);
            command
        };
        let git = |args: &[&str]| {
            let out = at_clone().args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {:?}", out.stderr);
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["init", "-b", "main"]);
        git(&["commit", "--allow-empty", "-m", "first"]);
        git(&["branch", "candidate"]);
        let first = git(&["rev-parse", "HEAD"]);
        git(&["commit", "--allow-empty", "-m", "second"]);
        let second = git(&["rev-parse", "HEAD"]);

        delete_unused_branch(at_clone, "refs/heads/main", second.trim());
        delete_unused_branch(at_clone, "refs/heads/candidate", second.trim());
        assert_eq!(git(&["rev-parse", "refs/heads/main"]), second);
        assert_eq!(git(&["rev-parse", "refs/heads/candidate"]), first);
        delete_unused_branch(at_clone, "refs/heads/candidate", first.trim());
        assert_eq!(git(&["branch", "--list", "candidate"]), "");

        fs::remove_dir_all(base).unwrap();
    }
}
