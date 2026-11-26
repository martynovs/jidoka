//! The Worktree of an issue and a Role ([work](../../../docs/work.md#sessions-and-worktrees)): a git worktree of the Host's one clone of the
//! Project's repository, on a branch of its own that comes from the branch of the issue, made with the Outpost's own git credentials the first
//! time a Worker of that issue and Role starts, and kept for the Workers after it. That it is a worktree of one clone matters to the Agents:
//! Claude Code keys the trust it asks for on the root of the clone, so the one clone is trusted once and every Worktree of it is.

use std::ffi::OsStr;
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
}

impl Worktrees {
    /// Checkouts made by `program`, which is `git`, or a program that takes its arguments.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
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
        let clone = repo.as_os_str();
        if repo.join(".git").exists() {
            let fetched = self.succeeds(in_clone(
                clone,
                &[OsStr::new("fetch"), OsStr::new("--quiet")],
            ));
            // Without the Forge the clone is what it was, which is enough for a Worker that goes on from the Worktree.
            if fresh.is_some() {
                fetched?;
            }
        } else {
            if let Some(parent) = repo.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            self.succeeds([
                OsStr::new("clone"),
                OsStr::new("--quiet"),
                OsStr::new(url),
                clone,
            ])?;
        }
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
            self.make(clone, &tree, url, branch, &local)?;
        }
        if let Some(worker) = fresh {
            let note = Self::beside(dir, "current");
            std::fs::write(&note, worker)
                .map_err(|error| format!("{}: {error}", note.display()))?;
        }
        Ok(tree)
    }

    /// Make the Worktree at `dir` off the clone at `clone`, on the branch `local`, from the branch of the Forge if it has one and from its
    /// default branch if not.
    fn make(
        &self,
        clone: &OsStr,
        dir: &Path,
        url: &str,
        branch: &str,
        local: &str,
    ) -> Result<(), String> {
        let tree = dir.as_os_str();
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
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
        let from = match listed.status.code() {
            Some(0) => format!("origin/{branch}"),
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
                "origin/HEAD".to_owned()
            }
            _ => {
                return Err(format!(
                    "the branches of {url} could not be listed: {}",
                    String::from_utf8_lossy(&listed.stderr).trim()
                ));
            }
        };
        self.succeeds(in_clone(
            clone,
            &[
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--quiet"),
                OsStr::new("-B"),
                OsStr::new(local),
                tree,
                OsStr::new(&from),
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
