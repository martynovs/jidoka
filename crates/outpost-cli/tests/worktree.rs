//! Real Git Worktrees in a Clone that has no Git remote.

#![expect(clippy::unwrap_used, reason = "a failed fixture step fails the test")]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use jidoka_outpost_cli::worktree::Worktrees;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

struct Stand {
    root: PathBuf,
    clone: PathBuf,
    tree: PathBuf,
    first: String,
    second: String,
}

impl Stand {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("jidoka-worktree-{name}-{}", std::process::id()));
        let clone = root.join("repository");
        std::fs::create_dir_all(&clone).unwrap();
        git(&clone, &["init", "--initial-branch=trunk"]);
        std::fs::write(clone.join("README"), "first\n").unwrap();
        git(&clone, &["add", "README"]);
        git(&clone, &["commit", "-m", "first published commit"]);
        let first = git(&clone, &["rev-parse", "HEAD"]);
        std::fs::write(clone.join("README"), "second\n").unwrap();
        git(&clone, &["commit", "-am", "second published commit"]);
        let second = git(&clone, &["rev-parse", "HEAD"]);
        let tree = root.join("trees/i1-developer");
        Self {
            root,
            clone,
            tree,
            first,
            second,
        }
    }

    fn ready(&self, tip: Option<&str>, fresh: Option<&str>) -> Result<PathBuf, String> {
        Worktrees::new("git").ready(
            &self.clone,
            &self.tree,
            tip,
            "jidoka/1-developer",
            fresh,
            &BTreeSet::new(),
        )
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

#[test]
fn a_worktree_starts_at_the_verified_commit_and_fast_forwards_when_clean() {
    let stand = Stand::new("fast-forward");
    assert_eq!(stand.ready(Some(&stand.first), None).unwrap(), stand.tree);
    assert_eq!(git(&stand.tree, &["rev-parse", "HEAD"]), stand.first);
    assert_eq!(
        git(&stand.tree, &["branch", "--show-current"]),
        "jidoka/1-developer"
    );
    let review = stand.root.join("trees/i1-reviewer");
    Worktrees::new("git")
        .ready(
            &stand.clone,
            &review,
            Some(&stand.first),
            "jidoka/1-reviewer",
            None,
            &BTreeSet::new(),
        )
        .unwrap();
    stand.ready(Some(&stand.second), None).unwrap();
    assert_eq!(git(&stand.tree, &["rev-parse", "HEAD"]), stand.second);
    assert_eq!(git(&review, &["rev-parse", "HEAD"]), stand.first);
    assert_eq!(git(&stand.clone, &["remote"]), "");
}

#[test]
fn a_resume_preserves_dirty_and_divergent_work() {
    let stand = Stand::new("leftovers");
    stand.ready(Some(&stand.first), None).unwrap();
    std::fs::write(stand.tree.join("README"), "Leftovers\n").unwrap();
    std::fs::write(stand.tree.join("untracked"), "keep\n").unwrap();
    stand.ready(Some(&stand.second), None).unwrap();
    assert_eq!(git(&stand.tree, &["rev-parse", "HEAD"]), stand.first);
    assert_eq!(
        std::fs::read_to_string(stand.tree.join("README")).unwrap(),
        "Leftovers\n"
    );
    assert_eq!(
        std::fs::read_to_string(stand.tree.join("untracked")).unwrap(),
        "keep\n"
    );

    git(&stand.tree, &["add", "README", "untracked"]);
    git(&stand.tree, &["commit", "-m", "divergent local work"]);
    let local = git(&stand.tree, &["rev-parse", "HEAD"]);
    stand.ready(Some(&stand.second), None).unwrap();
    assert_eq!(git(&stand.tree, &["rev-parse", "HEAD"]), local);
}

#[test]
fn being_offline_only_resumes_a_registered_worktree_with_a_session() {
    let stand = Stand::new("offline");
    stand.ready(None, None).unwrap_err();
    stand.ready(Some(&stand.first), None).unwrap();
    assert!(!Worktrees::resumable(&stand.tree));
    stand.ready(None, None).unwrap_err();
    Worktrees::started(&stand.tree).unwrap();
    assert_eq!(stand.ready(None, None).unwrap(), stand.tree);
    assert_eq!(git(&stand.tree, &["rev-parse", "HEAD"]), stand.first);
    assert!(stand.root.join("trees/i1-developer.session").is_file());
    assert!(Worktrees::started(&stand.root.join("nowhere/tree")).is_err());

    let gitfile = stand.tree.join(".git");
    std::fs::rename(&gitfile, gitfile.with_extension("old")).unwrap();
    stand.ready(None, None).unwrap_err();
}

#[test]
fn a_fresh_worker_needs_a_tip_and_leaves_the_previous_worktree_in_place() {
    let stand = Stand::new("fresh");
    stand.ready(Some(&stand.first), None).unwrap();
    std::fs::write(stand.tree.join("leftover"), "old work\n").unwrap();
    stand.ready(None, Some("w-r")).unwrap_err();
    let fresh = stand.ready(Some(&stand.second), Some("w-r")).unwrap();
    assert_eq!(fresh, stand.root.join("trees/i1-developer.w-r"));
    assert_eq!(git(&fresh, &["rev-parse", "HEAD"]), stand.second);
    assert_eq!(
        git(&fresh, &["branch", "--show-current"]),
        "jidoka/1-developer-w-r"
    );
    assert_eq!(
        std::fs::read_to_string(stand.tree.join("leftover")).unwrap(),
        "old work\n"
    );
    assert_eq!(git(&stand.tree, &["rev-parse", "HEAD"]), stand.first);

    Worktrees::started(&fresh).unwrap();
    assert_eq!(stand.ready(None, None).unwrap(), fresh);
}

#[test]
fn a_failed_worktree_add_does_not_reset_an_existing_local_branch() {
    let stand = Stand::new("existing-local");
    git(
        &stand.clone,
        &["branch", "jidoka/1-developer", &stand.first],
    );
    let error = stand.ready(Some(&stand.second), None).unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        git(&stand.clone, &["rev-parse", "jidoka/1-developer"]),
        stand.first
    );
}
