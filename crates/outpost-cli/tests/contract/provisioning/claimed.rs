use std::os::unix::fs::{MetadataExt as _, chown};
use std::os::unix::process::CommandExt as _;
use std::process::Child;

use rustix::process::{Pid, Signal, WaitOptions, geteuid, kill_process, waitpid};
use wait_timeout::ChildExt as _;

use super::*;

const PROJECT_MISE: &str = r#"#!/bin/sh
set -eu
[ -z "${JIDOKA_BEARER_FILE-}${JIDOKA_MCP_URL-}${JIDOKA_WORKER-}${OUTPOST_SECRET-}" ]
version=$(sed -n 's/^compiler = "\(.*\)"/\1/p' mise.toml)
case "$1" in
 config) printf '[{"path":"%s/mise.toml","tools":["compiler"]}]' "$PWD" ;;
 install)
    if [ "$version" = 3.0.0 ]; then
        compiler > "$HOME/substitute"
        echo 'private installer diagnostic' >&2
        exit 1
    fi
    mkdir -p "$HOME/$version"
    printf '#!/bin/sh\nid -u > "$HOME/tool-user"\necho %s\n' "$version" > "$HOME/$version/compiler"
    chmod 700 "$HOME/$version/compiler"
    PATH="$HOME/$version:$PATH" ./postinstall ;;
 ls)
    installed=false
    if [ -x "$HOME/$version/compiler" ]; then installed=true; fi
    printf '{"compiler":[{"version":"%s","installed":%s}]}' "$version" "$installed" ;;
 exec) shift 2; export PATH="$HOME/$version:$PATH"; exec "$@" ;;
 hook-env) echo '. ./enter' ;;
 *) exit 1 ;;
esac
"#;

const PROGRAM: &str = r#"set -eu
[ -n "$JIDOKA_MCP_URL" ] && [ -s "$JIDOKA_BEARER_FILE" ] || exit 1
printf '%s %s\n' "$(compiler)" "$ACTIVATED" >> "$HOME/runs"
"#;

fn configure(tree: &Path, version: &str) {
    fs::write(
        tree.join("mise.toml"),
        format!(
            "[tools]\ncompiler = \"{version}\"\n[hooks]\npostinstall = './postinstall'\nenter = '. ./enter'\n"
        ),
    )
    .unwrap();
}

fn project(run: &HostRun, explicit: bool, resume: bool) -> Outpost<Link, Sqlite, FakeDriver> {
    let mut link = granting(|| {
        Ok(wire::Brief {
            kind: wire::AgentKind("codex".to_owned()),
            host: Some("here".to_owned()),
            ..forge_brief(&fresh_root(), None)
        })
    })
    .with_forge(&run.root);
    if resume {
        link = granting_next(link);
    }
    link.provisioning = Some(run.factory.clone());
    let work_dir = run.root.join("private");
    let mirrors = Arc::new(Mirrors::new("git", work_dir.join("mirrors")));
    let settings = Settings {
        work_dir,
        agent: if explicit {
            vec!["/bin/sh".to_owned(), "-c".to_owned(), PROGRAM.to_owned()]
        } else {
            vec![]
        },
        mcp: Some(Mcp {
            tokens: run.tokens.clone(),
            url: "http://127.0.0.1:1/mcp".to_owned(),
            tools: vec!["done".to_owned()],
        }),
        page: 10,
    };
    run.configure(Outpost::new(
        link,
        run.store.clone(),
        run.driver.clone(),
        settings,
    ))
    .with_worktrees(Worktrees::new("git"))
    .with_git(Arc::new(WorkerGit::new(mirrors)))
}

fn install_fixture(tree: &Path, uid: u32) {
    let home = tree.join("tools");
    fs::create_dir(&home).unwrap();
    executable(&home.join("mise"), PROJECT_MISE);
    executable(&home.join("compiler"), "#!/bin/sh\necho substitute\n");
    executable(
        &tree.join("postinstall"),
        r#"#!/bin/sh
set -eu
[ -z "${JIDOKA_BEARER_FILE-}${JIDOKA_MCP_URL-}${OUTPOST_SECRET-}" ]
id -u > "$HOME/hook-user"
compiler >> "$HOME/hooks"
"#,
    );
    fs::write(
        tree.join("enter"),
        "test -z \"${JIDOKA_BEARER_FILE-}${JIDOKA_MCP_URL-}\" || exit 1\nexport ACTIVATED=$(compiler)\n",
    )
    .unwrap();
    if uid != geteuid().as_raw() {
        for path in [
            home.join("mise"),
            home.join("compiler"),
            tree.join("postinstall"),
            home,
        ] {
            chown(path, Some(uid), None).unwrap();
        }
    }
}

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

