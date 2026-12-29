//! Real-git tests for Outpost Mirrors, SSH command/error classification, bundle `push`/`sync`, and MCP auto-push on `done`.

#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step is a failed test"
)]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use jidoka_domain::command::WorkerId;
use jidoka_outpost_cli::mcp::{
    Read, ReadFuture, Replies, Tokens, WorkerBinding, WorkerGit, router, router_with_git,
};
use jidoka_outpost_cli::mirror::{
    MirrorError, Mirrors, classify_git_error, ensure_ssh_key, ssh_command,
};
use jidoka_outpost_store::OutpostStore as _;
use jidoka_outpost_store_sqlite::Sqlite;
use serde_json::{Value, json};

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

fn init_upstream(root: &Path) -> (std::path::PathBuf, String) {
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
    let (key, pub_key) = ensure_ssh_key(&dir).unwrap();
    assert!(key.exists());
    assert!(pub_key.starts_with("ssh-ed25519 "), "{pub_key}");
    // Second call reuses existing keypair.
    let (key2, pub_key2) = ensure_ssh_key(&dir).unwrap();
    assert_eq!(key, key2);
    assert_eq!(pub_key, pub_key2);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn mirror_bootstrap_push_cap_lease_and_sync_round_trip() {
    let root = std::env::temp_dir().join(format!("jidoka-mirror-rt-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);

    let mirrors = Mirrors::new("git", root.join("mirrors"));
    let wt = root.join("agent-wt");
    let branch = "ji/feat/1-demo";
    mirrors.bootstrap_clone("p", &url, &wt, branch).unwrap();

    // Agent Clone has NO configured remote.
    assert_eq!(git(&wt, &["remote"]), "");

    // Commit in Agent Clone and push via Mirror bundle.
    std::fs::write(wt.join("a.txt"), "one\n").unwrap();
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-m", "one"]);
    let head1 = mirrors.push("p", &url, &wt, branch).unwrap();
    assert_eq!(
        git(&upstream, &["rev-parse", &format!("refs/heads/{branch}")]),
        head1
    );

    // Pushing again with no new commits succeeds as a no-op.
    let head_noop = mirrors.push("p", &url, &wt, branch).unwrap();
    assert_eq!(head_noop, head1);

    // Oversized bundle is refused before touching the Mirror.
    let tiny = Mirrors::new("git", root.join("mirrors")).with_max_bundle_bytes(16);
    std::fs::write(wt.join("b.txt"), "two-two-two-two-two-two\n").unwrap();
    git(&wt, &["add", "b.txt"]);
    git(&wt, &["commit", "-m", "two"]);
    assert!(matches!(
        tiny.push("p", &url, &wt, branch),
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

    assert!(matches!(
        mirrors.push("p", &url, &wt, branch),
        Err(MirrorError::LeaseRejected(_))
    ));

    // Sync brings upstream commit into refs/forge/<branch>; second sync is a no-op.
    assert!(mirrors.sync("p", &url, &wt).unwrap() >= 1);
    assert_eq!(
        git(&wt, &["rev-parse", &format!("refs/forge/{branch}")]),
        upstream_tip
    );
    assert_eq!(mirrors.sync("p", &url, &wt).unwrap(), 0);

    // SSH protocol path & agent_user sudo path fail cleanly without host/sudo setup.
    let _ = mirrors
        .push("ssh-p", "ssh://127.0.0.1:1/repo.git", &wt, branch)
        .unwrap_err();
    let sudo_mirrors = Mirrors::new("git", root.join("mirrors"))
        .with_agent_user(Some("jidoka-no-such-user".to_owned()));
    let _ = sudo_mirrors.push("p", &url, &wt, branch).unwrap_err();

    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn mirror_publishes_the_sampled_commit_when_head_advances_during_bundling() {
    use std::os::unix::fs::PermissionsExt as _;

    let root =
        std::env::temp_dir().join(format!("jidoka-mirror-moving-head-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (upstream, url) = init_upstream(&root);
    let worktree = root.join("worktree");
    let branch = "jidoka/1";
    Mirrors::new("git", root.join("mirrors"))
        .bootstrap_clone("p", &url, &worktree, branch)
        .unwrap();
    git(&worktree, &["commit", "--allow-empty", "-m", "Sampled"]);
    let sampled = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["commit", "--allow-empty", "-m", "Later"]);
    let later = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["branch", "later", &later]);
    git(&worktree, &["reset", "--quiet", "--hard", &sampled]);

    let wrapper = root.join("git");
    std::fs::write(&wrapper, "#!/bin/sh\nif [ \"$1\" = -C ] && [ \"$3\" = bundle ]; then git -C \"$2\" reset --quiet --hard later || exit; fi\nexec git \"$@\"\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let pushed = Mirrors::new(wrapper, root.join("mirrors"))
        .push("p", &url, &worktree, branch)
        .unwrap();
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), later);
    assert_eq!(pushed, sampled);
    assert_eq!(
        git(&upstream, &["rev-parse", "refs/heads/jidoka/1"]),
        sampled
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
    mirrors.bootstrap_clone("p", &url, &wt, branch).unwrap();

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

    // push without a binding returns isError and records push_refused.
    let call_tool = |name: &str, args: Value| {
        mcp_call(
            &mcp_url,
            &bearer,
            "tools/call",
            json!({"name": name, "arguments": args}),
        )
    };
    let refused = call_tool("push", json!({})).await;
    assert_eq!(refused["result"]["isError"], json!(true));
    assert!(
        store
            .events_after(0, 50)
            .unwrap()
            .iter()
            .any(|e| e.kind == "push_refused")
    );
    for event in store.events_after(0, 50).unwrap() {
        jidoka_outpost_cli::events::to_wire(&event).unwrap();
    }

    // Bind the Worker, push an unchanged branch (empty bundle avoided), then commit, push, sync, and call done (auto-push!).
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
    let event = store
        .events_after(0, 50)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "agent_done")
        .unwrap();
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

    // Broken upstream triggers push_refused and sync_refused Events.
    let broken_git = Arc::new(WorkerGit::new(Arc::new(
        Mirrors::new("git", root.join("broken-mirrors")).with_max_bundle_bytes(8),
    )));
    broken_git.bind(
        worker,
        WorkerBinding {
            project: "broken".to_owned(),
            issue: "broken#3".to_owned(),
            url: "file:///nonexistent-jidoka-upstream".to_owned(),
            worktree: root.clone(),
            branch: "ji/feat/3-err".to_owned(),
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
    assert!(
        store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .any(|e| e.kind == "sync_refused")
    );
    err_task.abort();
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

    // Fake git emitting SSH host key verification failure records `forge_host_key_mismatch`.
    let fake_git = root.join("fake-git.sh");
    std::fs::write(
        &fake_git,
        "#!/bin/sh\necho 'Host key verification failed.' >&2\nexit 128\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let hk_git = Arc::new(WorkerGit::new(Arc::new(Mirrors::new(
        &fake_git,
        root.join("hk-mirrors"),
    ))));
    hk_git.bind(
        worker,
        WorkerBinding {
            project: "hk".to_owned(),
            issue: "hk#4".to_owned(),
            url: "ssh://git@example.com/o/r.git".to_owned(),
            worktree: root.clone(),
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
