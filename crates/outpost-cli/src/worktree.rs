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

    /// Make the Worktree at `dir` ready for a Worker. The clone of `url` at `repo` is made if it is not there, or brought up to date; the
    /// Worktree is made off it on the branch `local`, from the branch of the Forge if it has one and from the Forge's default branch if it has
    /// not; and a Worktree that is there has its branch brought forward when it can be, and is left as it is when it cannot, since a Forge
    /// that cannot be reached does not take away what the Worktree holds.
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
    ) -> Result<(), String> {
        let (clone, tree) = (repo.as_os_str(), dir.as_os_str());
        if repo.join(".git").exists() {
            // Without the Forge the clone is what it was.
            drop(self.succeeds(in_clone(
                clone,
                &[OsStr::new("fetch"), OsStr::new("--quiet")],
            )));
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
        if dir.join(".git").exists() {
            // What the Workers before this one pushed is what this one starts from: the branch is brought forward when it can be.
            drop(self.succeeds([
                OsStr::new("-C"),
                tree,
                OsStr::new("merge"),
                OsStr::new("--ff-only"),
                OsStr::new("--quiet"),
                OsStr::new(&format!("origin/{branch}")),
            ]));
            return Ok(());
        }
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
            Some(0) => Some(format!("origin/{branch}")),
            // The Forge has no such branch: the Worktree starts off the default one.
            Some(2) => None,
            _ => {
                return Err(format!(
                    "the branches of {url} could not be listed: {}",
                    String::from_utf8_lossy(&listed.stderr).trim()
                ));
            }
        };
        let mut add = vec![
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--quiet"),
            OsStr::new("-B"),
            OsStr::new(local),
            tree,
        ];
        if let Some(from) = from.as_ref() {
            add.push(OsStr::new(from));
        }
        self.succeeds(in_clone(clone, &add))
    }

    /// The note that an Agent has run in the Worktree at `dir`: a file beside it, which the repository does not see.
    fn note(dir: &Path) -> PathBuf {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        dir.with_file_name(format!("{name}.session"))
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