impl Helper {
    fn start(run: &HostRun, terminal: &Terminal, dir: &Path, uid: u32) -> Self {
        let tree = &terminal.cwd;
        let home = tree.join("tools");
        let argv = run.driver.argv(&terminal.id).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"));
        if uid != geteuid().as_raw() {
            chown(dir, Some(uid), None).unwrap();
            let preparations = dir.parent().unwrap();
            for path in [
                preparations,
                preparations.parent().unwrap(),
                tree.parent().unwrap(),
            ] {
                chown(path, None, Some(uid)).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o710)).unwrap();
            }
            command.gid(uid).uid(uid);
        }
        Self(
            command
                .args(argv.iter().skip(1))
                .current_dir(tree)
                .env_clear()
                .env("HOME", &home)
                .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
                .env("OUTPOST_SECRET", "not-for-hooks")
                .spawn()
                .unwrap(),
        )
    }

    fn finish(&mut self, success: bool) {
        let status = self.0.wait_timeout(Duration::from_secs(3)).unwrap();
        let exit = status.expect("terminal helper did not exit");
        assert_eq!(exit.success(), success, "{exit}");
    }
}

async fn launch(
    run: &HostRun,
    outpost: &Outpost<Link, Sqlite, FakeDriver>,
    uid: u32,
    version: &str,
) -> PathBuf {
    let (terminal, dir) = run.helper();
    let tree = &terminal.cwd;
    let home = tree.join("tools");
    let mut helper = Helper::start(run, &terminal, &dir, uid);
    for _ in 0..400 {
        if dir.join("report.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let worker = WorkerId(
        terminal
            .labels
            .get("worker")
            .cloned()
            .expect("claimed Worker"),
    );
    let bearer = run
        .root
        .join("agents")
        .join(format!("{}.bearer", terminal.name));
    assert!(dir.join("report.json").exists());
    assert!(!bearer.exists() && !dir.join("launch.json").exists());
    assert!(!run.tokens.has(&worker));
    for name in ["hook-user", "tool-user"] {
        assert_eq!(fs::metadata(home.join(name)).unwrap().uid(), uid);
    }
    let hooks = fs::read_to_string(home.join("hooks")).unwrap();
    assert_eq!(hooks.lines().last(), Some(version));

    // The test Outpost writes as itself. Transfer just the two private Run files to
    // the terminal user before the helper can consume its single launch grant.
    let pid = Pid::from_child(&helper.0);
    if uid != geteuid().as_raw() {
        kill_process(pid, Signal::STOP).unwrap();
        assert!(waitpid(Some(pid), WaitOptions::UNTRACED).unwrap().is_some());
    }
    outpost.pass().await.unwrap();
    assert!(run.tokens.has(&worker));
    if uid != geteuid().as_raw() {
        chown(bearer, Some(uid), None).unwrap();
        chown(dir.join("launch.json"), Some(uid), None).unwrap();
        kill_process(pid, Signal::CONT).unwrap();
    }
    helper.finish(true);
    run.driver.close(&terminal.id).unwrap();
    assert_eq!(outpost.pass().await.unwrap().started, 1);
    assert_eq!(fs::read_to_string(home.join("hooks")).unwrap(), hooks);
    terminal.cwd
}

#[tokio::test]
async fn a_worktree_grant_is_restored_before_the_exec_receipt() {
    let run = HostRun::new("restore-grant");
    forge_with_branch(&run.root);
    let outpost = project(&run, true, false);
    outpost.pass().await.unwrap();
    run.report("ready");
    outpost.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    let permission = fs::read(dir.join("launch.json")).unwrap();
    let worker = WorkerId("w1".to_owned());
    run.tokens.revoke(&worker);
    let restart = project(&run, true, false);
    restart.pass().await.unwrap();
    assert!(run.tokens.has(&worker));
    assert_eq!(fs::read(dir.join("launch.json")).unwrap(), permission);
    assert_eq!(run.helper().0.id, terminal.id);
    assert_eq!(run.starts(), 0);
}
#[tokio::test]
async fn an_explicit_program_waits_for_the_agents_hooks_and_cannot_use_a_substitute() {
    let run = HostRun::new("explicit");
    forge_with_branch(&run.root);
    let uid = if geteuid().is_root() {
        65_534
    } else {
        geteuid().as_raw()
    };
    let outpost = project(&run, true, false);
    outpost.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    let tree = &terminal.cwd;
    install_fixture(tree, uid);
    configure(tree, "3.0.0");
    Helper::start(&run, &terminal, &dir, uid).finish(false);
    let home = tree.join("tools");
    assert_eq!(fs::metadata(home.join("substitute")).unwrap().uid(), uid);
    outpost.pass().await.unwrap();
    run.unstarted();
    assert!(!home.join("runs").exists());
    let events = run.store.events_after(0, 100).unwrap();
    let failed = events
        .iter()
        .filter(|e| e.kind == "provisioned")
        .map(|e| serde_json::from_str::<wire::Provisioned>(&e.body).unwrap())
        .find(|e| e.outcome == "install_failed")
        .unwrap();
    assert_eq!(failed.tool, "compiler");
    assert_eq!(failed.file.as_deref(), Some("mise.toml"));
    assert_eq!(failed.version, "3.0.0");
    assert_eq!(failed.attempt.as_ref(), terminal.labels.get("preparation"));
    assert!(failed.duration_ms >= 0);
    assert!(events.iter().all(|e| !e.body.contains("private installer")));
    assert!(
        run.factory
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|p| p.action != "authorize")
    );
    configure(tree, "1.0.0");
    let retry = project(&run, true, false);
    retry.pass().await.unwrap();
    assert_eq!(&launch(&run, &retry, uid, "1.0.0").await, tree);
    assert_eq!(
        fs::read_to_string(home.join("runs")).unwrap(),
        "1.0.0 1.0.0\n"
    );
    assert_eq!(run.starts(), 1);
}

