use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;
use std::time::Duration;

use jidoka_outpost_cli::clock;
use jidoka_outpost_cli::hosts::{DiskFree, Host};
use jidoka_outpost_cli::mcp::Tokens;
use jidoka_outpost_cli::sync::Mcp;
use jidoka_protocol::client::jidoka_link::prepare_worker;

use super::*;

#[path = "provisioning/claimed.rs"]
mod claimed;

pub(super) struct Factory {
    pub(super) pins: Mutex<wire::AgentPins>,
    pub(super) received: Mutex<Vec<wire::Event>>,
    on_authorize: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(super) on_supersede: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    deadline: i64,
    refused: Mutex<String>,
    lose: Mutex<String>,
    calls: Mutex<Vec<wire::Preparation>>,
}

impl Factory {
    pub(super) fn new() -> Self {
        Self {
            pins: Mutex::new(wire::AgentPins {
                revision: 1,
                pins: vec![],
            }),
            deadline: clock::now_ms() + 120_000,
            refused: Mutex::default(),
            lose: Mutex::default(),
            calls: Mutex::default(),
            received: Mutex::default(),
            on_authorize: Mutex::default(),
            on_supersede: Mutex::default(),
        }
    }

    pub(super) fn decide(
        &self,
        p: &wire::Preparation,
    ) -> Result<wire::PreparationDecision, prepare_worker::Error> {
        self.calls
            .lock()
            .map_err(|why| LinkError::Request(why.to_string()))?
            .push(p.clone());
        if p.action == "authorize"
            && let Some(finish) = self
                .on_authorize
                .lock()
                .map_err(|why| LinkError::Request(why.to_string()))?
                .take()
        {
            finish();
        }
        let mut lose = self
            .lose
            .lock()
            .map_err(|why| LinkError::Request(why.to_string()))?;
        if p.action == *lose {
            lose.clear();
            return Err(LinkError::Request("reply lost".to_owned()));
        }
        Ok(wire::PreparationDecision {
            allowed: p.action
                != *self
                    .refused
                    .lock()
                    .map_err(|why| LinkError::Request(why.to_string()))?,
            host: "here".to_owned(),
            deadline: self.deadline,
        })
    }
}

struct HostRun {
    root: PathBuf,
    driver: Arc<FakeDriver>,
    store: Arc<Sqlite>,
    factory: Arc<Factory>,
    tokens: Arc<Tokens>,
}

impl HostRun {
    fn new(name: &str) -> Self {
        let root = fresh_root().join(name);
        fs::create_dir_all(root.join("agents")).unwrap();
        Self {
            root,
            driver: Arc::new(FakeDriver::default()),
            store: Arc::new(Sqlite::memory().unwrap()),
            tokens: Arc::new(Tokens::default()),
            factory: Arc::new(Factory::new()),
        }
    }

