//! The Worktree of an issue and a Role: cloned the first time, put on the branch of the issue, and only brought up to date after. The program
//! that makes it is a stand-in that logs what it was asked and fails when it is told to.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use jidoka_outpost_cli::worktree::Worktrees;

const GIT: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "$@" >> "$here/log"
mode=$(cat "$here/mode" 2>/dev/null)
case "$1" in
  clone)
    if [ "$mode" = clone-fails ]; then echo "no such repository" >&2; exit 128; fi
    for last; do :; done
    mkdir -p "$last/.git"
    ;;
  -C)
    shift; shift
    case "$1" in
      fetch) if [ "$mode" = fetch-fails ]; then exit 1; fi ;;
      merge) if [ "$mode" = merge-fails ]; then exit 1; fi ;;
      ls-remote)
        case "$mode" in
          no-branch) exit 2 ;;
          ls-remote-fails) echo "boom" >&2; exit 128 ;;
        esac ;;
      checkout) if [ "$mode" = checkout-fails ]; then echo "cannot check out" >&2; exit 1; fi ;;
    esac ;;
esac
exit 0
"#;

struct Stand {
    root: PathBuf,
}

impl Stand {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("jidoka-worktree-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let program = root.join("git");
        std::fs::write(&program, GIT).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { root }
    }

    fn git(&self) -> Worktrees {
        Worktrees::new(self.root.join("git"))
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.root.join("mode"), mode).unwrap();
    }

    fn dir(&self) -> PathBuf {
        self.root.join("trees").join("i1-developer")
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn forget(&self) {
        drop(std::fs::remove_file(self.root.join("log")));
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

fn ready(stand: &Stand) -> Result<(), String> {
    stand.git().ready(
        &stand.dir(),
        "https://forge.example/acme/widgets.git",
        "jidoka/1",
    )
}

fn tail(log: &[String], dir: &Path) -> Vec<String> {
    log.iter()
        .map(|line| line.replace(&dir.display().to_string(), "DIR"))
        .collect()
}

#[test]
fn a_worktree_is_cloned_and_put_on_the_branch_of_the_forge_or_on_a_new_one() {
    let stand = Stand::new("clone");
    ready(&stand).unwrap();
    assert!(stand.dir().join(".git").exists());
    assert_eq!(
        tail(&stand.log(), &stand.dir()),
        [
            "clone --quiet https://forge.example/acme/widgets.git DIR",
            "-C DIR ls-remote --exit-code --heads origin jidoka/1",
            "-C DIR checkout --quiet jidoka/1",
        ]
    );

    // A Forge with no such branch gets a new one off its default.
    let stand = Stand::new("new-branch");
    stand.mode("no-branch");
    ready(&stand).unwrap();
    assert_eq!(
        tail(&stand.log(), &stand.dir()).last().map(String::as_str),
        Some("-C DIR checkout --quiet -b jidoka/1")
    );
}

#[test]
fn a_worktree_that_is_there_is_brought_up_to_date_and_kept_even_when_the_forge_cannot_be_reached() {
    let stand = Stand::new("again");
    ready(&stand).unwrap();
    stand.forget();
    ready(&stand).unwrap();
    assert_eq!(
        tail(&stand.log(), &stand.dir()),
        [
            "-C DIR fetch --quiet",
            "-C DIR merge --ff-only --quiet origin/jidoka/1"
        ],
        "no second clone, and the branch is brought forward"
    );
    // What cannot be fetched or brought forward leaves the Worktree as it is.
    stand.forget();
    stand.mode("fetch-fails");
    ready(&stand).unwrap();
    assert_eq!(tail(&stand.log(), &stand.dir()), ["-C DIR fetch --quiet"]);
    stand.mode("merge-fails");
    ready(&stand).unwrap();
}

#[test]
fn what_cannot_be_cloned_listed_or_checked_out_is_said_with_why() {
    for (mode, said) in [
        ("clone-fails", "no such repository"),
        ("ls-remote-fails", "could not be listed: boom"),
        ("checkout-fails", "cannot check out"),
    ] {
        let stand = Stand::new(mode);
        stand.mode(mode);
        let error = ready(&stand).unwrap_err();
        assert!(error.contains(said), "{mode}: {error}");
    }
    // A program that is not there is said too.
    let missing = Worktrees::new("/nonexistent/git");
    let error = missing
        .ready(
            &std::env::temp_dir().join(format!("jidoka-worktree-none-{}", std::process::id())),
            "u",
            "b",
        )
        .unwrap_err();
    assert!(error.contains("/nonexistent/git"), "{error}");
}

#[test]
fn a_worktree_holds_a_conversation_once_an_agent_has_been_started_in_it() {
    let stand = Stand::new("mark");
    ready(&stand).unwrap();
    assert!(!Worktrees::resumable(&stand.dir()));
    Worktrees::started(&stand.dir()).unwrap();
    assert!(Worktrees::resumable(&stand.dir()));
    // A directory with no checkout cannot hold the note.
    assert!(Worktrees::started(&stand.root.join("nowhere")).is_err());
}