#[tokio::test]
async fn a_resumed_session_uses_the_changed_tool_and_keeps_leftovers() {
    if std::env::var_os("JIDOKA_SESSION_FIXTURE").is_none() {
        let bin = HostRun::new("session-bin");
        executable(&bin.root.join("mise"), MISE);
        let codex = format!(
            r#"#!/bin/sh
if [ -z "${{JIDOKA_WORKER-}}" ]; then
{CODEX}
exit 0
fi
{PROGRAM}
case " $* " in
 *' resume --last '*) test "$(cat conversation)" = 'first turn'; echo resumed >> conversation ;;
 *) echo 'first turn' > conversation ;;
esac
"#
        );
        executable(&bin.root.join("verified"), &codex);
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provisioning::claimed::a_resumed_session_uses_the_changed_tool_and_keeps_leftovers",
                "--nocapture",
            ])
            .env("JIDOKA_SESSION_FIXTURE", &bin.root)
            .env(
                "PATH",
                format!("{}:{}", bin.root.display(), std::env::var("PATH").unwrap()),
            )
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let run = HostRun::new("session");
    forge_with_branch(&run.root);
    *run.factory.pins.lock().unwrap() = pin(1);
    for (resume, version) in [(false, "1.0.0"), (true, "2.0.0")] {
        let outpost = project(&run, false, resume);
        for _ in 0..200 {
            outpost.pass().await.unwrap();
            if !run.driver.list().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            run.driver.list().unwrap().len(),
            1,
            "resume={resume}, events: {:?}, preparations: {:?}",
            run.store.events_after(0, 50).unwrap(),
            run.factory.calls.lock().unwrap()
        );
        let tree = run.helper().0.cwd;
        if !resume {
            install_fixture(&tree, geteuid().as_raw());
            configure(&tree, version);
        }
        launch(&run, &outpost, geteuid().as_raw(), version).await;
        assert!(Worktrees::resumable(&tree));
        if resume {
            assert_eq!(
                fs::read_to_string(tree.join("conversation")).unwrap(),
                "first turn\nresumed\n"
            );
            assert_eq!(
                fs::read_to_string(tree.join("leftover")).unwrap(),
                "unfinished"
            );
            assert_eq!(
                fs::read_to_string(tree.join("tools/runs")).unwrap(),
                "1.0.0 1.0.0\n2.0.0 2.0.0\n"
            );
        } else {
            fs::write(tree.join("leftover"), "unfinished").unwrap();
            configure(&tree, "2.0.0");
        }
    }
    assert_eq!(run.starts(), 2);
}