    fn outpost(&self, program: bool) -> Outpost<Link, Sqlite, FakeDriver> {
        let mut link = granting(|| {
            Ok(wire::Brief {
                host: Some("here".to_owned()),
                ..brief_of("codex")
            })
        });
        link.provisioning = Some(self.factory.clone());
        let settings = Settings {
            work_dir: self.root.join("private"),
            agent: if program {
                vec!["/bin/true".to_owned()]
            } else {
                vec![]
            },
            mcp: Some(Mcp {
                tokens: self.tokens.clone(),
                url: "http://127.0.0.1:1/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
            page: 10,
        };
        self.configure(Outpost::new(
            link,
            self.store.clone(),
            self.driver.clone(),
            settings,
        ))
    }

    fn configure(
        &self,
        outpost: Outpost<Link, Sqlite, FakeDriver>,
    ) -> Outpost<Link, Sqlite, FakeDriver> {
        outpost
            .with_agent_state(None, self.root.join("agents"))
            .with_hosts(
                vec![Host {
                    name: "here".to_owned(),
                    slots: 1,
                    dir: self.root.clone(),
                }],
                Arc::new(DiskFree { least: 0 }),
            )
    }

    fn helper(&self) -> (Terminal, PathBuf) {
        let mut list = self.driver.list().unwrap();
        assert_eq!(list.len(), 1);
        let t = list.pop().unwrap();
        let argv = self.driver.argv(&t.id).unwrap();
        let [_, command, directory, _, _]: &[String; 5] = argv.as_slice().try_into().unwrap();
        assert_eq!(command, "agent-prepare");
        assert_eq!(
            self.driver.env(&t.id).unwrap().keys().collect::<Vec<_>>(),
            ["PATH"]
        );
        let dir = PathBuf::from(directory);
        (t, dir)
    }

    fn report(&self, phase: &str) {
        let (t, dir) = self.helper();
        let status = serde_json::json!({"phase":phase,"attempt":t.labels.get("preparation"),
            "duration_ms":123, "tools":[{"tool":"rust","version":"1.93.0","file":"mise.toml"}]});
        fs::write(dir.join("report.json"), status.to_string()).unwrap();
    }

    fn starts(&self) -> usize {
        self.store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "worker_started")
            .count()
    }

    fn unstarted(&self) {
        assert_eq!(self.starts(), 0);
        assert!(!self.tokens.has(&WorkerId("w1".to_owned())));
        assert_eq!(self.store.running().unwrap().len(), 0);
    }
}

impl Drop for HostRun {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.root));
    }
}

#[tokio::test]
async fn a_claim_is_not_a_run_and_lost_replies_resume_the_same_helper() {
    let run = HostRun::new("lost");
    "begin".clone_into(&mut run.factory.lose.lock().unwrap());
    assert!(matches!(
        run.outpost(true).pass().await,
        Err(Error::Link(_))
    ));
    assert_eq!(run.driver.list().unwrap().len(), 0);
    let outpost = run.outpost(true);
    outpost.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    for _ in 0..3 {
        assert_eq!(outpost.pass().await.unwrap().started, 0);
    }
    run.unstarted();
    let argv = run.driver.argv(&terminal.id).unwrap();
    executable(
        &run.root.join("mise"),
        "#!/bin/sh\ntest \"$*\" = 'config ls --json' || exit 1\necho '[]'\n",
    );
    let mut helper = Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"))
        .env("PATH", format!("{}:/usr/bin:/bin", run.root.display()))
        .current_dir(&terminal.cwd)
        .args(argv.iter().skip(1))
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if dir.join("report.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(dir.join("report.json").exists());
    run.unstarted();
    assert_eq!(outpost.pass().await.unwrap().started, 0);
    assert!(run.tokens.has(&WorkerId("w1".to_owned())));
    assert!(helper.wait().unwrap().success());
    "started".clone_into(&mut run.factory.lose.lock().unwrap());
    assert!(matches!(outpost.pass().await, Err(Error::Link(_))));
    assert_eq!(run.starts(), 1);
    assert_eq!(run.store.exited().unwrap().len(), 1);
    let restarted = run.outpost(true);
    assert_eq!(restarted.pass().await.unwrap().started, 1);
    assert_eq!(restarted.pass().await.unwrap().started, 0);
    assert_eq!(run.starts(), 1);
    assert_eq!(run.driver.list().unwrap().len(), 0);
    assert!(!dir.exists());
    assert_eq!(run.store.exited().unwrap().len(), 1);
    let calls = run.factory.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|c| c.action == "authorize").count(), 1);
    assert!(
        calls
            .iter()
            .all(|c| Some(&c.attempt) == terminal.labels.get("preparation"))
    );
}

