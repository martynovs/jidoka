//! The Worktree of an issue and a Role ([work](../../../docs/work.md#sessions-and-worktrees)): a checkout of the Project's repository on the
//! branch of the issue, made with the Outpost's own git credentials the first time a Worker of that issue and Role starts, and kept for the
//! Workers after it. A Worktree that is there is only brought up to date from the Forge.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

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

    /// Make the Worktree at `dir` ready for a Worker: cloned from `url` and put on `branch` when there is none, which is the branch of the
    /// Forge if it has one and a new one off the Forge's default branch if it has not; brought up to date when there is one, whatever the
    /// Forge says, since a Forge that cannot be reached does not take away what the Worktree holds.
    ///
    /// # Errors
    /// What the program said when the clone or the checkout failed.
    pub fn ready(&self, dir: &Path, url: &str, branch: &str) -> Result<(), String> {
        let directory = dir.as_os_str();
        if dir.join(".git").exists() {
            // What the Workers before this one pushed is what this one starts from: the branch is brought forward when it can be, and left as
            // it is when it cannot (a change that was not pushed, or a Forge that cannot be reached).
            let fetched = self.succeeds([
                OsStr::new("-C"),
                directory,
                OsStr::new("fetch"),
                OsStr::new("--quiet"),
            ]);
            if fetched.is_ok() {
                drop(self.succeeds([
                    OsStr::new("-C"),
                    directory,
                    OsStr::new("merge"),
                    OsStr::new("--ff-only"),
                    OsStr::new("--quiet"),
                    OsStr::new(&format!("origin/{branch}")),
                ]));
            }
            return Ok(());
        }
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        self.succeeds([
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new(url),
            directory,
        ])?;
        let listed = self.run([
            OsStr::new("-C"),
            directory,
            OsStr::new("ls-remote"),
            OsStr::new("--exit-code"),
            OsStr::new("--heads"),
            OsStr::new("origin"),
            OsStr::new(branch),
        ])?;
        let on_the_forge = match listed.status.code() {
            Some(0) => true,
            // The Forge has no such branch: it is made.
            Some(2) => false,
            _ => {
                return Err(format!(
                    "the branches of {url} could not be listed: {}",
                    String::from_utf8_lossy(&listed.stderr).trim()
                ));
            }
        };
        let new = if on_the_forge { None } else { Some("-b") };
        self.succeeds(
            [
                OsStr::new("-C"),
                directory,
                OsStr::new("checkout"),
                OsStr::new("--quiet"),
            ]
            .into_iter()
            .chain(new.map(OsStr::new))
            .chain([OsStr::new(branch)]),
        )
    }

    /// Whether an Agent has run in the Worktree at `dir`, so that its conversation is there to go on with.
    #[must_use]
    pub fn resumable(dir: &Path) -> bool {
        dir.join(MARK).exists()
    }

    /// Note that an Agent has been started in the Worktree at `dir`: its conversation is there from now on. The note is kept inside the
    /// checkout's own directory, which the repository does not track.
    ///
    /// # Errors
    /// When the note cannot be written.
    pub fn started(dir: &Path) -> std::io::Result<()> {
        std::fs::write(dir.join(MARK), "")
    }
}

/// The note that an Agent has run in a Worktree, and where it is kept.
const MARK: &str = ".git/jidoka-session";
