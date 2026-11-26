//! The Worktree of an issue and a Role: a git worktree of the Host's one clone of the repository, made on a branch of its own, and only brought
//! forward after. The program that makes it is a stand-in that logs what it was asked and fails when it is told to.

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
      worktree)
        if [ "$mode" = worktree-fails ]; then echo "cannot add" >&2; exit 1; fi
        for a; do case "$a" in */trees/*) mkdir -p "$a" && : > "$a/.git" ;; esac; done ;;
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

    fn repo(&self) -> PathBuf {
        self.root.join("repos").join("widgets")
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

fn ready(stand: &Stand) -> Result<PathBuf, String> {
    stand.git().ready(
        &stand.repo(),
        &stand.dir(),
        "https://forge.example/acme/widgets.git",
        "jidoka/1",
        "jidoka/1-developer",
        None,
    )
}

fn said(stand: &Stand) -> Vec<String> {
    stand
        .log()
        .iter()
        .map(|line| {
            line.replace(&stand.repo().display().to_string(), "REPO")
                .replace(&stand.dir().display().to_string(), "DIR")
        })
        .collect()
}

#[test]
fn a_worktree_is_made_off_the_one_clone_from_the_branch_of_the_forge_or_off_its_default_one() {
    let stand = Stand::new("clone");
    ready(&stand).unwrap();
    assert!(stand.dir().join(".git").exists());
    assert_eq!(
        said(&stand),
        [
            "clone --quiet https://forge.example/acme/widgets.git REPO",
            "-C REPO ls-remote --exit-code --heads origin jidoka/1",
            "-C REPO worktree add --quiet -B jidoka/1-developer DIR origin/jidoka/1",
        ]
    );

    // A Forge with no such branch gets a Worktree off its default one, as the Forge says it now.
    let stand = Stand::new("new-branch");
    stand.mode("no-branch");
    ready(&stand).unwrap();
    assert_eq!(
        said(&stand).get(2..),
        Some(
            &[
                "-C REPO remote set-head origin --auto".to_owned(),
                "-C REPO worktree add --quiet -B jidoka/1-developer DIR origin/HEAD".to_owned(),
            ][..]
        )
    );
}

#[test]
fn another_worktree_is_made_off_the_clone_that_is_there_and_one_that_is_there_is_brought_forward() {
    let stand = Stand::new("again");
    ready(&stand).unwrap();
    stand.forget();

    // The next Worker of the issue and Role finds the clone and the Worktree, and no second clone is made.
    ready(&stand).unwrap();
    assert_eq!(
        said(&stand),
        [
            "-C REPO fetch --quiet",
            "-C DIR merge --ff-only --quiet origin/jidoka/1"
        ]
    );

    // What cannot be fetched or brought forward leaves the Worktree as it is.
    stand.forget();
    stand.mode("fetch-fails");
    ready(&stand).unwrap();
    stand.mode("merge-fails");
    ready(&stand).unwrap();

    // Another Role has a Worktree of its own off the same clone.
    stand.mode("");
    stand.forget();
    let other = stand.root.join("trees").join("i1-reviewer");
    stand
        .git()
        .ready(
            &stand.repo(),
            &other,
            "https://forge.example/acme/widgets.git",
            "jidoka/1",
            "jidoka/1-reviewer",
            None,
        )
        .unwrap();
    assert!(other.join(".git").exists());
    assert!(said(&stand).iter().all(|line| !line.starts_with("clone")));
}

#[test]
fn what_cannot_be_cloned_listed_or_added_is_said_with_why() {
    for (mode, said) in [
        ("clone-fails", "no such repository"),
        ("ls-remote-fails", "could not be listed: boom"),
        ("worktree-fails", "cannot add"),
    ] {
        let stand = Stand::new(mode);
        stand.mode(mode);
        let error = ready(&stand).unwrap_err();
        assert!(error.contains(said), "{mode}: {error}");
    }
    // A program that is not there is said too.
    let missing = Worktrees::new("/nonexistent/git");
    let root = std::env::temp_dir().join(format!("jidoka-worktree-none-{}", std::process::id()));
    let error = missing
        .ready(&root.join("repo"), &root.join("tree"), "u", "b", "l", None)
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
    // The note is beside the Worktree, and not in what the repository sees.
    assert!(Path::new(&stand.root.join("trees").join("i1-developer.session")).exists());
    // A directory with nothing around it cannot hold the note.
    assert!(Worktrees::started(&stand.root.join("nowhere").join("tree")).is_err());
}

#[test]
fn a_worker_that_starts_fresh_has_a_worktree_of_its_own_which_the_workers_after_it_go_on_in() {
    let stand = Stand::new("fresh");
    ready(&stand).unwrap();
    stand.forget();
    let fresh = |worker: &str| {
        stand.git().ready(
            &stand.repo(),
            &stand.dir(),
            "https://forge.example/acme/widgets.git",
            "jidoka/1",
            "jidoka/1-developer",
            Some(worker),
        )
    };

    // The Worktree that is there is left as it is: the fresh one is beside it, on a branch of its own, and needs the Forge.
    let mine = stand.root.join("trees").join("i1-developer.w-r");
    assert_eq!(fresh("w-r").unwrap(), mine);
    assert_eq!(
        said(&stand),
        [
            "-C REPO fetch --quiet",
            "-C REPO ls-remote --exit-code --heads origin jidoka/1",
            "-C REPO worktree add --quiet -B jidoka/1-developer-w-r DIR.w-r origin/jidoka/1",
        ]
    );
    stand.mode("fetch-fails");
    assert!(fresh("w-r").unwrap_err().contains("ended with"));

    // The same Worker again, and a Worker after it that does not start fresh, go on in it.
    stand.mode("");
    stand.forget();
    assert_eq!(fresh("w-r").unwrap(), mine);
    assert_eq!(ready(&stand).unwrap(), mine);
    assert_eq!(
        said(&stand),
        [
            "-C REPO fetch --quiet",
            "-C DIR.w-r merge --ff-only --quiet origin/jidoka/1",
            "-C REPO fetch --quiet",
            "-C DIR.w-r merge --ff-only --quiet origin/jidoka/1",
        ]
    );
}