#[tokio::test]
async fn a_failed_install_or_a_refused_claim_never_releases_credentials() {
    for phase in ["install_failed", "expired", "launch_expired", "ready"] {
        let run = HostRun::new(phase);
        let outpost = run.outpost(true);
        outpost.pass().await.unwrap();
        let (_, dir) = run.helper();
        "authorize".clone_into(&mut run.factory.refused.lock().unwrap());
        run.report(phase);
        outpost.pass().await.unwrap();
        run.unstarted();
        assert!(!dir.join("launch.json").exists());
        assert_eq!(run.driver.list().unwrap().len(), 0);
        let events = run.store.events_after(0, 50).unwrap();
        assert!(!events.iter().any(|e| e.kind == "worker_start_failed"));
        assert_eq!(
            events
                .iter()
                .any(|e| e.body.contains("install_failed") && e.body.contains("mise.toml")),
            phase == "install_failed"
        );
        assert_eq!(
            events
                .iter()
                .any(|e| e.kind == "provisioned" && e.body.contains("installed")),
            matches!(phase, "ready" | "launch_expired")
        );
        drop(outpost);
        run.factory.refused.lock().unwrap().clear();
        let restarted = run.outpost(true);
        restarted.pass().await.unwrap();
        assert_ne!(run.helper().1, dir);
        run.report("ready");
        restarted.pass().await.unwrap();
        run.report("started");
        assert_eq!(restarted.pass().await.unwrap().started, 1);
        assert_eq!(run.starts(), 1);
    }
}

#[tokio::test]
async fn a_failed_exec_reports_the_worker_failure_even_if_abandonment_must_retry() {
    let run = HostRun::new("exec-failure");
    let process = run.outpost(true);
    process.pass().await.unwrap();
    run.report("ready");
    process.pass().await.unwrap();
    run.report("launch_failed");
    "abandon".clone_into(&mut run.factory.lose.lock().unwrap());
    assert!(matches!(process.pass().await, Err(Error::Link(_))));
    process.pass().await.unwrap();
    run.unstarted();
    let events = run.store.events_after(0, 100).unwrap();
    let mut failures = events.iter().filter(|e| e.kind == "worker_start_failed");
    let failure = failures.next().unwrap();
    assert!(failure.body.contains(r#""worker":"w1""#));
    assert!(!failure.body.contains("mise.toml"));
    assert!(failures.next().is_none());
    assert!(
        run.factory
            .received
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e.body, wire::EventBody::WorkerStartFailed(_)))
    );
}

#[tokio::test]
async fn a_final_launch_failure_supersedes_ready_while_authorization_is_in_flight() {
    let run = HostRun::new("late-failure");
    let process = run.outpost(true);
    process.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    let lock = fs::File::open(&dir).unwrap();
    lock.lock().unwrap();
    run.report("ready");
    "authorize".clone_into(&mut run.factory.refused.lock().unwrap());
    *run.factory.on_authorize.lock().unwrap() = Some(Box::new(move || {
        let failed = serde_json::json!({"phase":"launch_failed", "attempt":terminal.labels.get("preparation"), "duration_ms":123, "tools":[]});
        fs::write(dir.join("report.json"), failed.to_string()).unwrap();
        drop(lock);
    }));
    process.pass().await.unwrap();
    run.unstarted();
    assert!(
        run.factory
            .received
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e.body, wire::EventBody::WorkerStartFailed(_)))
    );
}

#[tokio::test]
async fn supersession_racing_exec_confirms_the_final_receipt_instead_of_abandoning_it() {
    let run = HostRun::new("late-exec");
    let process = run.outpost(true);
    process.pass().await.unwrap();
    run.report("ready");
    process.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    let lock = fs::File::open(&dir).unwrap();
    lock.lock().unwrap();
    "started".clone_into(&mut run.factory.refused.lock().unwrap());
    *run.factory.on_supersede.lock().unwrap() = Some(Box::new(move || {
        let started = serde_json::json!({"phase":"started", "attempt":terminal.labels.get("preparation"), "duration_ms":123, "tools":[]});
        fs::write(dir.join("report.json"), started.to_string()).unwrap();
        drop(lock);
    }));
    for _ in 0..2 {
        process.pass().await.unwrap();
        assert_eq!(run.driver.started(), 1);
        assert!(!run.tokens.has(&WorkerId("w1".to_owned())));
        let calls = run.factory.calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|p| p.action == "started").count(), 1);
        assert!(!calls.iter().any(|p| p.action == "abandon"));
    }
}

