//! Tests for Worktree teardown hygiene, default-branch `.jidoka/` Mirror reads,
//! birth-time-verified process sweeps, squash-merge Leftovers checks, `git clean -ffdq`,
//! and `GIT_CONFIG_COUNT` AI-trailer hook chaining.

#![expect(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test assertions fail the test directly"
)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use jidoka_outpost_cli::mirror::Mirrors;
use jidoka_outpost_cli::teardown::{
    Leftovers, ProcessInfo, SweepReport, TEARDOWN_FILE, TeardownConfig, discard_leftovers,
    ensure_trailer_hook_dir, inspect_leftovers, is_squash_merged, parse_config, parse_proc_stat,
    remove_clean_worktree, retire_worktree, run_cleanup_commands, sweep_with,
};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jidoka-teardown-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=jidoka",
            "-c",
            "user.email=jidoka@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn parse_config_handles_valid_and_invalid_toml() {
    let cfg = parse_config("cleanup = [\"rm -rf .cache\"]\nstrip_ai_trailers = true\n");
    assert_eq!(cfg.cleanup, vec!["rm -rf .cache"]);
    assert!(cfg.strip_ai_trailers);

    let fallback = parse_config("not valid [[[ toml");
    assert_eq!(fallback.cleanup, Vec::<String>::new());
    assert!(!fallback.strip_ai_trailers);
}

#[test]
fn mirror_reads_jidoka_config_only_from_default_branch() {
    let root = temp_dir("mirror-default");
    let origin = root.join("origin.git");
    let seed = root.join("seed");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(&seed).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);
    git(&seed, &["init", "-b", "main"]);
    std::fs::create_dir_all(seed.join(".jidoka")).unwrap();
    std::fs::write(
        seed.join(TEARDOWN_FILE),
        "cleanup = [\"echo default-clean\"]\nstrip_ai_trailers = true\n",
    )
    .unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-m", "default config"]);
    git(
        &seed,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&seed, &["push", "-u", "origin", "main"]);

    // Unmerged issue branch modifies .jidoka/teardown.toml maliciously.
    git(&seed, &["checkout", "-b", "ji/fix/99-evil"]);
    std::fs::write(
        seed.join(TEARDOWN_FILE),
        "cleanup = [\"echo evil-branch\"]\nstrip_ai_trailers = false\n",
    )
    .unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-m", "evil branch edit"]);
    git(&seed, &["push", "-u", "origin", "ji/fix/99-evil"]);

    let mirrors = Mirrors::new(PathBuf::from("git"), root.join("mirrors"));
    let url = format!("file://{}", origin.display());
    let text = mirrors
        .read_default_branch_file("proj", &url, TEARDOWN_FILE)
        .unwrap()
        .unwrap();
    let cfg = parse_config(&text);
    assert_eq!(cfg.cleanup, vec!["echo default-clean"]);
    assert!(cfg.strip_ai_trailers);

    assert_eq!(
        mirrors
            .read_default_branch_file("proj", &url, ".jidoka/nonexistent.toml")
            .unwrap(),
        None
    );
    mirrors
        .read_default_branch_file("proj", &url, "../escape")
        .unwrap_err();

    // Verify WorkerGit::mirrors() exposes the Mirror manager.
    let wg = jidoka_outpost_cli::mcp::WorkerGit::new(std::sync::Arc::new(mirrors));
    assert!(
        wg.mirrors()
            .read_default_branch_file("proj", &url, TEARDOWN_FILE)
            .unwrap()
            .is_some()
    );

    // An unavailable Forge must not be masked by a previously cached config.
    std::fs::rename(&origin, root.join("unavailable.git")).unwrap();
    wg.mirrors()
        .read_default_branch_file("proj", &url, TEARDOWN_FILE)
        .unwrap_err();

    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn cleanup_commands_run_in_worktree_and_report_failures() {
    let wt = temp_dir("cleanup");
    std::fs::write(wt.join("junk.tmp"), "x").unwrap();
    let errs = run_cleanup_commands(
        &wt,
        &[
            "  ".to_owned(),
            "rm -f junk.tmp".to_owned(),
            "exit 7".to_owned(),
        ],
        None,
    );
    assert!(!wt.join("junk.tmp").exists());
    assert_eq!(errs.len(), 1);
    assert!(errs[0].contains("exit 7"), "{errs:?}");

    // Running with an agent_user invokes sudo -n -u <user> and reports failure cleanly.
    let sudo_errs = run_cleanup_commands(&wt, &["true".to_owned()], Some("jidoka_no_such_user"));
    assert_eq!(sudo_errs.len(), 1);
    drop(std::fs::remove_dir_all(&wt));
}

