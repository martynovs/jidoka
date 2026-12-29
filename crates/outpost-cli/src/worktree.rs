//! The Worktree of an issue and a Role ([work](../../../docs/work.md#sessions-and-worktrees)): a git worktree of the Host's one clone of the
//! Project's repository. A read-only Role can use a detached Worktree when its previous Worktree cannot be brought to the published
//! commit without losing Leftovers. That it is a worktree of one clone matters to the Agents:
//! Claude Code keys the trust it asks for on the root of the clone, so the one clone is trusted once and every Worktree of it is.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::agent_files;

/// Clear credentials from Git commands, including same-user fixture and Mirror commands.
pub(crate) fn agent_command(user: Option<&str>, program: &OsStr) -> Command {
    let mut command = agent_files::command(user, program);
    if user.is_none() {
        command
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)));
    }
    command
}

pub(crate) const AGENT_GIT_CONFIG: [&str; 6] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "submodule.recurse=false",
];

pub(crate) fn agent_git_env(user: Option<&str>) -> Command {
    // The Host gates access; Git metadata inside it must remain traversable for Outpost checks.
    let mut command = agent_command(user, OsStr::new("/bin/sh"));
    command.args([
        "-c",
        "umask 022; exec /usr/bin/env \"$@\"",
        "jidoka-agent-git",
    ]);
    command.args([
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_CONFIG_GLOBAL=/dev/null",
        "GIT_TERMINAL_PROMPT=0",
        "GIT_NO_REPLACE_OBJECTS=1",
        "GIT_ALLOW_PROTOCOL=",
    ]);
    command
}

pub(crate) fn agent_git(user: Option<&str>, program: &OsStr) -> Command {
    let mut command = agent_git_env(user);
    command.arg(program).args(AGENT_GIT_CONFIG);
    command
}