#[tokio::test]
async fn a_disappeared_or_dead_helper_is_fenced_before_retry() {
    for phase in ["undispatched", "granted", "superseded"] {
        let run = HostRun::new(phase);
        let outpost = run.outpost(true);
        outpost.pass().await.unwrap();
        let (terminal, dir) = run.helper();
        match phase {
            "granted" => {
                run.report("ready");
                outpost.pass().await.unwrap();
                assert!(dir.join("launch.json").exists());
                run.driver
                    .exit(&terminal.id, jidoka_outpost_driver::Exit::Code(1));
            }
            "superseded" => {
                run.store
                    .reconcile(&[(1, WorkerId("w1".to_owned()))], 1)
                    .unwrap();
            }
            _ => run.driver.close(&terminal.id).unwrap(),
        }
        let restarted = run.outpost(true);
        restarted.pass().await.unwrap();
        assert!(!dir.exists());
        assert_eq!(run.driver.list().unwrap().len(), 0);
        run.unstarted();
        assert_eq!(run.store.exited().unwrap().len(), 0);
        if phase != "superseded" {
            run.outpost(true).pass().await.unwrap();
            assert_ne!(run.helper().1, dir);
        }
    }
}

#[tokio::test]
async fn a_refused_registration_leaves_no_terminal_and_allows_a_later_attempt() {
    let run = HostRun::new("no-slot");
    "begin".clone_into(&mut run.factory.refused.lock().unwrap());
    run.outpost(true).pass().await.unwrap();
    run.unstarted();
    assert_eq!(run.driver.started(), 0);
    run.factory.refused.lock().unwrap().clear();
    run.outpost(true).pass().await.unwrap();
    assert_eq!(run.driver.started(), 1);
    let calls = run.factory.calls.lock().unwrap();
    assert_ne!(
        calls.first().unwrap().attempt,
        calls.last().unwrap().attempt
    );
}