#[test]
fn sweep_verifies_birth_time_skips_ancestors_and_reports_unreadable_table() {
    let parents = BTreeMap::from([(100, 50), (50, 1), (200, 1), (201, 1), (202, 1)]);
    let births = Mutex::new(BTreeMap::from([
        (200, "t1".to_owned()),
        (201, "t2-reused".to_owned()), // mismatch before SIGTERM -> never signaled
        (202, "t3".to_owned()),        // matches SIGTERM, changes before SIGKILL -> no SIGKILL
    ]));
    let signals = Mutex::new(Vec::<(u32, i32)>::new());

    let report = sweep_with(
        Ok(vec![
            ProcessInfo {
                pid: 50,
                birth_id: "anc".to_owned(),
            },
            ProcessInfo {
                pid: 100,
                birth_id: "self".to_owned(),
            },
            ProcessInfo {
                pid: 200,
                birth_id: "t1".to_owned(),
            },
            ProcessInfo {
                pid: 201,
                birth_id: "t2".to_owned(),
            },
            ProcessInfo {
                pid: 202,
                birth_id: "t3".to_owned(),
            },
        ]),
        100,
        |pid| parents.get(&pid).copied(),
        |pid| births.lock().unwrap().get(&pid).cloned(),
        |pid, sig| {
            signals.lock().unwrap().push((pid, sig));
            true
        },
        || {
            // Simulate PID 202 exiting and being reused during grace period.
            births.lock().unwrap().insert(202, "t3-reused".to_owned());
        },
    );
    assert_eq!(report, SweepReport::Terminated(vec![200, 202]));
    assert_eq!(
        *signals.lock().unwrap(),
        vec![(200, 15), (202, 15), (200, 9)]
    );

    let unresolved = sweep_with(
        Err("procfs denied".to_owned()),
        100,
        |_| None,
        |_| None,
        |_, _| panic!("must not signal when process table is unreadable"),
        || {},
    );
    assert_eq!(unresolved, SweepReport::Unresolved("procfs denied".into()));

    let clean = sweep_with(Ok(vec![]), 100, |_| None, |_| None, |_, _| false, || {});
    assert_eq!(clean, SweepReport::Clean);
}

