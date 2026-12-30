//! Real-git tests for Outpost Mirrors, SSH command/error classification, bundle `push`/`sync`, and MCP auto-push on `done`.

#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step is a failed test"
)]

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use jidoka_domain::command::WorkerId;
use jidoka_outpost_cli::mcp::{
    Read, ReadFuture, Replies, Tokens, WorkerBinding, WorkerGit, router, router_with_git,
};
use jidoka_outpost_cli::mirror::{MirrorError, Mirrors, classify_git_error, ssh_command};
use jidoka_outpost_store::OutpostStore as _;
use jidoka_outpost_store_sqlite::Sqlite;
use jidoka_protocol::types::MirrorRoute;
use serde_json::{Value, json};

#[path = "mirror/lease_replay.rs"]
mod lease_replay;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> anyhow::Result<Self> {
        let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
        std::fs::create_dir_all(&parent)?;
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(|why| anyhow::anyhow!("{why}"))?;
        let path = parent.join(format!("mirror-{:016x}", u64::from_ne_bytes(nonce)));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_upstream(root: &Path) -> (PathBuf, String) {
    let upstream = root.join("upstream.git");
    let seed = root.join("seed");
    std::fs::create_dir_all(&upstream).unwrap();
    std::fs::create_dir_all(&seed).unwrap();
    git(&upstream, &["init", "--bare", "--initial-branch=main"]);
    git(&seed, &["init", "--initial-branch=main"]);
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    git(&seed, &["add", "README.md"]);
    git(&seed, &["commit", "-m", "init"]);
    git(
        &seed,
        &["remote", "add", "origin", upstream.to_str().unwrap()],
    );
    git(&seed, &["push", "origin", "main"]);
    let url = format!("file://{}", upstream.display());
    (upstream, url)
}

fn start_clone(mirrors: &Mirrors, url: &str, clone: &Path, branch: &str) {
    mirrors
        .prepare_clone("p", url, clone, branch, false)
        .unwrap();
    git(
        clone,
        &["checkout", "--quiet", "-b", branch, "refs/jidoka/default"],
    );
}

fn project_dir(root: &Path, project: &str) -> PathBuf {
    std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|dir| {
            std::fs::read_to_string(dir.join("project-id"))
                .as_deref()
                .is_ok_and(|id| id == project)
        })
        .unwrap()
}