/// The arguments of a command run in the clone at `clone`.
fn in_clone<'a>(clone: &'a OsStr, args: &[&'a OsStr]) -> Vec<&'a OsStr> {
    let mut all = vec![OsStr::new("-C"), clone];
    all.extend_from_slice(args);
    all
}

/// The program that makes checkouts.
#[derive(Debug, Clone)]
pub struct Worktrees {
    program: PathBuf,
    agent_user: Option<String>,
}
/// The registration verified when a managed Worker receives Git authority.
#[derive(Debug)]
pub(crate) struct CheckedWorktree {
    trees: Worktrees,
    clone: PathBuf,
    path: PathBuf,
    metadata: PathBuf,
}

impl CheckedWorktree {
    pub(crate) fn clone_dir(&self) -> &Path {
        &self.clone
    }

    pub(crate) fn git_dir(&self) -> Result<&Path, String> {
        if self
            .trees
            .checkout_metadata(&self.clone, &self.path)?
            .as_ref()
            != Some(&self.metadata)
        {
            return Err(format!(
                "Worktree {} no longer has its assigned Git registration",
                self.path.display()
            ));
        }
        Ok(&self.metadata)
    }

    pub(crate) fn head(&self) -> Result<String, String> {
        self.trees.commit_in(&self.path, self.git_dir()?, "HEAD")
    }
}

impl Worktrees {
    /// Checkouts made by `program`, which is `git`, or a program that takes its arguments.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            agent_user: None,
        }
    }

    pub(crate) fn with_agent_user(mut self, user: Option<String>) -> Self {
        self.agent_user = user;
        self
    }

    fn checkout_git(&self) -> Command {
        agent_git(self.agent_user.as_deref(), self.program.as_os_str())
    }

    /// Run the program, and say what it said of itself when it fails: the code it ended with and its error output.
    fn run<I, S>(&self, args: I) -> Result<std::process::Output, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.checkout_git()
            .args(args)
            .output()
            .map_err(|error| format!("{}: {error}", self.program.display()))
    }

    fn succeeds<I, S>(&self, args: I) -> Result<(), String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let output = self.run(args)?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!(
            "{} ended with {}: {}",
            self.program.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    pub(crate) fn head(&self, dir: &Path) -> Result<String, String> {
        self.commit(dir, "HEAD")
    }

    pub(crate) fn check_checkout(
        self,
        clone: PathBuf,
        path: PathBuf,
    ) -> Result<Option<CheckedWorktree>, String> {
        let metadata = self.checkout_metadata(&clone, &path)?;
        Ok(metadata.map(|metadata| CheckedWorktree {
            trees: self,
            clone,
            path,
            metadata,
        }))
    }

    fn has_checkout(&self, clone: &Path, worktree: &Path) -> Result<bool, String> {
        self.checkout_metadata(clone, worktree)
            .map(|metadata| metadata.is_some())
    }

    pub(crate) fn checkout_metadata(
        &self,
        clone: &Path,
        worktree: &Path,
    ) -> Result<Option<PathBuf>, String> {
        if !worktree.parent().is_some_and(|parent| {
            std::fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.is_dir())
        }) || !std::fs::symlink_metadata(worktree).is_ok_and(|metadata| metadata.is_dir())
            || !std::fs::symlink_metadata(worktree.join(".git"))
                .is_ok_and(|metadata| metadata.is_file())
        {
            return Ok(None);
        }
        let git_dir = clone.join(".git");
        let assigned = match std::fs::canonicalize(&git_dir) {
            Ok(assigned) => assigned,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let checkout = self
            .checkout_git()
            .arg("-C")
            .arg(worktree)
            .args(["--git-dir=.git", "rev-parse", "--absolute-git-dir"])
            .output()
            .map_err(|why| why.to_string())?;
        if !checkout.status.success() {
            return Ok(None);
        }
        let git_dir = std::str::from_utf8(&checkout.stdout).map_err(|why| why.to_string())?;
        let metadata = std::fs::canonicalize(git_dir.strip_suffix('\n').unwrap_or(git_dir))
            .map_err(|why| why.to_string())?;
        if metadata.parent() != Some(assigned.join("worktrees").as_path()) {
            return Ok(None);
        }
        Ok(self
            .registration_matches(&metadata, &assigned, worktree)?
            .then_some(metadata))
    }

    fn registration_matches(
        &self,
        metadata: &Path,
        assigned: &Path,
        worktree: &Path,
    ) -> Result<bool, String> {
        let user = self.agent_user.as_deref();
        if user.is_some()
            && !agent_command(user, OsStr::new("/bin/sh"))
                .args([
                    "-c",
                    r#"test -O "$1" && test -O "$1/.git" && test -O "$2""#,
                    "jidoka-owner",
                ])
                .arg(worktree)
                .arg(metadata)
                .status()
                .map_err(|why| why.to_string())?
                .success()
        {
            return Ok(false);
        }
        let common = Self::read_note(user, &metadata.join("commondir"))?
            .ok_or("linked Worktree has no Clone metadata")?;
        if !std::fs::canonicalize(metadata.join(common.strip_suffix('\n').unwrap_or(&common)))
            .is_ok_and(|common| common == assigned)
        {
            return Ok(false);
        }
        // Git follows the checkout's pointer even if it resolves to another linked Worktree in the Clone.
        let Some(backlink) = Self::read_note(user, &metadata.join("gitdir"))? else {
            return Ok(false);
        };
        let registered = metadata.join(backlink.strip_suffix('\n').unwrap_or(&backlink));
        let expected = std::fs::canonicalize(worktree).map_err(|why| why.to_string())?;
        Ok(registered.ends_with(".git")
            && registered.parent().is_some_and(|parent| {
                std::fs::canonicalize(parent).is_ok_and(|path| path == expected)
            }))
    }

    fn commit(&self, dir: &Path, reference: &str) -> Result<String, String> {
        self.commit_in(dir, Path::new(".git"), reference)
    }

    fn commit_in(&self, dir: &Path, git_dir: &Path, reference: &str) -> Result<String, String> {
        let output = self
            .checkout_git()
            .arg("-C")
            .arg(dir)
            .arg("--git-dir")
            .arg(git_dir)
            .args(["rev-parse", "--verify", reference])
            .output()
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let head = String::from_utf8_lossy(&output.stdout);
        let head = head.trim();
        if output.status.success()
            && matches!(head.len(), 40 | 64)
            && head.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(head.to_owned());
        }
        Err(format!(
            "cannot identify the commit in Worktree {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    /// Prepare a Worktree in an isolated Clone from an already verified `published` tip.
    /// A fresh Worker gets a sibling Worktree. Without a verified tip only an existing
    /// Worktree with a Session can be resumed; the caller must first verify Clone isolation.
    ///
    /// # Errors
    /// Returns an error when the Worktree cannot be identified or made from the verified tip.
    pub fn ready(
        &self,
        repo: &Path,
        dir: &Path,
        published: Option<&str>,
        local: &str,
        fresh: Option<&str>,
        active: &BTreeSet<PathBuf>,
    ) -> Result<PathBuf, String> {
        let current = match fresh {
            Some(worker) => Some(worker.to_owned()),
            None => self.current(dir)?,
        };
        let (tree, local) = match &current {
            Some(worker) => (Self::beside(dir, worker), format!("{local}-{worker}")),
            None => (dir.to_path_buf(), local.to_owned()),
        };
        if Self::in_use(&tree, active) {
            return Err("the Worktree is already bound to another running terminal".to_owned());
        }
        if self.has_checkout(repo, &tree)? {
            if let Some(tip) = published {
                self.fast_forward_clean(&tree, tip);
            } else if !Self::resumable(&tree) {
                return Err(
                    "only a Worktree with a Session can resume without a verified Forge tip"
                        .to_owned(),
                );
            }
        } else {
            let tip = published.ok_or("a new Worktree requires a verified Forge tip")?;
            self.make(repo.as_os_str(), &tree, tip, Some(&local))?;
        }
        if let (Some(worker), Some(_)) = (fresh, published) {
            let note = Self::beside(dir, "current");
            self.write_note(&note, worker)?;
        }
        Ok(tree)
    }

    /// Reuse a clean Worktree if it can reach the published commit by fast-forward, otherwise leave it intact.
    pub(crate) fn ready_read_only(
        &self,
        repo: &Path,
        dir: &Path,
        published: Option<&str>,
        worker: &str,
        fresh: bool,
        active: &BTreeSet<PathBuf>,
    ) -> Result<PathBuf, String> {
        // Keep the read-only Worktree out of the writable Role's `.current` lookup.
        let note = Self::beside(dir, "read-only-current");
        let user = self.agent_user.as_deref();
        let prior = Self::read_note(user, &note)?;
        let prior = prior.as_deref().and_then(|text| text.split_once('\n'));
        let (tree, suffix) = self.review_location(dir, &note, prior.map(|(_, suffix)| suffix))?;
        // The Session may predate this Worker. Pin the selected commit before hooks can move HEAD.
        let remember = |suffix: &str, head: &str| {
            let value = format!("{worker} {head}\n{suffix}");
            self.write_note(&note, &value)
        };
        let registered = tree.join(".git").exists() && self.has_checkout(repo, &tree)?;
        if registered
            && let Some((pin, _)) = prior
            && let Some(head) = self.resume_review(&tree, worker, pin, active)?
        {
            // Older notes identify only the Worker. Keep its Session resumable offline.
            if pin == worker {
                remember(&suffix, &head)?;
            }
            return Ok(tree);
        }

        let head = published.ok_or("a new review Worktree requires a verified Forge tip")?;
        let (tree, suffix) = if !fresh
            && registered
            && !Self::in_use(&tree, active)
            && self.fast_forward_clean(&tree, head)
        {
            (tree, suffix)
        } else {
            let suffix = format!("read-only.{worker}.{head}");
            let tree = Self::beside(dir, &suffix);
            Self::require_idle(&tree, active)?;
            self.checkout_review(repo, &tree, head)?;
            (tree, suffix)
        };
        remember(&suffix, head)?;
        Ok(tree)
    }

    fn resume_review(
        &self,
        tree: &Path,
        worker: &str,
        pin: &str,
        active: &BTreeSet<PathBuf>,
    ) -> Result<Option<String>, String> {
        let mut selection = pin.splitn(2, ' ');
        if selection.next() != Some(worker)
            || !Self::review_pinned(tree, worker, self.agent_user.as_deref())?
        {
            return Ok(None);
        }
        Self::require_idle(tree, active)?;
        let head = self.head(tree)?;
        if let Some(expected) = selection.next()
            && head != expected
        {
            return Err(format!(
                "review Worktree {} no longer matches the pinned commit {expected}",
                tree.display()
            ));
        }
        // Hooks can move HEAD even on the first attempt, before a Session exists.
        Ok(Self::resumable(tree).then_some(head))
    }

    fn review_location(
        &self,
        dir: &Path,
        note: &Path,
        prior: Option<&str>,
    ) -> Result<(PathBuf, String), String> {
        let suffix = match prior {
            Some(suffix) if suffix.is_empty() || Self::valid_suffix(suffix) => suffix.to_owned(),
            Some(_) => return Err(format!("invalid Worktree suffix in {}", note.display())),
            None => self.current(dir)?.unwrap_or_default(),
        };
        let tree = if suffix.is_empty() {
            dir.to_path_buf()
        } else {
            Self::beside(dir, &suffix)
        };
        Ok((tree, suffix))
    }

    fn require_idle(tree: &Path, active: &BTreeSet<PathBuf>) -> Result<(), String> {
        if Self::in_use(tree, active) {
            return Err(
                "the review Worktree is already bound to another running terminal".to_owned(),
            );
        }
        Ok(())
    }

    fn checkout_review(&self, repo: &Path, tree: &Path, head: &str) -> Result<(), String> {
        if !tree.join(".git").exists() {
            self.make(repo.as_os_str(), tree, head, None)?;
        } else if !self.has_checkout(repo, tree)? || !self.fast_forward_clean(tree, head) {
            return Err(format!(
                "Worktree {} no longer matches the published commit",
                tree.display()
            ));
        }
        Ok(())
    }

    fn in_use(tree: &Path, active: &BTreeSet<PathBuf>) -> bool {
        let canonical = tree.canonicalize().ok();
        active.iter().any(|cwd| {
            cwd.starts_with(tree) || canonical.as_ref().is_some_and(|path| cwd.starts_with(path))
        })
    }

    pub(crate) fn clean(&self, dir: &Path) -> bool {
        let tree = dir.as_os_str();
        self.checkout_git()
            .args(in_clone(
                tree,
                &[
                    OsStr::new("--no-optional-locks"),
                    OsStr::new("status"),
                    OsStr::new("--porcelain"),
                    OsStr::new("--untracked-files=all"),
                    OsStr::new("--ignore-submodules=none"),
                ],
            ))
            .output()
            .is_ok_and(|out| out.status.success() && out.stdout.is_empty())
    }

    fn fast_forward_clean(&self, dir: &Path, published: &str) -> bool {
        let tree = dir.as_os_str();
        self.clean(dir)
            && self.head(dir).is_ok_and(|head| {
                head == published
                    || self
                        .checkout_git()
                        .args(in_clone(
                            tree,
                            &[
                                OsStr::new("merge-base"),
                                OsStr::new("--is-ancestor"),
                                OsStr::new(&head),
                                OsStr::new(published),
                            ],
                        ))
                        .status()
                        .is_ok_and(|status| status.success())
                        && self
                            .checkout_git()
                            .args(in_clone(
                                tree,
                                &[
                                    OsStr::new("merge"),
                                    OsStr::new("--ff-only"),
                                    OsStr::new("--no-overwrite-ignore"),
                                    OsStr::new("--quiet"),
                                    OsStr::new(published),
                                ],
                            ))
                            .output()
                            .is_ok_and(|out| out.status.success())
                        && self.head(dir).is_ok_and(|head| head == published)
            })
    }

    fn make(
        &self,
        clone: &OsStr,
        dir: &Path,
        from: &str,
        local: Option<&str>,
    ) -> Result<(), String> {
        let tree = dir.as_os_str();
        if let Some(parent) = dir.parent() {
            agent_files::create_dir_all(self.agent_user.as_deref(), parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        let [mode, arg] = if let Some(local) = local {
            [OsStr::new("-b"), OsStr::new(local)]
        } else {
            [OsStr::new("--detach"), OsStr::new("--")]
        };
        self.succeeds(in_clone(
            clone,
            &[
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--quiet"),
                mode,
                arg,
                tree,
                OsStr::new(from),
            ],
        ))
    }

    /// A file or a Worktree beside the Worktree at `dir`, which the repository does not see.
    fn beside(dir: &Path, note: &str) -> PathBuf {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        dir.with_file_name(format!("{name}.{note}"))
    }

    /// The Worker whose Worktree, beside the one at `dir`, is the current one of the issue and Role; none while the one at `dir` is.
    fn current(&self, dir: &Path) -> Result<Option<String>, String> {
        let note = Self::beside(dir, "current");
        let current = Self::read_note(self.agent_user.as_deref(), &note)?;
        if current
            .as_deref()
            .is_some_and(|suffix| !Self::valid_suffix(suffix))
        {
            return Err(format!("invalid Worktree suffix in {}", note.display()));
        }
        Ok(current)
    }

    fn valid_suffix(suffix: &str) -> bool {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    }

    /// The note that an Agent has run in the Worktree at `dir`.
    fn note(dir: &Path) -> PathBuf {
        Self::beside(dir, "session")
    }

    pub(crate) fn review_note(dir: &Path) -> PathBuf {
        Self::beside(dir, "review-worker")
    }

    fn read_note(user: Option<&str>, note: &Path) -> Result<Option<String>, String> {
        match agent_files::read(user, note, 4096) {
            Ok(text) => String::from_utf8(text)
                .map(Some)
                .map_err(|error| error.to_string()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{}: {error}", note.display())),
        }
    }

    fn write_note(&self, note: &Path, value: &str) -> Result<(), String> {
        agent_files::write(self.agent_user.as_deref(), note, value.as_bytes(), false)
            .map_err(|error| format!("{}: {error}", note.display()))
    }

    pub(crate) fn review_pinned(
        dir: &Path,
        worker: &str,
        user: Option<&str>,
    ) -> Result<bool, String> {
        Ok(Self::read_note(user, &Self::review_note(dir))?.as_deref() == Some(worker))
    }

    /// Pin the Worktree before asking the driver to open it. Only this attempt can undo a pin it created.
    pub(crate) fn pin_review(
        dir: &Path,
        worker: &str,
        user: Option<&str>,
    ) -> Result<Option<PathBuf>, String> {
        if Self::review_pinned(dir, worker, user)? {
            return Ok(None);
        }
        let note = Self::review_note(dir);
        agent_files::write(user, &note, worker.as_bytes(), false)
            .map_err(|error| format!("{}: {error}", note.display()))?;
        Ok(Some(note))
    }

    /// Whether an Agent has run in the Worktree at `dir`, so that its conversation is there to go on with.
    #[must_use]
    pub fn resumable(dir: &Path) -> bool {
        Self::note(dir).exists()
    }

    /// Note that an Agent has been started in the Worktree at `dir`: its conversation is there from now on.
    ///
    /// # Errors
    /// When the note cannot be written.
    pub fn started(dir: &Path) -> std::io::Result<()> {
        Self::started_as(dir, None)
    }

    pub(crate) fn started_as(dir: &Path, user: Option<&str>) -> std::io::Result<()> {
        agent_files::write(user, &Self::note(dir), b"", false)
    }
}

#[cfg(test)]
mod tests {
    use super::Worktrees;
    use std::fs;

    #[test]
    fn a_standalone_repository_under_worktrees_cannot_claim_a_clone_registration() {
        let mut random = [0; 8];
        getrandom::fill(&mut random).expect("temporary name");
        let base =
            std::env::temp_dir().join(format!("jidoka-worktree-{:x}", u64::from_ne_bytes(random)));
        fs::create_dir(&base).expect("temporary directory");
        let clone = base.join("clone");
        let tree = base.join("issue");
        let metadata = clone.join(".git/worktrees/issue");
        fs::create_dir(&tree).expect("checkout");
        fs::write(tree.join(".git"), "gitdir: ../clone/.git/worktrees/issue\n")
            .expect("checkout pointer");
        let trees = Worktrees::new("git");
        let check = || trees.checkout_metadata(&clone, &tree);
        assert_eq!(check(), Ok(None));

        fs::create_dir_all(&metadata).expect("registration directory");
        assert_eq!(check(), Ok(None));
        let init = trees
            .checkout_git()
            .current_dir(&metadata)
            .args(["init", "--quiet", "--bare", "--template="])
            .output()
            .expect("standalone repository");
        assert!(init.status.success(), "{:?}", init.stderr);
        let error = trees
            .commit_in(&tree, &metadata, "HEAD")
            .expect_err("an unborn HEAD has no commit");
        assert!(error.contains(&format!(
            "cannot identify the commit in Worktree {}",
            tree.display()
        )));
        fs::write(metadata.join("gitdir"), "../../../../issue/.git\n").expect("backlink");
        assert_eq!(
            check(),
            Err("linked Worktree has no Clone metadata".to_owned())
        );
        fs::write(metadata.join("commondir"), ".\n").expect("foreign common directory");
        assert_eq!(check(), Ok(None));
        let assigned = clone.join(".git").canonicalize().expect("Clone metadata");
        fs::write(metadata.join("commondir"), "../..\n").expect("common directory");
        fs::remove_file(metadata.join("gitdir")).expect("remove backlink");
        assert_eq!(
            trees.registration_matches(&metadata, &assigned, &tree),
            Ok(false)
        );
        fs::write(metadata.join("gitdir"), [b'x'; 4097]).expect("oversized backlink");
        let error = trees
            .registration_matches(&metadata, &assigned, &tree)
            .expect_err("bounded backlink");
        assert!(error.contains("gitdir: Agent file exceeds size limit"));
        fs::write(metadata.join("gitdir"), "../../../../issue/.git\n").expect("restore backlink");
        assert_eq!(
            trees.registration_matches(&metadata, &assigned, &tree),
            Ok(true)
        );
        let inaccessible = trees.with_agent_user(Some("invalid/user".to_owned()));
        assert!(!matches!(
            inaccessible.registration_matches(&metadata, &assigned, &tree),
            Ok(true)
        ));
        fs::remove_dir_all(base).expect("remove fixture");
    }
}