#[test]
fn leftovers_detects_dirty_unpushed_squash_merged_and_discards_nested_git() {
    let wt = temp_dir("leftovers");
    let git_bin = Path::new("git");
    git(&wt, &["init", "-b", "main"]);
    std::fs::write(wt.join("a.txt"), "hello\n").unwrap();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-m", "init"]);

    assert_eq!(
        inspect_leftovers(git_bin, &wt, "main").unwrap(),
        Leftovers::Clean
    );

    // Untracked file inside subdirectory detected fail-closed via --untracked-files=all.
    std::fs::create_dir_all(wt.join("sub")).unwrap();
    std::fs::write(wt.join("sub/new.txt"), "u").unwrap();
    assert!(matches!(
        inspect_leftovers(git_bin, &wt, "main").unwrap(),
        Leftovers::Dirty(ref s) if s.contains("sub/new.txt")
    ));

    // Nested git repository is completely removed by git clean -ffdq.
    let nested = wt.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    std::fs::write(nested.join("n.txt"), "n").unwrap();
    discard_leftovers(git_bin, &wt).unwrap();
    assert!(!nested.exists());
    assert_eq!(
        inspect_leftovers(git_bin, &wt, "main").unwrap(),
        Leftovers::Clean
    );

    // Unpushed commit on feature branch vs main.
    git(&wt, &["checkout", "-b", "feature"]);
    std::fs::write(wt.join("f.txt"), "feat\n").unwrap();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-m", "feat commit 1"]);
    assert_eq!(
        inspect_leftovers(git_bin, &wt, "main").unwrap(),
        Leftovers::UnpushedCommits
    );

    // Squash-merge the exact same change onto main: merge-tree --write-tree sees no diff -> Clean!
    git(&wt, &["checkout", "main"]);
    std::fs::write(wt.join("f.txt"), "feat\n").unwrap();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-m", "squash feat"]);
    git(&wt, &["checkout", "feature"]);
    assert_eq!(
        inspect_leftovers(git_bin, &wt, "main").unwrap(),
        Leftovers::Clean
    );

    // Non-git directory fails closed on inspect_leftovers and discard_leftovers.
    let non_git = temp_dir("not-a-repo");
    inspect_leftovers(git_bin, &non_git, "main").unwrap_err();
    discard_leftovers(git_bin, &non_git).unwrap_err();
    // Missing ref fails closed on git rev-list and is_squash_merged.
    inspect_leftovers(git_bin, &wt, "refs/heads/no-such-branch").unwrap_err();
    is_squash_merged(git_bin, &wt, "refs/heads/no-such-branch").unwrap_err();
    drop(std::fs::remove_dir_all(&non_git));

    // Full retire_worktree pipeline runs cleanup + OS sweep (terminating a lingering child) + leftovers inspection.
    let mut sleeper = Command::new("sleep")
        .arg("30")
        .current_dir(&wt)
        .spawn()
        .unwrap();
    let sleeper_pid = sleeper.id();
    let default_oid = git(&wt, &["rev-parse", "main"]);
    let report = retire_worktree(
        git_bin,
        &wt,
        &TeardownConfig {
            cleanup: vec!["true".to_owned()],
            strip_ai_trailers: false,
        },
        None,
        default_oid.trim(),
    );
    drop(sleeper.kill());
    drop(sleeper.wait());
    assert_eq!(report.cleanup_failures, Vec::<String>::new());
    assert!(
        matches!(report.sweep, SweepReport::Terminated(ref pids) if pids.contains(&sleeper_pid))
            || report.sweep == SweepReport::Clean,
        "{:?}",
        report.sweep
    );
    assert_eq!(report.leftovers.unwrap(), Leftovers::Clean);
    assert!(
        !jidoka_outpost_cli::teardown::TeardownReport {
            cleanup_failures: vec![],
            sweep: SweepReport::Clean,
            leftovers: Ok(Leftovers::Clean),
        }
        .has_warnings()
    );
    assert!(
        jidoka_outpost_cli::teardown::TeardownReport {
            cleanup_failures: vec![],
            sweep: SweepReport::Unresolved("denied".into()),
            leftovers: Ok(Leftovers::Clean),
        }
        .has_warnings()
    );
    assert!(
        jidoka_outpost_cli::teardown::TeardownReport {
            cleanup_failures: vec![],
            sweep: SweepReport::Clean,
            leftovers: Ok(Leftovers::UnpushedCommits),
        }
        .has_warnings()
    );

    // parse_proc_stat handles comm names containing spaces/parens.
    let stat = "1234 (my (proc) 1) S 567 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 987654 18";
    assert_eq!(parse_proc_stat(stat), Some((567, "987654".to_owned())));
    assert_eq!(parse_proc_stat("malformed"), None);

    drop(std::fs::remove_dir_all(&wt));
}

