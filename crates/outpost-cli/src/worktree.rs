//! The Worktree of an issue and a Role ([work](../../../docs/work.md#sessions-and-worktrees)): a git worktree of the Host's one clone of the
//! Project's repository. A read-only Role can use a detached Worktree when its previous Worktree cannot be brought to the published
//! commit without losing Leftovers. That it is a worktree of one clone matters to the Agents:
//! Claude Code keys the trust it asks for on the root of the clone, so the one clone is trusted once and every Worktree of it is.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        let mut command = if let Some(user) = &self.agent_user {
            let mut command = Command::new("sudo");
            command
                .args(["-n", "-u", user, "-H", "--"])
                .arg(&self.program);
            command
        } else {
            Command::new(&self.program)
        };
        command.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ]);
        command
    }

    /// Run the program, and say what it said of itself when it fails: the code it ended with and its error output.
    fn run<I, S>(&self, args: I) -> Result<std::process::Output, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Command::new(&self.program)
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
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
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
        let common =
            std::fs::read_to_string(metadata.join("commondir")).map_err(|why| why.to_string())?;
        if !std::fs::canonicalize(metadata.join(common.strip_suffix('\n').unwrap_or(&common)))
            .is_ok_and(|common| common == assigned)
        {
            return Ok(None);
        }
        // Git follows the checkout's pointer even if it resolves to another linked Worktree in the Clone.
        let backlink = match std::fs::read_to_string(metadata.join("gitdir")) {
            Ok(backlink) => backlink,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let registered = metadata.join(backlink.strip_suffix('\n').unwrap_or(&backlink));
        let expected = std::fs::canonicalize(worktree).map_err(|why| why.to_string())?;
        Ok((registered.ends_with(".git")
            && registered.parent().is_some_and(|parent| {
                std::fs::canonicalize(parent).is_ok_and(|path| path == expected)
            }))
        .then_some(metadata))
    }

    fn commit(&self, dir: &Path, reference: &str) -> Result<String, String> {
        self.commit_in(dir, Path::new(".git"), reference)
    }

    fn commit_in(&self, dir: &Path, git_dir: &Path, reference: &str) -> Result<String, String> {
        let output = self
            .checkout_git()
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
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

    /// Make the Worktree of an issue and a Role ready for a Worker, and say where it is. The clone of `url` at `repo` is made if it is not
    /// there, or brought up to date. The Worktree is at `dir`, or, when `<name>.current` beside it names the Worker whose Worktree is the
    /// current one, at `<name>.<worker>` on the branch `<local>-<worker>`. It is made off the clone, from the branch of the Forge if it has
    /// one and from the Forge's default branch if it has not; and one that is there has its branch brought forward when it can be, and is
    /// left as it is when it cannot, since a Forge that cannot be reached does not take away what the Worktree holds.
    ///
    /// A Worker that is to start `fresh`, named by it, starts from the branch as the Forge has it: the clone must be brought up to date, and
    /// the Worker has a Worktree of its own, made beside any that is there and leaving it as it is, which is the current one from then on.
    ///
    /// # Errors
    /// What the program said when the clone or the Worktree could not be made.
    pub fn ready(
        &self,
        repo: &Path,
        dir: &Path,
        url: &str,
        branch: &str,
        local: &str,
        fresh: Option<&str>,
    ) -> Result<PathBuf, String> {
        self.prepare_clone(repo, url, fresh.is_some())?;
        let current = fresh.map(str::to_owned).or_else(|| Self::current(dir));
        let (tree, local) = match &current {
            Some(worker) => (Self::beside(dir, worker), format!("{local}-{worker}")),
            None => (dir.to_path_buf(), local.to_owned()),
        };
        if tree.join(".git").exists() {
            // What the Workers before this one pushed is what this one starts from: the branch is brought forward when it can be.
            drop(self.succeeds([
                OsStr::new("-C"),
                tree.as_os_str(),
                OsStr::new("merge"),
                OsStr::new("--ff-only"),
                OsStr::new("--quiet"),
                OsStr::new(&format!("origin/{branch}")),
            ]));
        } else {
            let from = self.published_ref(repo.as_os_str(), url, branch, "origin")?;
            self.make(repo.as_os_str(), &tree, &from, Some(&local))?;
        }
        if let Some(worker) = fresh {
            let note = Self::beside(dir, "current");
            std::fs::write(&note, worker)
                .map_err(|error| format!("{}: {error}", note.display()))?;
        }
        Ok(tree)
    }

    /// Reuse a clean Worktree if it can reach the published commit by fast-forward, otherwise leave it intact.
    pub(crate) fn ready_read_only(
        &self,
        repo: &Path,
        dir: &Path,
        url: &str,
        branch: &str,
        worker: &str,
        fresh: bool,
    ) -> Result<PathBuf, String> {
        // Keep the read-only Worktree out of the writable Role's `.current` lookup.
        let note = Self::beside(dir, "read-only-current");
        let prior = Self::read_note(&note)?;
        let prior = prior.as_deref().and_then(|text| text.split_once('\n'));
        let suffix = prior
            .map(|(_, suffix)| suffix.to_owned())
            .or_else(|| Self::current(dir))
            .unwrap_or_default();
        let tree = if suffix.is_empty() {
            dir.to_path_buf()
        } else {
            Self::beside(dir, &suffix)
        };
        let registered = tree.join(".git").exists() && self.has_checkout(repo, &tree)?;
        if registered
            && Self::resumable(&tree)
            && prior.is_some_and(|(previous, _)| previous == worker)
            && Self::review_pinned(&tree, worker)?
        {
            return Ok(tree);
        }

        let head = self.read_only_head(repo, url, branch)?;
        let (tree, suffix) = if !fresh && registered && self.fast_forward_clean(&tree, &head) {
            (tree, suffix)
        } else {
            let suffix = format!("read-only.{worker}.{head}");
            let tree = Self::beside(dir, &suffix);
            if !tree.join(".git").exists() {
                self.make(repo.as_os_str(), &tree, &head, None)?;
            } else if !self.has_checkout(repo, &tree)? || !self.fast_forward_clean(&tree, &head) {
                return Err(format!(
                    "Worktree {} no longer matches the published commit",
                    tree.display()
                ));
            }
            (tree, suffix)
        };
        std::fs::write(&note, format!("{worker}\n{suffix}"))
            .map_err(|error| format!("{}: {error}", note.display()))?;
        Ok(tree)
    }

    fn read_only_head(&self, repo: &Path, url: &str, branch: &str) -> Result<String, String> {
        let default = if repo.join(".git").exists() {
            // Fetch the issue branch and default HEAD in one observation, pruning deleted branch refs.
            self.succeeds(in_clone(
                repo.as_os_str(),
                &[
                    OsStr::new("fetch"),
                    OsStr::new("--quiet"),
                    OsStr::new("--atomic"),
                    OsStr::new("--prune"),
                    OsStr::new("--no-tags"),
                    OsStr::new("origin"),
                    OsStr::new("+refs/heads/*:refs/remotes/origin/*"),
                    OsStr::new("+HEAD:refs/jidoka/published-default"),
                ],
            ))?;
            "refs/jidoka/published-default"
        } else {
            self.clone_repo(repo, url)?;
            "refs/remotes/origin/HEAD"
        };
        self.commit(repo, &format!("refs/remotes/origin/{branch}"))
            .or_else(|_| self.commit(repo, default))
    }

    fn fast_forward_clean(&self, dir: &Path, published: &str) -> bool {
        let tree = dir.as_os_str();
        let clean = self
            .checkout_git()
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
            .is_ok_and(|out| out.status.success() && out.stdout.is_empty());
        clean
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

    fn prepare_clone(&self, repo: &Path, url: &str, require_forge: bool) -> Result<(), String> {
        let clone = repo.as_os_str();
        if repo.join(".git").exists() {
            let fetched = self.succeeds(in_clone(
                clone,
                &[OsStr::new("fetch"), OsStr::new("--quiet")],
            ));
            // Without the Forge the clone is what it was, which is enough for a Worker that goes on from the Worktree.
            return if require_forge { fetched } else { Ok(()) };
        }
        self.clone_repo(repo, url)
    }

    fn clone_repo(&self, repo: &Path, url: &str) -> Result<(), String> {
        if let Some(parent) = repo.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        self.succeeds([
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new(url),
            repo.as_os_str(),
        ])
    }

    fn published_ref(
        &self,
        clone: &OsStr,
        url: &str,
        branch: &str,
        origin: &str,
    ) -> Result<String, String> {
        let listed = self.run(in_clone(
            clone,
            &[
                OsStr::new("ls-remote"),
                OsStr::new("--exit-code"),
                OsStr::new("--heads"),
                OsStr::new("origin"),
                OsStr::new(branch),
            ],
        ))?;
        match listed.status.code() {
            Some(0) => Ok(format!("{origin}/{branch}")),
            // The Forge has no such branch: the Worktree starts off its default one, which the Forge is asked for, as the clone may know
            // another, and from its fetched tip, not from what the clone has checked out.
            Some(2) => {
                self.succeeds(in_clone(
                    clone,
                    &[
                        OsStr::new("remote"),
                        OsStr::new("set-head"),
                        OsStr::new("origin"),
                        OsStr::new("--auto"),
                    ],
                ))?;
                Ok(format!("{origin}/HEAD"))
            }
            _ => Err(format!(
                "the branches of {url} could not be listed: {}",
                String::from_utf8_lossy(&listed.stderr).trim()
            )),
        }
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
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        let [mode, arg] = if let Some(local) = local {
            [OsStr::new("-B"), OsStr::new(local)]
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
    fn current(dir: &Path) -> Option<String> {
        std::fs::read_to_string(Self::beside(dir, "current")).ok()
    }

    /// The note that an Agent has run in the Worktree at `dir`.
    fn note(dir: &Path) -> PathBuf {
        Self::beside(dir, "session")
    }

    pub(crate) fn review_note(dir: &Path) -> PathBuf {
        Self::beside(dir, "review-worker")
    }

    fn read_note(note: &Path) -> Result<Option<String>, String> {
        match std::fs::read_to_string(note) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{}: {error}", note.display())),
        }
    }

    pub(crate) fn review_pinned(dir: &Path, worker: &str) -> Result<bool, String> {
        Ok(Self::read_note(&Self::review_note(dir))?.as_deref() == Some(worker))
    }

    /// Pin the Worktree before asking the driver to open it. Only this attempt can undo a pin it created.
    pub(crate) fn pin_review(dir: &Path, worker: &str) -> Result<Option<PathBuf>, String> {
        if Self::review_pinned(dir, worker)? {
            return Ok(None);
        }
        let note = Self::review_note(dir);
        std::fs::write(&note, worker).map_err(|error| format!("{}: {error}", note.display()))?;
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
        std::fs::write(Self::note(dir), "")
    }
}