#[tokio::test]
async fn a_missing_terminal_does_not_end_a_run_that_still_holds_its_lock() {
    let run = HostRun::new("orphan");
    let outpost = run.outpost(true);
    outpost.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    let lock = fs::File::open(&dir).unwrap();
    lock.lock().unwrap();
    run.report("ready");
    outpost.pass().await.unwrap();
    run.report("started");
    outpost.pass().await.unwrap();
    run.driver.close(&terminal.id).unwrap();
    let worker = WorkerId("w1".to_owned());
    run.tokens.revoke(&worker);
    let restart = run.outpost(true);
    restart.pass().await.unwrap();
    assert!(run.tokens.has(&worker));
    assert_eq!(run.store.exited().unwrap().len(), 0);
    assert_eq!(run.driver.started(), 1);
    drop(lock);
    restart.pass().await.unwrap();
    assert!(run.store.exited().unwrap().contains(&worker));
    assert!(!run.tokens.has(&worker));
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_driver_exit_without_a_final_receipt_preserves_the_terminal_status() {
    use jidoka_outpost_driver::Exit;
    for (exit, status) in [
        (Exit::Code(42), "42"),
        (Exit::Signal("SIGTERM".to_owned()), r#""SIGTERM""#),
    ] {
        let run = HostRun::new("no-receipt");
        let outpost = run.outpost(true);
        outpost.pass().await.unwrap();
        let (terminal, dir) = run.helper();
        run.report("ready");
        outpost.pass().await.unwrap();
        run.report("started");
        outpost.pass().await.unwrap();
        run.driver.exit(&terminal.id, exit);
        outpost.pass().await.unwrap();
        let events = run.store.events_after(0, 100).unwrap();
        let mut exits = events.iter().filter(|e| e.kind == "worker_exited");
        assert!(
            exits
                .next()
                .unwrap()
                .body
                .contains(&format!(r#""status":{status}"#))
        );
        assert!(exits.next().is_none());
        assert!(!dir.exists());
    }
}

#[tokio::test]
async fn an_orphan_install_is_not_abandoned_until_its_lock_is_released() {
    let run = HostRun::new("busy-install");
    let process = run.outpost(true);
    process.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    let lock = fs::File::open(&dir).unwrap();
    lock.lock().unwrap();
    run.driver.close(&terminal.id).unwrap();
    process.pass().await.unwrap();
    assert!(dir.exists());
    assert_eq!(run.factory.calls.lock().unwrap().len(), 1);
    drop(lock);
    process.pass().await.unwrap();
    assert!(!dir.exists());
    run.unstarted();
}

#[tokio::test]
async fn a_corrupt_offline_receipt_can_be_repaired_without_reopening_the_terminal() {
    let run = HostRun::new("offline-receipt");
    let process = run.outpost(true);
    process.pass().await.unwrap();
    run.report("ready");
    process.pass().await.unwrap();
    let (_, dir) = run.helper();
    fs::write(dir.join("report.json"), "{").unwrap();
    let bad = run.root.join("private/pending-opens/bad.json");
    fs::write(&bad, "{").unwrap();
    assert!(matches!(process.pass().await, Err(Error::Driver(_))));
    assert_eq!(run.starts(), 0);
    run.report("started");
    assert!(matches!(process.pass().await, Err(Error::Driver(_))));
    assert_eq!(run.starts(), 1);
    fs::remove_file(bad).unwrap();
    process.pass().await.unwrap();
    assert_eq!(run.starts(), 1);
    assert_eq!(run.driver.started(), 1);
}

#[tokio::test]
async fn a_disappeared_terminal_with_an_exit_receipt_is_not_opened_again() {
    let run = HostRun::new("completed");
    let outpost = run.outpost(true);
    outpost.pass().await.unwrap();
    let (terminal, dir) = run.helper();
    run.report("ready");
    outpost.pass().await.unwrap();
    let report = serde_json::json!({"attempt":terminal.labels["preparation"], "phase":"exited", "exit":7, "tools":[], "duration_ms":0, "started_at":314, "exited_at":912});
    fs::write(dir.join("report.json"), report.to_string()).unwrap();
    run.driver.close(&terminal.id).unwrap();
    let restarted = run.outpost(true);
    restarted.pass().await.unwrap();
    restarted.pass().await.unwrap();
    assert_eq!(run.driver.started(), 1);
    assert_eq!(run.starts(), 1);
    let events = run.store.events_after(0, 100).unwrap();
    let started = events.iter().find(|e| e.kind == "worker_started").unwrap();
    let exited = events.iter().find(|e| e.kind == "worker_exited").unwrap();
    assert_eq!((started.at, exited.at), (314, 912));
    assert!(exited.body.contains("\"status\":7"));
    assert!(!dir.exists());
    assert!(
        run.store
            .exited()
            .unwrap()
            .contains(&WorkerId("w1".to_owned()))
    );
}

#[tokio::test]
async fn an_unreadable_journal_still_delivers_an_already_recorded_exit() {
    let run = HostRun::new("no-journal");
    let process = run.outpost(true);
    process.pass().await.unwrap();
    run.report("ready");
    process.pass().await.unwrap();
    run.report("exited");
    process.pass().await.unwrap();
    run.factory.received.lock().unwrap().clear();
    let journals = run.root.join("private/pending-opens");
    fs::rename(&journals, journals.with_extension("saved")).unwrap();
    fs::write(&journals, b"unreadable").unwrap();
    assert!(matches!(process.pass().await, Err(Error::Driver(_))));
    assert!(
        run.factory
            .received
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e.body, wire::EventBody::WorkerExited(_)))
    );
    assert_eq!(run.driver.started(), 1);
}

#[tokio::test]
async fn a_broken_journal_entry_does_not_hide_an_unrelated_run_exit() {
    let run = HostRun::new("broken-marker");
    let outpost = run.outpost(true);
    outpost.pass().await.unwrap();
    let (_, dir) = run.helper();
    run.report("ready");
    outpost.pass().await.unwrap();
    run.report("started");
    outpost.pass().await.unwrap();
    let journals = run.root.join("private/pending-opens");
    for extension in ["run", "json", "cleanup"] {
        fs::write(journals.join(format!("bad.{extension}")), "{").unwrap();
    }
    run.report("exited");
    assert!(matches!(outpost.pass().await, Err(Error::Driver(_))));
    assert_eq!(run.store.exited().unwrap().len(), 1);
    assert!(
        run.factory.received.lock().unwrap().iter().any(
            |e| matches!(&e.body, wire::EventBody::WorkerExited(exit) if exit.worker.0 == "w1")
        )
    );
    assert!(!dir.exists());
    assert_eq!(run.driver.started(), 1);
}

#[tokio::test]
async fn restart_restores_a_published_grant_and_a_lost_exit_never_relaunches() {
    for confirmed in [false, true] {
        let run = HostRun::new("lost-exit");
        let process = run.outpost(true);
        process.pass().await.unwrap();
        let (terminal, dir) = run.helper();
        run.report("ready");
        process.pass().await.unwrap();
        let worker = WorkerId("w1".to_owned());
        run.tokens.revoke(&worker);
        let restart = run.outpost(true);
        restart.pass().await.unwrap();
        assert_eq!(run.starts(), 0);
        assert!(run.tokens.has(&worker));
        run.report("started");
        if confirmed {
            let file = run
                .root
                .join("agents")
                .join(format!("{}.bearer", terminal.name));
            let bearer = fs::read(&file).unwrap();
            run.tokens.revoke(&worker);
            "started".clone_into(&mut run.factory.lose.lock().unwrap());
            assert!(matches!(restart.pass().await, Err(Error::Link(_))));
            assert!(run.tokens.has(&worker));
            assert_eq!(fs::read(file).unwrap(), bearer);
            restart.pass().await.unwrap();
            assert_eq!(run.starts(), 1);
        }
        run.driver.close(&terminal.id).unwrap();
        let after = run.outpost(true);
        after.pass().await.unwrap();
        after.pass().await.unwrap();
        assert_eq!(run.driver.started(), 1);
        assert_eq!(run.starts(), 1);
        assert!(run.store.exited().unwrap().contains(&worker));
        assert!(!dir.exists());
        assert!(!run.tokens.has(&worker));
    }
}

#[tokio::test]
async fn retries_report_a_single_installation_after_an_authorization_reply_is_lost() {
    let run = HostRun::new("lost-ready");
    let outpost = run.outpost(true);
    outpost.pass().await.unwrap();
    run.report("ready");
    "authorize".clone_into(&mut run.factory.lose.lock().unwrap());
    assert!(matches!(outpost.pass().await, Err(Error::Link(_))));
    run.unstarted();
    let restarted = run.outpost(true);
    restarted.pass().await.unwrap();
    let records = run.store.events_after(0, 100).unwrap();
    assert_eq!(
        records.iter().filter(|e| e.kind == "provisioned").count(),
        1
    );
    run.report("started");
    "started".clone_into(&mut run.factory.refused.lock().unwrap());
    restarted.pass().await.unwrap();
    assert_eq!(run.starts(), 1);
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

const MISE: &str = r#"#!/bin/sh
set -eu
bin=${0%/*}
version=$(sed -n 's/^"codex" = "\(.*\)"/\1/p' "$MISE_GLOBAL_CONFIG_FILE")
path=$MISE_DATA_DIR/installs/codex/$version
case "$*" in
    'lock --global --check '*) test -e "$MISE_CONFIG_DIR/mise.lock" ;;
    'lock --global '*) printf '[[tools.codex]]\nversion = "%s"\n' "$version" > "$MISE_CONFIG_DIR/mise.lock" ;;
    'install --locked') mkdir -p "$path"; cp "$bin/verified" "$path/codex" ;;
    'which --tool '*) echo "$path/codex" ;;
    *) exit 1 ;;
esac
"#;
const CODEX: &str = r#"#!/bin/sh
case "$*" in
 --version) echo "codex-cli $(basename "$(dirname "$0")")" ;;
 --help) echo '-m --model -c --config --sandbox --ask-for-approval --dangerously-bypass-approvals-and-sandbox' ;;
 'resume --help') echo --last ;;
 *) exit 1 ;;
esac
"#;

#[tokio::test]
async fn changed_pins_fence_pending_installs_and_dirty_reviews() {
    // Give only the subprocess a fixture mise and a conflicting codex. No process-wide PATH mutation.
    if std::env::var_os("JIDOKA_FIXTURE_PATH").is_none() {
        let run = HostRun::new("bin");
        executable(&run.root.join("mise"), MISE);
        executable(&run.root.join("verified"), CODEX);
        executable(&run.root.join("codex"), "#!/bin/sh\nexit 1\n");
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provisioning::changed_pins_fence_pending_installs_and_dirty_reviews",
                "--nocapture",
            ])
            .env("JIDOKA_FIXTURE_PATH", &run.root)
            .env(
                "PATH",
                format!("{}:{}", run.root.display(), std::env::var("PATH").unwrap()),
            )
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    exercise_failed_pin().await;
    for scenario in ["clean", "dirty", "moved", "changed", "clash", "invalid"] {
        exercise_pins(scenario).await;
    }
}

fn pin(revision: i64) -> wire::AgentPins {
    wire::AgentPins {
        revision,
        pins: vec![wire::AgentPin {
            agent: "codex".to_owned(),
            tool: "codex".to_owned(),
            version: format!("1.2.{revision}"),
        }],
    }
}

async fn exercise_failed_pin() {
    let run = HostRun::new("failed-pin");
    let outpost = run.outpost(false);
    let mut invalid = pin(1);
    "other".clone_into(&mut invalid.pins.first_mut().unwrap().tool);
    *run.factory.pins.lock().unwrap() = invalid;
    for _ in 0..100 {
        outpost.pass().await.unwrap();
        if run
            .store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .any(|e| e.kind == "provisioned")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    outpost.pass().await.unwrap();
    let events = run.store.events_after(0, 100).unwrap();
    let mut outcomes = events.iter().filter(|e| e.kind == "provisioned");
    assert!(outcomes.next().unwrap().body.contains("install_failed"));
    assert!(outcomes.next().is_none());
    assert_eq!(run.driver.started(), 0);
}

fn publish_review(run: &HostRun) {
    forge_with_branch(&run.root);
    let seed = run.root.join("seed");
    fs::write(seed.join("reviewed.txt"), "published").unwrap();
    git(&seed, &["add", "reviewed.txt"]);
    git(&seed, &["commit", "-qm", "review"]);
    git(&seed, &["push", "-q", "origin", "HEAD:jidoka/1"]);
}

fn review_project(run: &HostRun) -> Outpost<Link, Sqlite, FakeDriver> {
    let mut link = granting(|| {
        Ok(wire::Brief {
            kind: wire::AgentKind("codex".to_owned()),
            host: Some("here".to_owned()),
            ..review_brief(&fresh_root())
        })
    })
    .with_forge(&run.root);
    link.provisioning = Some(run.factory.clone());
    run.configure(worktree_process(
        &run.root,
        &run.driver,
        run.store.clone(),
        link,
    ))
}

async fn retry_moved_review(run: &HostRun, tree: &std::path::Path) {
    assert!(!Worktrees::resumable(tree));
    let before = git(tree, &["rev-parse", "HEAD"]);
    let retry = review_project(run);
    let error = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Err(error) = retry.pass().await {
                break error;
            }
            assert_eq!(run.driver.started(), 1);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the changed review checkout was not refused");
    assert!(
        matches!(&error, Error::Driver(why) if why.contains("pinned commit")),
        "{error}"
    );
    assert_eq!(git(tree, &["rev-parse", "HEAD"]), before);
    assert_eq!(run.driver.started(), 1);
}

async fn exercise_pins(scenario: &str) {
    let run = HostRun::new(scenario);
    let disabled = run.root.join("disabled");
    if scenario == "invalid" {
        let bin = PathBuf::from(std::env::var_os("JIDOKA_FIXTURE_PATH").unwrap());
        let probe = format!(
            "#!/bin/sh\ntest ! -f '{}' || exit 1\n{CODEX}",
            disabled.display()
        );
        executable(&bin.join("verified"), &probe);
    }
    publish_review(&run);
    let outpost = review_project(&run);
    outpost.pass().await.unwrap();
    assert_eq!(run.driver.list().unwrap().len(), 0);
    *run.factory.pins.lock().unwrap() = pin(2);
    outpost.pass().await.unwrap();
    *run.factory.pins.lock().unwrap() = pin(3);
    for _ in 0..100 {
        outpost.pass().await.unwrap();
        if !run.driver.list().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (terminal, dir) = run.helper();
    assert_eq!(
        run.factory.calls.lock().unwrap().first().unwrap().revision,
        3
    );
    let tree = &terminal.cwd;
    match scenario {
        "dirty" => fs::write(tree.join("reviewed.txt"), "local change").unwrap(),
        "moved" => {
            git(tree, &["checkout", "--detach", "HEAD~1"]);
        }
        "changed" => *run.factory.pins.lock().unwrap() = pin(4),
        "invalid" => fs::write(&disabled, b"").unwrap(),
        _ => (),
    }
    if scenario == "clash" {
        let home = run.root.join("project-codex");
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join("config.toml"),
            "[mcp_servers.jidoka]\nenabled = false\n",
        )
        .unwrap();
        let ready = serde_json::json!({"attempt":terminal.labels.get("preparation"), "phase":"ready", "tools":[], "duration_ms":0, "codex_home":home});
        fs::write(dir.join("report.json"), ready.to_string()).unwrap();
    } else {
        run.report("ready");
    }
    outpost.pass().await.unwrap();
    let permission = dir.join("launch.json");
    if scenario == "clean" {
        let data: serde_json::Value =
            serde_json::from_slice(&fs::read(permission).unwrap()).unwrap();
        let binary = data.pointer("/argv/0").unwrap().as_str().unwrap();
        assert!(Path::new(binary).is_absolute() && binary.ends_with("/installs/codex/1.2.3/codex"));
        run.report("started");
        assert_eq!(outpost.pass().await.unwrap().started, 1);
        *run.factory.pins.lock().unwrap() = pin(4);
        outpost.pass().await.unwrap();
        assert_eq!(run.helper().0.id, terminal.id);
    } else {
        assert!(!permission.exists());
        run.unstarted();
        if scenario == "invalid" {
            assert!(
                run.store
                    .events_after(0, 100)
                    .unwrap()
                    .iter()
                    .any(|e| e.kind == "provisioned" && e.body.contains("cli_failed"))
            );
        }
        if scenario == "moved" {
            retry_moved_review(&run, tree).await;
        }
        if scenario == "dirty" {
            assert_eq!(
                fs::read_to_string(tree.join("reviewed.txt")).unwrap(),
                "local change"
            );
        }
    }
}