#[test]
fn ai_trailer_hook_strips_vendor_trailers_and_chains_repo_hooks() {
    let root = temp_dir("hooks");
    let repo = root.join("repo");
    let hooks_dir = root.join("jidoka-hooks");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);

    // Install repository's own pre-commit and commit-msg hooks to verify chaining.
    let marker = root.join("hook-trace.txt");
    let repo_hooks = repo.join(".git/hooks");
    let pre = repo_hooks.join("pre-commit");
    std::fs::write(
        &pre,
        format!("#!/bin/sh\necho pre-commit >> \"{}\"\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&pre, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cm = repo_hooks.join("commit-msg");
    std::fs::write(
        &cm,
        format!("#!/bin/sh\necho commit-msg >> \"{}\"\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&cm, std::fs::Permissions::from_mode(0o755)).unwrap();

    let installed = ensure_trailer_hook_dir(&hooks_dir).unwrap();
    // Re-running over existing 0o555 hooks updates them idempotently.
    let installed = ensure_trailer_hook_dir(&installed).unwrap();
    std::fs::write(repo.join("file.txt"), "content\n").unwrap();
    git(&repo, &["add", "."]);

    let commit_out = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", &installed)
        .args([
            "-c",
            "user.name=jidoka",
            "-c",
            "user.email=jidoka@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Add feature\n\nCo-Authored-By: Claude <noreply@anthropic.com>\nCo-Authored-By: Pi <pi@example.com>\nCo-Authored-By: Pierre <pierre@example.com>",
        ])
        .output()
        .unwrap();
    assert!(
        commit_out.status.success(),
        "{}",
        String::from_utf8_lossy(&commit_out.stderr)
    );

    let msg = git(&repo, &["log", "-1", "--pretty=%B"]);
    assert!(msg.contains("Add feature"), "{msg}");
    assert!(
        !msg.contains("Claude"),
        "AI trailer should be stripped: {msg}"
    );
    assert!(
        !msg.contains("Pi <pi@example.com>"),
        "Pi AI trailer should be stripped: {msg}"
    );
    assert!(
        msg.contains("Pierre <pierre@example.com>"),
        "human co-author Pierre must NOT be stripped: {msg}"
    );

    let trace = std::fs::read_to_string(&marker).unwrap();
    assert!(trace.contains("pre-commit"), "{trace}");
    assert!(trace.contains("commit-msg"), "{trace}");

    // Hooks directory is read-only (0o555); restore 0o755 before removing temp dir.
    assert_eq!(
        std::fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
        0o555
    );
    std::fs::set_permissions(&installed, std::fs::Permissions::from_mode(0o755)).unwrap();
    drop(std::fs::remove_dir_all(&root));
}

#[cfg(target_os = "linux")]
#[test]
fn a_missing_worktree_leaves_the_process_sweep_unresolved() {
    let root = temp_dir("missing");
    let missing = root.join("removed");
    let report = jidoka_outpost_cli::teardown::sweep_worktree(&missing);
    std::fs::remove_dir(root).unwrap();
    assert!(matches!(report, SweepReport::Unresolved(why) if why.contains("removed")));
}

#[test]
fn a_locked_worktree_keeps_its_session_when_git_refuses_removal() {
    let root = temp_dir("locked");
    let repo = root.join("repo");
    let tree = root.join("worker");
    let session = root.join("worker.session");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "init"]);
    let oid = git(&repo, &["rev-parse", "main"]);
    git(
        &repo,
        &["worktree", "add", "--detach", tree.to_str().unwrap()],
    );
    git(&repo, &["worktree", "lock", tree.to_str().unwrap()]);
    std::fs::write(&session, "resume").unwrap();

    let error = remove_clean_worktree(Path::new("git"), &tree, oid.trim(), None).unwrap_err();
    assert!(error.contains("git worktree remove exited"), "{error}");
    assert!(tree.join(".git").is_file());
    assert_eq!(std::fs::read_to_string(session).unwrap(), "resume");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn remove_clean_worktree_preserves_unbound_branches_and_removes_only_its_notes() {
    let root = temp_dir("remove-clean");
    let repo = root.join("repo");
    let wt = root.join("worktrees").join("w-jidoka-1-dev");
    let wt_fresh = root.join("worktrees").join("w-jidoka-1-dev.w2");
    let wt_rel = root.join("worktrees").join("w-jidoka-2-dev");
    let non_wt = root.join("plain");
    let sub_wt = root.join("sub");
    let bare_wt = root.join("bare");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&non_wt).unwrap();
    std::fs::create_dir_all(&sub_wt).unwrap();
    std::fs::create_dir_all(&bare_wt).unwrap();

    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "ji/feature/1-dev",
            wt.to_str().unwrap(),
        ],
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "ji/feature/1-dev-w2",
            wt_fresh.to_str().unwrap(),
        ],
    );
    let session_file = root.join("worktrees").join("w-jidoka-1-dev.session");
    let fresh_session = root.join("worktrees").join("w-jidoka-1-dev.w2.session");
    let current_file = root.join("worktrees").join("w-jidoka-1-dev.current");
    let read_only = root
        .join("worktrees")
        .join("w-jidoka-1-dev.read-only-current");
    let review_note = root.join("worktrees").join("w-jidoka-1-dev.review-worker");
    std::fs::write(&session_file, "").unwrap();
    std::fs::write(&fresh_session, "").unwrap();
    std::fs::write(&current_file, "w2").unwrap();
    std::fs::write(&review_note, "review-worker").unwrap();
    let default_oid = git(&repo, &["rev-parse", "main"]);
    let default_oid = default_oid.trim();
    std::fs::write(&read_only, format!("review-worker {default_oid}\nw2")).unwrap();

    // Fail closed on symbolic or missing baselines.
    assert!(!remove_clean_worktree(Path::new("git"), &wt, "HEAD", None).unwrap());
    assert!(!remove_clean_worktree(Path::new("git"), &wt, "", None).unwrap());
    assert!(wt.exists());

    // Ordinary directories and submodule or bare-repo markers are not linked Worktrees.
    std::fs::create_dir_all(repo.join(".git/modules/sub")).unwrap();
    std::fs::write(sub_wt.join(".git"), "gitdir: ../repo/.git/modules/sub\n").unwrap();
    std::fs::write(
        bare_wt.join(".git"),
        format!("gitdir: {}/bare.git/worktrees/w1\n", root.display()),
    )
    .unwrap();
    assert!(!remove_clean_worktree(Path::new("git"), &non_wt, default_oid, None).unwrap());
    assert!(!remove_clean_worktree(Path::new("git"), &sub_wt, default_oid, None).unwrap());
    assert!(!remove_clean_worktree(Path::new("git"), &bare_wt, default_oid, None).unwrap());
    assert!(
        !remove_clean_worktree(
            Path::new("git"),
            &wt,
            default_oid,
            Some("jidoka_no_such_user"),
        )
        .unwrap()
    );

    // Relative gitdir resolves cleanly; missing Git fails before removal.
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "ji/feature/2-dev",
            wt_rel.to_str().unwrap(),
        ],
    );
    std::fs::write(
        wt_rel.join(".git"),
        "gitdir: ../../repo/.git/worktrees/w-jidoka-2-dev\n",
    )
    .unwrap();
    assert!(
        !remove_clean_worktree(
            Path::new("/nonexistent-git-bin"),
            &wt_rel,
            default_oid,
            None
        )
        .unwrap()
    );
    std::fs::write(wt_rel.join("dirty.txt"), "untracked\n").unwrap();
    assert!(!remove_clean_worktree(Path::new("git"), &wt_rel, default_oid, None).unwrap());
    assert!(wt_rel.join("dirty.txt").exists());
    std::fs::remove_file(wt_rel.join("dirty.txt")).unwrap();
    assert!(remove_clean_worktree(Path::new("git"), &wt_rel, default_oid, None).unwrap());
    assert!(!wt_rel.exists());

    // Retiring base worktree removes its .session without clobbering .current pointing to w2.
    std::fs::write(wt.join("dirty.txt"), "keep me\n").unwrap();
    assert!(!remove_clean_worktree(Path::new("git"), &wt, default_oid, None).unwrap());
    assert!(session_file.exists());
    assert!(review_note.exists());
    std::fs::remove_file(wt.join("dirty.txt")).unwrap();
    assert!(remove_clean_worktree(Path::new("git"), &wt, default_oid, None).unwrap());
    assert!(!wt.exists());
    assert!(!session_file.exists());
    assert!(!review_note.exists());
    assert!(
        current_file.exists(),
        "must preserve .current for active fresh worktree w2"
    );

    assert!(read_only.exists());
    assert!(remove_clean_worktree(Path::new("git"), &wt_fresh, default_oid, None).unwrap());
    assert!(!wt_fresh.exists());
    assert!(!fresh_session.exists());
    assert!(!current_file.exists());
    assert!(!read_only.exists());

    let branches = git(&repo, &["branch", "--list"]);
    assert!(branches.contains("main"), "{branches}");
    assert!(branches.contains("ji/feature/1-dev"), "{branches}");
    assert!(branches.contains("ji/feature/2-dev"), "{branches}");

    drop(std::fs::remove_dir_all(&root));
}