fn git_wrapper(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn ssh_route(host: &str) -> MirrorRoute {
    MirrorRoute {
        ssh_url: format!("ssh://git@{host}/o/r.git"),
        known_hosts: format!("{host} ssh-ed25519 fixture\n"),
    }
}

#[test]
fn ssh_command_error_classification_and_key_generation() {
    let cmd = ssh_command(Path::new("/var/key's/id"), Path::new("/var/kh"));
    assert!(cmd.contains("StrictHostKeyChecking=yes"), "{cmd}");
    assert!(cmd.contains("IdentitiesOnly=yes"), "{cmd}");
    assert!(cmd.contains("BatchMode=yes"), "{cmd}");
    assert!(cmd.contains("-F /dev/null"), "{cmd}");
    assert!(cmd.contains("GlobalKnownHostsFile=/dev/null"), "{cmd}");
    assert!(cmd.contains("key'\\''s"), "{cmd}");

    assert!(matches!(
        classify_git_error("Host key verification failed."),
        MirrorError::HostKeyMismatch(_)
    ));
    assert!(matches!(
        classify_git_error("WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!"),
        MirrorError::HostKeyMismatch(_)
    ));
    assert!(matches!(
        classify_git_error("! [rejected] branch -> branch (stale info)"),
        MirrorError::LeaseRejected(_)
    ));
    assert!(matches!(
        classify_git_error("fatal: repository not found"),
        MirrorError::Git(_)
    ));

    let dir = std::env::temp_dir().join(format!("jidoka-ssh-key-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    let mirrors = Arc::new(Mirrors::new("git", &dir));
    let git_reg = WorkerGit::new(Arc::clone(&mirrors));
    let route = ssh_route("forge.example");
    let pub_key = mirrors.forge_public_key("p/1").unwrap();
    assert!(pub_key.starts_with("ssh-ed25519 "), "{pub_key}");
    let other_key = mirrors.forge_public_key("p_1").unwrap();
    assert_ne!(pub_key, other_key);
    let project = project_dir(&dir, "p/1");
    let pinned = project.join("known_hosts");
    assert!(!pinned.exists());
    git_reg.confirm_route("p/1", &route).unwrap();
    assert_eq!(
        std::fs::metadata(&project).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let key = project.join("id_ed25519");
    assert_eq!(
        std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let public = project.join("id_ed25519.pub");
    std::fs::remove_file(&public).unwrap();
    assert_eq!(mirrors.forge_public_key("p/1").unwrap(), pub_key);
    assert_eq!(std::fs::read_to_string(&pinned).unwrap(), route.known_hosts);
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        mirrors.forge_public_key("p/1"),
        Err(MirrorError::Git(message)) if message.contains("ownership or access")
    ));
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&public, other_key).unwrap();
    assert!(
        mirrors
            .forge_public_key("p/1")
            .unwrap_err()
            .to_string()
            .contains("do not match")
    );
    std::fs::remove_file(&pinned).unwrap();
    let outside = dir.join("outside");
    std::fs::write(&outside, "unchanged").unwrap();
    symlink(&outside, pinned).unwrap();
    assert!(
        git_reg
            .confirm_route("p/1", &ssh_route("new.example"))
            .is_err()
    );
    assert!(!git_reg.route_is_current("p/1", &route));
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "unchanged");
    std::fs::remove_file(&key).unwrap();
    assert!(matches!(
        mirrors.forge_public_key("p/1"),
        Err(MirrorError::Git(message)) if message == "Forge key's private half is missing"
    ));
    assert!(!key.exists());
    drop(std::fs::remove_dir_all(&dir));
}

// r[verify adr-0017]
#[test]
fn mirror_preparation_push_cap_lease_and_sync_round_trip() {
    let root = std::env::temp_dir().join(format!("jidoka-mirror-rt-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);

    let mirrors = Mirrors::new("git", root.join("mirrors"));
    let wt = root.join("agent-wt");
    let branch = "ji/feat/1-demo";
    let worker = WorkerId("w-round-trip".to_owned());
    start_clone(&mirrors, &url, &wt, branch);
    assert!(matches!(
        mirrors.push("p", &url, &worker, &wt, branch),
        Err(MirrorError::MissingWorkerLease)
    ));
    mirrors
        .record_initial_lease("p", &worker, &wt, branch, None)
        .unwrap();

    // Agent Clone has NO configured remote.
    assert_eq!(git(&wt, &["remote"]), "");

    // Commit in Agent Clone and push via Mirror bundle.
    std::fs::write(wt.join("a.txt"), "one\n").unwrap();
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-m", "one"]);
    let head1 = mirrors.push("p", &url, &worker, &wt, branch).unwrap();
    assert_eq!(
        git(&upstream, &["rev-parse", &format!("refs/heads/{branch}")]),
        head1
    );

    // Pushing again with no new commits succeeds as a no-op.
    let head_noop = mirrors.push("p", &url, &worker, &wt, branch).unwrap();
    assert_eq!(head_noop, head1);

    // Oversized bundle is refused before touching the Mirror.
    let tiny = Mirrors::new("git", root.join("mirrors")).with_max_bundle_bytes(16);
    std::fs::write(wt.join("b.txt"), "two-two-two-two-two-two\n").unwrap();
    git(&wt, &["add", "b.txt"]);
    git(&wt, &["commit", "-m", "two"]);
    assert!(matches!(
        tiny.push("p", &url, &worker, &wt, branch),
        Err(MirrorError::BundleTooLarge { limit: 16 })
    ));

    // Concurrent upstream commit causes lease rejection until Agent runs sync.
    let other = root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["clone", "--quiet", &url, "."]);
    git(&other, &["checkout", "--quiet", branch]);
    std::fs::write(other.join("upstream.txt"), "remote\n").unwrap();
    git(&other, &["add", "upstream.txt"]);
    git(&other, &["commit", "-m", "upstream"]);
    git(&other, &["push", "--quiet", "origin", branch]);
    let upstream_tip = git(&other, &["rev-parse", "HEAD"]);

    let local = git(&wt, &["rev-parse", "HEAD"]);
    git(&wt, &["reset", "--hard", &head1]);
    assert!(
        matches!(
            mirrors.push("p", &url, &worker, &wt, branch),
            Err(MirrorError::LeaseRejected(_))
        ),
        "an unchanged Worktree still has to confirm its commit on the Forge"
    );
    git(&wt, &["reset", "--hard", &local]);

    assert!(matches!(
        mirrors.push("p", &url, &worker, &wt, branch),
        Err(MirrorError::LeaseRejected(_))
    ));

    // A refused push must not replace the lease, even if the Forge tip changes back.
    let published = format!("refs/heads/{branch}");
    git(
        &upstream,
        &["update-ref", &published, &head1, &upstream_tip],
    );
    git(&wt, &["reset", "--hard", &head1]);
    assert_eq!(
        mirrors.push("p", &url, &worker, &wt, branch).unwrap(),
        head1
    );
    git(
        &upstream,
        &["update-ref", &published, &upstream_tip, &head1],
    );
    git(&wt, &["reset", "--hard", &local]);

    // Sync brings upstream commit into refs/forge/<branch>; second sync is a no-op.
    assert!(mirrors.sync("p", &url, &worker, &wt, branch).unwrap() >= 1);
    assert_eq!(
        git(&wt, &["rev-parse", &format!("refs/forge/{branch}")]),
        upstream_tip
    );
    assert_eq!(mirrors.sync("p", &url, &worker, &wt, branch).unwrap(), 0);

    // SSH protocol path & agent_user sudo path fail cleanly without host/sudo setup.
    let _ = mirrors
        .push("ssh-p", "ssh://127.0.0.1:1/repo.git", &worker, &wt, branch)
        .unwrap_err();
    let sudo_mirrors = Mirrors::new("git", root.join("mirrors"))
        .with_agent_user(Some("jidoka-no-such-user".to_owned()));
    let _ = sudo_mirrors
        .push("p", &url, &worker, &wt, branch)
        .unwrap_err();

    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn workers_sharing_a_clone_keep_distinct_leases_across_restart() {
    let root = std::env::temp_dir().join(format!("jidoka-worker-lease-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);
    let branch = "issue";
    let published = "refs/heads/issue";
    let tracked = "refs/forge/issue";
    git(&root.join("seed"), &["push", "origin", "HEAD:issue"]);
    let initial = git(&upstream, &["rev-parse", published]);
    let mirror_root = root.join("mirrors");
    let mirrors = Mirrors::new("git", &mirror_root);
    let clone = root.join("clone");
    mirrors
        .prepare_clone("p", &url, &clone, branch, false)
        .unwrap();

    let alice = WorkerId("lease-a".to_owned());
    let bob = WorkerId("lease-b".to_owned());
    let a = root.join("a");
    let b = root.join("b");
    for (worker, tree) in [(&alice, &a), (&bob, &b)] {
        git(
            &clone,
            &[
                "worktree",
                "add",
                "--detach",
                tree.to_str().unwrap(),
                tracked,
            ],
        );
        mirrors
            .record_initial_lease("p", worker, tree, branch, Some(&initial))
            .unwrap();
    }
    git(&a, &["commit", "--allow-empty", "-m", "Unpublished A"]);
    let head_a = git(&a, &["rev-parse", "HEAD"]);
    git(&b, &["commit", "--allow-empty", "-m", "Forge advances"]);
    let advanced = git(&b, &["rev-parse", "HEAD"]);
    git(&b, &["push", &url, "HEAD:issue"]);

    git(&a, &["update-ref", tracked, &advanced]);
    assert!(matches!(
        mirrors.push("p", &url, &alice, &a, branch),
        Err(MirrorError::LeaseRejected(_))
    ));
    git(&a, &["update-ref", "-d", tracked]);
    assert!(matches!(
        mirrors.push("p", &url, &alice, &a, branch),
        Err(MirrorError::LeaseRejected(_))
    ));

    assert_eq!(mirrors.sync("p", &url, &bob, &b, branch).unwrap(), 1);
    assert_eq!(mirrors.push("p", &url, &bob, &b, branch).unwrap(), advanced);
    drop(mirrors);

    let restarted = Mirrors::new("git", &mirror_root);
    restarted.require_lease("p", &alice, &a, branch).unwrap();
    restarted
        .record_initial_lease("p", &alice, &a, branch, Some(&advanced))
        .unwrap();
    assert!(matches!(
        restarted.push("p", &url, &alice, &a, branch),
        Err(MirrorError::LeaseRejected(_))
    ));
    assert_eq!(git(&upstream, &["rev-parse", published]), advanced);

    // A Worker can refresh its lease even when the shared Clone already has every ref.
    assert_eq!(restarted.sync("p", &url, &alice, &a, branch).unwrap(), 0);
    assert_eq!(
        restarted.push("p", &url, &alice, &a, branch).unwrap(),
        head_a
    );
    assert_eq!(git(&upstream, &["rev-parse", published]), head_a);

    let moved = root.join("a-previous");
    git(
        &clone,
        &[
            "worktree",
            "move",
            a.to_str().unwrap(),
            moved.to_str().unwrap(),
        ],
    );
    git(
        &clone,
        &["worktree", "add", "--detach", a.to_str().unwrap(), tracked],
    );
    assert!(restarted.require_lease("p", &alice, &a, branch).is_err());
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn mirror_refresh_reconciles_known_and_deleted_refs_without_accepting_a_stale_default() {
    let root = std::env::temp_dir().join(format!("jidoka-mirror-refs-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);
    let seed = root.join("seed");
    let clone = root.join("clone");
    git(&seed, &["checkout", "-b", "trunk"]);
    std::fs::write(seed.join("README.md"), "new default\n").unwrap();
    git(&seed, &["commit", "-am", "default"]);
    let default = git(&seed, &["rev-parse", "HEAD"]);
    let first = git(&upstream, &["rev-parse", "HEAD"]);
    let worker = WorkerId("w-refresh".to_owned());
    git(&seed, &["push", "origin", "trunk", "main:issue"]);
    git(&upstream, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    let mirrors = Mirrors::new("git", root.join("mirrors"));
    mirrors
        .prepare_clone("p", "https://forge.example/unsafe", &clone, "issue", false)
        .unwrap_err();
    assert!(!clone.exists());
    mirrors
        .prepare_clone("p", &url, &clone, "issue", false)
        .unwrap();
    assert_eq!(git(&clone, &["rev-parse", "refs/forge/issue"]), first);
    assert_eq!(git(&clone, &["rev-parse", "refs/jidoka/default"]), default);
    assert!(mirrors.isolated_clone("p", &clone).unwrap());
    assert!(!mirrors.isolated_clone("another-project", &clone).unwrap());
    mirrors
        .record_initial_lease("p", &worker, &clone, "issue", Some(&first))
        .unwrap();

    git(&seed, &["push", "origin", "trunk:issue", ":main"]);
    assert_eq!(
        mirrors.sync("p", &url, &worker, &clone, "issue").unwrap(),
        2
    );
    assert_eq!(git(&clone, &["rev-parse", "refs/forge/issue"]), default);
    assert_eq!(
        git(
            &clone,
            &["for-each-ref", "--format=%(refname)", "refs/forge/main"]
        ),
        ""
    );

    git(&upstream, &["symbolic-ref", "HEAD", "refs/heads/missing"]);
    git(&seed, &["push", "origin", ":issue"]);
    mirrors
        .prepare_clone("p", &url, &clone, "issue", false)
        .unwrap_err();
    mirrors
        .read_default_branch_file("p", &url, "README.md")
        .unwrap_err();
    assert_eq!(git(&clone, &["rev-parse", "refs/forge/issue"]), default);
    assert_eq!(
        mirrors
            .read_snapshot_file("p", &default, "README.md")
            .unwrap()
            .as_deref(),
        Some("new default\n")
    );
    assert!(mirrors.isolated_clone("p", &clone).unwrap());
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_malformed_commit_or_non_commit_ref_stops_import_before_updating_the_clone() {
    let scratch = Scratch::new().unwrap();
    let root = &scratch.0;
    let (_, url) = init_upstream(root);
    let clone = root.join("clone");
    let wrapper = root.join("git");
    git_wrapper(
        &wrapper,
        r#"#!/bin/sh
for arg do
    if [ "$arg" = 'refs/jidoka/default^{commit}' ]; then
        echo 'not-a-commit'
        exit 0
    fi
done
exec git "$@"
"#,
    );
    let storage = root.join("mirrors");
    assert!(matches!(
        Mirrors::new(wrapper, &storage).prepare_clone("p", &url, &clone, "issue", false),
        Err(MirrorError::Git(message)) if message == "refs/jidoka/default did not resolve to a commit"
    ));
    assert!(!clone.exists());

    let mirrors = Mirrors::new("git", storage);
    start_clone(&mirrors, &url, &clone, "issue");
    let default = git(&clone, &["rev-parse", "refs/jidoka/default"]);
    let tree = git(&clone, &["rev-parse", "HEAD^{tree}"]);
    git(&clone, &["update-ref", "refs/forge/bad", &tree]);
    assert!(matches!(
        mirrors.prepare_clone("p", &url, &clone, "issue", false),
        Err(MirrorError::Git(message)) if message.starts_with("invalid commit ref: refs/forge/bad ")
    ));
    assert_eq!(git(&clone, &["rev-parse", "refs/forge/bad"]), tree);
    assert_eq!(git(&clone, &["rev-parse", "refs/jidoka/default"]), default);
}

#[test]
fn first_clone_preparation_recovers_before_and_after_publication() {
    let root =
        std::env::temp_dir().join(format!("jidoka-mirror-first-clone-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (_, url) = init_upstream(&root);
    let clone = root.join("clone");
    let fake_git = root.join("fake-git");
    git_wrapper(
        &fake_git,
        r#"#!/bin/sh
root=${0%/*}
previous=''
for arg do
    if [ "$previous" = init ] && [ "$arg" = --quiet ]; then
        git "$@" || exit $?
        if [ -f "$root/stop-init" ]; then exit 1; fi
        if [ -f "$root/race-init" ]; then mkdir "$root/clone"; fi
        exit $?
    fi
    if [ "$previous" = update-ref ] && [ "$arg" = --stdin ]; then
        if [ -f "$root/stop-import" ]; then exit 1; fi
        if [ -f "$root/add-remote" ]; then
            git -C "$root/clone" remote add unexpected "$root/upstream.git" || exit 1
        fi
    fi
    previous="$arg"
done
exec git "$@"
"#,
    );
    let mirrors = Mirrors::new(&fake_git, root.join("mirrors"));
    let prepare = || mirrors.prepare_clone("p", &url, &clone, "issue", false);
    std::fs::write(root.join("stop-init"), "").unwrap();
    prepare().unwrap_err();
    assert!(!clone.exists());
    std::fs::remove_file(root.join("stop-init")).unwrap();

    std::fs::write(root.join("race-init"), "").unwrap();
    prepare().unwrap_err();
    assert!(clone.is_dir());
    assert!(!clone.join(".git").exists());
    std::fs::remove_dir(&clone).unwrap();
    std::fs::remove_file(root.join("race-init")).unwrap();

    std::fs::write(root.join("stop-import"), "").unwrap();
    prepare().unwrap_err();
    assert!(clone.join(".git").is_dir());
    assert!(!mirrors.isolated_clone("p", &clone).unwrap());
    std::fs::remove_file(root.join("stop-import")).unwrap();

    std::fs::write(root.join("add-remote"), "").unwrap();
    assert!(matches!(
        prepare(),
        Err(MirrorError::Git(message)) if message == "Clone changed during Mirror import"
    ));
    std::fs::remove_file(root.join("add-remote")).unwrap();
    git(&clone, &["remote", "remove", "unexpected"]);
    assert!(!mirrors.isolated_clone("p", &clone).unwrap());
    assert!(matches!(
        mirrors.refresh_default("p", &url, &clone, &clone.join(".git")),
        Err(MirrorError::Git(message)) if message.contains("not in this Project's verified isolated Clone")
    ));
    prepare().unwrap();
    assert!(mirrors.isolated_clone("p", &clone).unwrap());
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_legacy_clone_requires_authorization_even_after_an_interrupted_conversion() {
    let root = std::env::temp_dir().join(format!("jidoka-mirror-legacy-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);
    let clone = root.join("clone");
    let tree = root.join("worker");
    git(&root, &["clone", &url, clone.to_str().unwrap()]);
    git(
        &clone,
        &[
            "worktree",
            "add",
            "-b",
            "local-worker",
            tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    git(
        &clone,
        &[
            "config",
            "--add",
            "remote.origin.fetch",
            "+refs/heads/*:refs/heads/*",
        ],
    );
    git(
        &tree,
        &["commit", "--allow-empty", "-m", "preserve local work"],
    );
    let local = git(&tree, &["rev-parse", "HEAD"]);
    std::fs::write(tree.join("leftover"), "preserve this too").unwrap();
    let mirrors_dir = root.join("mirrors");
    let mirrors = Mirrors::new("git", &mirrors_dir);
    mirrors
        .prepare_clone("p", &url, &clone, "issue", false)
        .unwrap_err();
    let alternates = clone.join(".git/objects/info/alternates");
    std::fs::write(&alternates, format!("{}/objects\n", upstream.display())).unwrap();
    mirrors
        .prepare_clone("p", &url, &clone, "issue", true)
        .unwrap_err();
    assert_eq!(git(&clone, &["remote"]), "origin");
    std::fs::remove_file(alternates).unwrap();

    let wrapper = root.join("git");
    git_wrapper(
        &wrapper,
        r#"#!/bin/sh
previous=''
for arg do
    if [ "$previous" = update-ref ] && [ "$arg" = --stdin ]; then exit 1; fi
    previous="$arg"
done
exec git "$@"
"#,
    );
    let interrupted = Mirrors::new(&wrapper, &mirrors_dir);
    interrupted
        .prepare_clone("p", &url, &clone, "issue", true)
        .unwrap_err();
    assert_eq!(git(&clone, &["remote"]), "");
    assert!(!mirrors.isolated_clone("p", &clone).unwrap());
    mirrors
        .prepare_clone("p", &url, &clone, "issue", false)
        .unwrap_err();

    mirrors
        .prepare_clone("p", &url, &clone, "issue", true)
        .unwrap();
    mirrors
        .prepare_clone("p", &url, &clone, "issue", false)
        .unwrap();
    assert!(mirrors.isolated_clone("p", &clone).unwrap());
    assert_eq!(
        git(
            &clone,
            &["for-each-ref", "--format=%(refname)", "refs/remotes/"]
        ),
        ""
    );
    assert_eq!(
        git(&clone, &["rev-parse", "refs/heads/local-worker"]),
        local
    );
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), local);
    assert_eq!(
        std::fs::read_to_string(tree.join("leftover")).unwrap(),
        "preserve this too"
    );
    let git_dir = git(&tree, &["rev-parse", "--absolute-git-dir"]);
    let tip = mirrors
        .refresh_default("p", &url, &tree, Path::new(&git_dir))
        .unwrap();
    assert_eq!(git(&tree, &["rev-parse", "refs/jidoka/default"]), tip);
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn mirror_publishes_the_sampled_commit_when_head_advances_during_bundling() {
    let root =
        std::env::temp_dir().join(format!("jidoka-mirror-moving-head-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);
    let worktree = root.join("worktree");
    let branch = "jidoka/1";
    let worker = WorkerId("w-moving-head".to_owned());
    let mirrors = Mirrors::new("git", root.join("mirrors"));
    start_clone(&mirrors, &url, &worktree, branch);
    mirrors
        .record_initial_lease("p", &worker, &worktree, branch, None)
        .unwrap();
    git(&worktree, &["commit", "--allow-empty", "-m", "Sampled"]);
    let sampled = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["commit", "--allow-empty", "-m", "Later"]);
    let later = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["branch", "later", &later]);
    git(&worktree, &["reset", "--quiet", "--hard", &sampled]);

    let wrapper = root.join("git");
    git_wrapper(
        &wrapper,
        r#"#!/bin/sh
previous=''
for arg do
    if [ "$previous" = '-C' ]; then tree="$arg"; fi
    if [ "$arg" = bundle ]; then git -C "$tree" reset --quiet --hard later || exit; fi
    previous="$arg"
done
exec git "$@"
"#,
    );
    let moving = Mirrors::new(wrapper, root.join("mirrors"));
    let pushed = moving.push("p", &url, &worker, &worktree, branch).unwrap();
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), later);
    assert_eq!(pushed, sampled);
    assert_eq!(
        git(&upstream, &["rev-parse", "refs/heads/jidoka/1"]),
        sampled
    );

    // Rewinding HEAD instead leaves the sampled commit out of the bundle.
    git(&worktree, &["commit", "--allow-empty", "-m", "Omitted"]);
    let omitted = git(&worktree, &["rev-parse", "HEAD"]);
    assert!(matches!(
        moving.push("p", &url, &worker, &worktree, branch),
        Err(MirrorError::Git(message)) if message == "the bundle did not contain the sampled Worktree commit"
    ));
    assert_eq!(
        git(&upstream, &["rev-parse", "refs/heads/jidoka/1"]),
        sampled
    );
    git(&worktree, &["reset", "--quiet", "--hard", &omitted]);
    assert_eq!(
        mirrors.push("p", &url, &worker, &worktree, branch).unwrap(),
        omitted
    );
    drop(std::fs::remove_dir_all(&root));
}

struct EmptyReplies;

impl Replies for EmptyReplies {
    fn read<'a>(&'a self, _: &'a WorkerId, after: u64) -> ReadFuture<'a> {
        Box::pin(async move {
            Ok(Read {
                replies: Vec::new(),
                next: after,
            })
        })
    }
}

async fn mcp_call(url: &str, bearer: &str, method: &str, params: Value) -> Value {
    let url = url.to_owned();
    let bearer = bearer.to_owned();
    let method = method.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .send_json(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .unwrap();
        resp.body_mut().read_json::<Value>().unwrap()
    })
    .await
    .unwrap()
}

async fn rejects_done_for_a_different_published_head(
    url: &str,
    bearer: &str,
    store: &Sqlite,
    worktree: &Path,
) {
    let previous_head = git(worktree, &["rev-parse", "HEAD"]);
    let overridden = mcp_call(
        url,
        bearer,
        "tools/call",
        json!({
            "name": "done",
            "arguments": {"outcome": "ready", "head_sha": "deadbeef"}
        }),
    )
    .await;
    assert_eq!(
        overridden.pointer("/result/isError"),
        Some(&json!(true)),
        "{overridden}"
    );
    assert!(
        overridden
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .unwrap()
            .contains(&previous_head)
    );
    assert!(
        !store
            .events_after(0, 50)
            .unwrap()
            .iter()
            .any(|e| e.kind == "agent_done")
    );
}

async fn rejects_publish_without_a_binding(url: &str, bearer: &str, store: &Sqlite) {
    for (name, arguments) in [("push", json!({})), ("done", json!({"outcome": "ready"}))] {
        let reply = mcp_call(
            url,
            bearer,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        )
        .await;
        assert_eq!(
            reply.pointer("/result/isError").and_then(Value::as_bool),
            Some(true),
            "{reply}"
        );
        assert!(
            reply
                .pointer("/result/content/0/text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("no active Worktree binding")),
            "{reply}"
        );
    }
    let events = store.events_after(0, 50).unwrap();
    assert!(events.iter().any(|e| e.kind == "push_refused"));
    for event in events {
        assert_ne!(event.kind, "agent_done");
        jidoka_outpost_cli::events::to_wire(&event).unwrap();
    }
}

fn done_after(store: &Sqlite, seq: u64) -> jidoka_outpost_store::Event {
    store
        .events_after(seq, 50)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "agent_done")
        .unwrap()
}

async fn assert_mcp_git_tools(url: &str, bearer: &str) {
    let listed = mcp_call(url, bearer, "tools/list", json!({})).await;
    let names: Vec<&str> = listed
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|t| t.get("name").and_then(Value::as_str).unwrap())
        .collect();
    assert!(
        names.contains(&"push") && names.contains(&"sync"),
        "{names:?}"
    );
}

#[tokio::test]
async fn mcp_push_sync_and_auto_push_on_done() {
    let root = std::env::temp_dir().join(format!("jidoka-mcp-git-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);

    let mirrors = Arc::new(Mirrors::new("git", root.join("mirrors")));
    let wt = root.join("wt");
    let branch = "ji/feat/2-mcp";
    let seed = root.join("seed");
    git(&seed, &["push", "origin", &format!("HEAD:{branch}")]);
    let initial = git(&seed, &["rev-parse", "HEAD"]);
    start_clone(&mirrors, &url, &wt, branch);

    let git_reg = Arc::new(WorkerGit::new(Arc::clone(&mirrors)));
    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("w-mcp".to_owned());
    let bearer = tokens
        .mint(&worker, &["done", "ask", "inbox", "push", "sync"])
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let router = router_with_git(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(EmptyReplies),
        Arc::clone(&git_reg),
    );
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, router).await);
    });

    assert_mcp_git_tools(&mcp_url, &bearer).await;
    rejects_publish_without_a_binding(&mcp_url, &bearer, &store).await;

    let call_tool = |name: &str, args: Value| {
        mcp_call(
            &mcp_url,
            &bearer,
            "tools/call",
            json!({"name": name, "arguments": args}),
        )
    };
    // Bind the Worker, push an unchanged branch (empty bundle avoided), then commit, push, sync, and call done (auto-push!).
    mirrors
        .record_initial_lease("p", &worker, &wt, branch, Some(&initial))
        .unwrap();
    git_reg.bind(
        worker.clone(),
        WorkerBinding {
            project: "p".to_owned(),
            issue: "p#1".to_owned(),
            url: url.clone(),
            worktree: wt.clone(),
            branch: branch.to_owned(),
        },
    );
    let unchanged = call_tool("push", json!({})).await;
    assert_eq!(unchanged["result"]["isError"], json!(false), "{unchanged}");

    std::fs::write(wt.join("f1.txt"), "v1\n").unwrap();
    git(&wt, &["add", "f1.txt"]);
    git(&wt, &["commit", "-m", "v1"]);
    let pushed = call_tool("push", json!({})).await;
    assert_eq!(pushed["result"]["isError"], json!(false), "{pushed}");

    let synced = call_tool("sync", json!({})).await;
    assert_eq!(synced["result"]["isError"], json!(false), "{synced}");

    rejects_done_for_a_different_published_head(&mcp_url, &bearer, &store, &wt).await;
    let unchanged_head = git(&wt, &["rev-parse", "HEAD"]);
    let unchanged = call_tool("done", json!({"outcome": "ready"})).await;
    assert_eq!(unchanged["result"]["isError"], json!(false), "{unchanged}");
    let unchanged_event = done_after(&store, 0);
    let unchanged_body: Value = serde_json::from_str(&unchanged_event.body).unwrap();
    assert_eq!(unchanged_body["pushed_head_sha"], unchanged_head);

    std::fs::write(wt.join("f2.txt"), "v2\n").unwrap();
    git(&wt, &["add", "f2.txt"]);
    git(&wt, &["commit", "-m", "v2"]);
    let expected_head = git(&wt, &["rev-parse", "HEAD"]);
    let done = call_tool("done", json!({"outcome": "ready"})).await;
    assert_eq!(done["result"]["isError"], json!(false), "{done}");
    assert_eq!(
        git(&upstream, &["rev-parse", &format!("refs/heads/{branch}")]),
        expected_head
    );
    let event = done_after(&store, unchanged_event.seq);
    let body: Value = serde_json::from_str(&event.body).unwrap();
    assert_eq!(body["pushed_head_sha"], expected_head);
    assert!(
        body.get("head_sha").is_none(),
        "a push does not claim a review"
    );
    let wire = jidoka_outpost_cli::events::to_wire(&event).unwrap();
    assert!(matches!(
        wire.body, jidoka_protocol::types::EventBody::AgentDone(done)
            if done.pushed_head_sha.as_deref() == Some(expected_head.as_str())
    ));

    git_reg.unbind(&worker);
    task.abort();
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn a_read_only_done_must_name_the_commit_in_its_own_worktree() {
    use jidoka_outpost_cli::worktree::Worktrees;

    let root = std::env::temp_dir().join(format!("jidoka-mcp-review-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, forge) = init_upstream(&root);
    let wt = root.join("review");
    git(&root, &["clone", &forge, wt.to_str().unwrap()]);
    let first = git(&wt, &["rev-parse", "HEAD"]);

    let seed = root.join("seed");
    git(
        &seed,
        &["commit", "--allow-empty", "-m", "new published head"],
    );
    git(&seed, &["push", "origin", "main"]);
    let second = git(&upstream, &["rev-parse", "HEAD"]);
    // The Forge going offline must not make MCP infer the reviewed commit from anything but its Worktree.
    std::fs::rename(upstream, root.join("offline.git")).unwrap();

    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let bearer = tokens
        .mint(&WorkerId("review-a".to_owned()), &["done"])
        .unwrap();
    tokens.mark_read_only(&bearer, Some((Worktrees::new("git"), wt.clone())));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(EmptyReplies),
    );
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });

    let done =
        |head| json!({"name": "done", "arguments": {"outcome": "approved", "head_sha": head}});
    let rejected = mcp_call(&mcp_url, &bearer, "tools/call", done(&second)).await;
    assert_eq!(rejected["result"]["isError"], true);
    assert!(
        rejected["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&first)
    );
    assert_eq!(store.events_after(0, 10).unwrap(), Vec::new());

    let accepted = mcp_call(&mcp_url, &bearer, "tools/call", done(&first)).await;
    assert_eq!(accepted["result"]["isError"], false);
    let from_first = &store.events_after(0, 10).unwrap()[0];
    let body: Value = serde_json::from_str(&from_first.body).unwrap();
    assert_eq!(body["head_sha"], first);
    assert!(body.get("pushed_head_sha").is_none());

    let without_head = mcp_call(
        &mcp_url,
        &bearer,
        "tools/call",
        json!({"name": "done", "arguments": {"outcome": "approved"}}),
    )
    .await;
    assert_eq!(without_head["result"]["isError"], false);
    let unnamed = &store.events_after(from_first.seq, 10).unwrap()[0];
    let body: Value = serde_json::from_str(&unnamed.body).unwrap();
    assert!(body.get("head_sha").is_none());

    let fresh = root.join("refreshed");
    git(
        &root,
        &["clone", seed.to_str().unwrap(), fresh.to_str().unwrap()],
    );
    let next = tokens
        .mint(&WorkerId("review-b".to_owned()), &["done"])
        .unwrap();
    tokens.mark_read_only(&next, Some((Worktrees::new("git"), fresh)));
    let accepted = mcp_call(&mcp_url, &next, "tools/call", done(&second)).await;
    assert_eq!(accepted["result"]["isError"], false);
    let from_second = &store.events_after(unnamed.seq, 10).unwrap()[0];
    let body: Value = serde_json::from_str(&from_second.body).unwrap();
    assert_eq!(body["head_sha"], second);
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), first);
    task.abort();
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn mcp_done_skips_auto_push_when_push_tool_is_not_granted() {
    let root = std::env::temp_dir().join(format!("jidoka-mcp-ro-done-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();

    let mirrors = Arc::new(Mirrors::new("git", root.join("mirrors")));
    let git_reg = Arc::new(WorkerGit::new(mirrors));
    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("w-ro".to_owned());
    let bearer = tokens.mint(&worker, &["done"]).unwrap();
    git_reg.bind(
        worker.clone(),
        WorkerBinding {
            project: "p".to_owned(),
            issue: "p#2".to_owned(),
            url: "ssh://invalid.example/none.git".to_owned(),
            worktree: root.clone(),
            branch: "ji/ro".to_owned(),
        },
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router_with_git(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(EmptyReplies),
        Arc::clone(&git_reg),
    );
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });

    let done = mcp_call(
        &mcp_url,
        &bearer,
        "tools/call",
        json!({"name": "done", "arguments": {"outcome": "dev"}}),
    )
    .await;
    assert_eq!(done["result"]["isError"], json!(false), "{done}");

    git_reg.unbind(&worker);
    task.abort();
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn mcp_git_error_paths_record_refusals() {
    let root = std::env::temp_dir().join(format!("jidoka-mcp-git-err-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();

    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("w-err".to_owned());
    let bearer = tokens.mint(&worker, &["done", "push", "sync"]).unwrap();

    // MCP without Mirror returns isError cleanly.
    let no_git_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let no_git_url = format!("http://{}/mcp", no_git_listener.local_addr().unwrap());
    let no_git_router = router(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(EmptyReplies),
    );
    let no_git_task = tokio::spawn(async move {
        drop(axum::serve(no_git_listener, no_git_router).await);
    });
    let no_mirror = mcp_call(
        &no_git_url,
        &bearer,
        "tools/call",
        json!({"name": "push", "arguments": {}}),
    )
    .await;
    assert_eq!(no_mirror["result"]["isError"], json!(true));
    no_git_task.abort();

    // Losing the Forge after preparation triggers push_refused and sync_refused Events.
    let (upstream, url) = init_upstream(&root);
    let mirrors = Arc::new(Mirrors::new("git", root.join("broken-mirrors")));
    let worktree = root.join("worktree");
    let branch = "ji/feat/3-err";
    let seed = root.join("seed");
    git(&seed, &["push", "origin", &format!("HEAD:{branch}")]);
    let initial = git(&seed, &["rev-parse", "HEAD"]);
    start_clone(&mirrors, &url, &worktree, branch);
    mirrors
        .record_initial_lease("p", &worker, &worktree, branch, Some(&initial))
        .unwrap();
    std::fs::rename(upstream, root.join("unavailable")).unwrap();
    let broken_git = Arc::new(WorkerGit::new(mirrors));
    broken_git.bind(
        worker,
        WorkerBinding {
            project: "p".to_owned(),
            issue: "p#3".to_owned(),
            url,
            worktree,
            branch: branch.to_owned(),
        },
    );
    let err_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err_url = format!("http://{}/mcp", err_listener.local_addr().unwrap());
    let err_router = router_with_git(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(EmptyReplies),
        broken_git,
    );
    let err_task = tokio::spawn(async move {
        drop(axum::serve(err_listener, err_router).await);
    });
    let bad_push = mcp_call(
        &err_url,
        &bearer,
        "tools/call",
        json!({"name": "push", "arguments": {}}),
    )
    .await;
    assert_eq!(bad_push["result"]["isError"], json!(true));
    let bad_sync = mcp_call(
        &err_url,
        &bearer,
        "tools/call",
        json!({"name": "sync", "arguments": {}}),
    )
    .await;
    assert_eq!(bad_sync["result"]["isError"], json!(true));
    let events = store.events_after(0, 100).unwrap();
    assert!(events.iter().any(|e| e.kind == "push_refused"));
    assert!(events.iter().any(|e| e.kind == "sync_refused"));
    err_task.abort();
    drop(std::fs::remove_dir_all(&root));
}

fn pin_checking_forge_git(path: &Path) {
    git_wrapper(
        path,
        r#"#!/bin/sh
root=${0%/*}
for arg do
    shift
    case "$arg" in
        ssh://git@*.example/o/r.git)
            host=${arg#ssh://git@}
            host=${host%/o/r.git}
            printf '%s\n' "$host" >> "$root/contacts"
            grep -qx "$host ssh-ed25519 fixture" "$root"/mirrors/.project-*/known_hosts ||
                exit 1
            export GIT_ALLOW_PROTOCOL=file
            set -- "$@" "$root/upstream.git"
            ;;
        *) set -- "$@" "$arg" ;;
    esac
done
exec git "$@"
"#,
    );
}

#[tokio::test]
async fn active_mcp_tools_use_rotated_forge_route_and_refuse_withdrawal() {
    let root = std::env::temp_dir().join(format!("jidoka-mcp-rotate-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, fixture) = init_upstream(&root);
    let branch = "ji/feat/rotate";
    let seed = root.join("seed");
    git(&seed, &["push", "origin", &format!("HEAD:{branch}")]);
    let initial = git(&seed, &["rev-parse", "HEAD"]);
    let mirrors_dir = root.join("mirrors");
    let mirrors = Mirrors::new("git", &mirrors_dir);
    let worker = WorkerId("w-rotate".to_owned());
    let worktree = root.join("worktree");
    start_clone(&mirrors, &fixture, &worktree, branch);
    mirrors
        .record_initial_lease("p", &worker, &worktree, branch, Some(&initial))
        .unwrap();
    mirrors.forge_public_key("p").unwrap();

    let fake_git = root.join("fake-git");
    pin_checking_forge_git(&fake_git);
    let git_reg = Arc::new(WorkerGit::new(Arc::new(Mirrors::new(
        &fake_git,
        &mirrors_dir,
    ))));
    let old = ssh_route("old.example");
    let new = ssh_route("new.example");
    git_reg.confirm_route("p", &old).unwrap();
    git_reg.bind(
        worker.clone(),
        WorkerBinding {
            project: "p".to_owned(),
            issue: "p#1".to_owned(),
            url: old.ssh_url,
            worktree,
            branch: branch.to_owned(),
        },
    );
    let tokens = Arc::new(Tokens::default());
    let bearer = tokens.mint(&worker, &["push", "sync", "done"]).unwrap();
    let store = Arc::new(Sqlite::memory().unwrap());
    let app = router_with_git(
        tokens,
        Arc::clone(&store),
        Arc::new(EmptyReplies),
        Arc::clone(&git_reg),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });
    let call_tool = |name| {
        mcp_call(
            &url,
            &bearer,
            "tools/call",
            json!({"name": name, "arguments": {"outcome": "ready"}}),
        )
    };
    git_reg.confirm_route("p", &new).unwrap();
    for tool in ["push", "sync"] {
        let reply = call_tool(tool).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    let contacts = root.join("contacts");
    let rotated = std::fs::read_to_string(&contacts).unwrap();
    assert_eq!(rotated, "new.example\nnew.example\n");

    git_reg.block_route("p");
    for tool in ["push", "done", "sync"] {
        let reply = call_tool(tool).await;
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("no currently confirmed Forge SSH route"),
            "{reply}"
        );
    }
    assert_eq!(std::fs::read_to_string(contacts).unwrap(), rotated);
    assert_eq!(
        git(&upstream, &["rev-parse", &format!("refs/heads/{branch}")]),
        initial
    );
    assert!(
        store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .all(|event| event.kind != "agent_done")
    );
    git_reg.confirm_route("p", &new).unwrap();
    let done = call_tool("done").await;
    assert_eq!(done["result"]["isError"], false, "{done}");
    task.abort();
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn mcp_host_key_mismatch_records_event() {
    let root = std::env::temp_dir().join(format!("jidoka-mcp-hk-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();

    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("w-hk".to_owned());
    let bearer = tokens.mint(&worker, &["sync"]).unwrap();

    let worktree = root.join("worktree");
    let (_, fixture) = init_upstream(&root);
    let mirrors_dir = root.join("hk-mirrors");
    let mirrors = Mirrors::new("git", &mirrors_dir);
    start_clone(&mirrors, &fixture, &worktree, "ji/feat/4-hk");
    mirrors
        .record_initial_lease("p", &worker, &worktree, "ji/feat/4-hk", None)
        .unwrap();
    mirrors.forge_public_key("p").unwrap();

    // Only the Forge transport fails; preparing the local Mirror and inspecting the Clone still work.
    let fake_git = root.join("fake-git.sh");
    git_wrapper(
        &fake_git,
        r#"#!/bin/sh
for arg do
    if [ "$arg" = fetch ]; then echo 'Host key verification failed.' >&2; exit 128; fi
done
exec git "$@"
"#,
    );
    let hk_git = Arc::new(WorkerGit::new(Arc::new(Mirrors::new(
        &fake_git,
        &mirrors_dir,
    ))));
    let route = ssh_route("example.com");
    hk_git.confirm_route("p", &route).unwrap();
    hk_git.bind(
        worker,
        WorkerBinding {
            project: "p".to_owned(),
            issue: "p#4".to_owned(),
            url: route.ssh_url,
            worktree,
            branch: "ji/feat/4-hk".to_owned(),
        },
    );
    let hk_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hk_url = format!("http://{}/mcp", hk_listener.local_addr().unwrap());
    let hk_router = router_with_git(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(EmptyReplies),
        hk_git,
    );
    let hk_task = tokio::spawn(async move {
        drop(axum::serve(hk_listener, hk_router).await);
    });
    let hk_res = mcp_call(
        &hk_url,
        &bearer,
        "tools/call",
        json!({"name": "sync", "arguments": {}}),
    )
    .await;
    assert_eq!(hk_res["result"]["isError"], json!(true));
    assert!(
        store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .any(|e| e.kind == "forge_host_key_mismatch")
    );
    hk_task.abort();
    drop(std::fs::remove_dir_all(&root));
}
