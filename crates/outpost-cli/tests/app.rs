//! The Outpost's `run` as a process would run it, against a Factory served by the Factory's own `serve`.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::Parser as _;
use jidoka_factory_cli::app as factory;
use jidoka_factory_store::{Fleet as _, Key, Store as _, WorkerId};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_outpost_cli::app::{Cli, run_with};
use jidoka_outpost_cli::sync::terminal_name;
use jidoka_outpost_driver::Driver as _;
use jidoka_testkit::FakeDriver;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("jidoka-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

/// A TCP port nothing listens on: a UDP port that is free may be one a test in parallel has a TCP connection from.
fn free_tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The endpoint id of the Outpost whose database is at `db`, made there as the Outpost makes it.
fn id_of(db: &str) -> String {
    let vault = jidoka_secrets::Vault::new(Arc::new(
        jidoka_secrets::Seed::new(&[jidoka_secrets::Secret::new(SEED)]).unwrap(),
    ));
    let store = jidoka_outpost_store_sqlite::Sqlite::open(Path::new(db)).unwrap();
    jidoka_outpost_cli::identity::node_key(&store, &vault)
        .unwrap()
        .public()
        .to_string()
}

/// The Worker `w1` placed for the issue `i1` and the Role `developer` in the Factory's database, as the Factory does when a Course reaches a Step.
fn place(dir: &Dir, outpost: &str) {
    let key = Key {
        issue: "i1".to_owned(),
        role: "developer".to_owned(),
    };
    let store = Sqlite::open(Path::new(&dir.join("factory.db"))).unwrap();
    let worker = WorkerId("w1".to_owned());
    store.place(&key, worker.clone(), 1).unwrap();
    // Reserve the slot before sampling live machine pressure on a shared runner.
    store.set_hosts(outpost, &[("here".to_owned(), 1)]).unwrap();
    store.bind(&worker, outpost, "here").unwrap();
}

/// A Factory serving on loopback to `outpost_id`; the sender ends it.
struct Served {
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
    port: u16,
}

fn serve(dir: &Dir, outpost_id: &str) -> Served {
    register(dir, outpost_id);
    let port = free_port();
    let arguments = vec![
        "jidoka-factory".to_owned(),
        "--db".to_owned(),
        dir.join("factory.db"),
        "--secret-seed".to_owned(),
        SEED.to_owned(),
        "--bind".to_owned(),
        format!("127.0.0.1:{port}"),
    ];
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        factory::run(factory::Cli::parse_from(arguments), async {
            drop(stopped.await);
        })
        .await
        .unwrap();
    });
    Served { stop, task, port }
}

fn outpost_cli(dir: &Dir, factory_id: &str, port: u16, extra: &[&str]) -> Cli {
    jidoka_outpost_cli::app::set_helper(PathBuf::from(env!("CARGO_BIN_EXE_jidoka-outpost")))
        .unwrap();
    let mut arguments = vec![
        "jidoka-outpost".to_owned(),
        "run".to_owned(),
        "--db".to_owned(),
        dir.join("outpost.db"),
        "--secret-seed".to_owned(),
        SEED.to_owned(),
        "--factory".to_owned(),
        factory_id.to_owned(),
        "--factory-direct".to_owned(),
        format!("127.0.0.1:{port}"),
        "--work-dir".to_owned(),
        dir.join("work"),
        "--host".to_owned(),
        format!("here:1:{}", dir.0.display()),
        "--min-free-mb".to_owned(),
        "0".to_owned(),
        "--interval-ms".to_owned(),
        "1".to_owned(),
    ];
    arguments.extend(extra.iter().map(|argument| (*argument).to_owned()));
    arguments.extend(["--".to_owned(), "agent".to_owned(), "--go".to_owned()]);
    Cli::parse_from(arguments)
}

#[tokio::test]
async fn an_outpost_makes_one_pass_against_a_served_factory() {
    let dir = Dir::new("once");
    let factory_id = factory_id_of(&dir);
    let outpost_id = id_of(&dir.join("outpost.db"));
    place(&dir, &outpost_id);
    let served = serve(&dir, &outpost_id);

    let driver = Arc::new(FakeDriver::default());
    let given = Arc::clone(&driver);
    tokio::time::timeout(
        Duration::from_secs(30),
        run_with(
            outpost_cli(&dir, &factory_id, served.port, &["--once"]),
            std::future::pending(),
            move |_owner| given,
        ),
    )
    .await
    .expect("the pass finishes")
    .unwrap();
    assert_eq!(driver.started(), 1);
    let terminal: Vec<String> = driver
        .list()
        .unwrap()
        .into_iter()
        .map(|terminal| terminal.name)
        .collect();
    assert_eq!(
        terminal,
        [terminal_name(&jidoka_domain::command::WorkerId(
            "w1".into()
        ))]
    );
    let helper = driver
        .argv(&jidoka_outpost_driver::TerminalId("t1".into()))
        .unwrap();
    assert_eq!(helper[1], "agent-prepare");
    assert!(!Path::new(&helper[2]).join("launch.json").exists());

    served.stop.send(()).unwrap();
    served.task.await.unwrap();
}

struct RunningOutpost(std::process::Child);

impl Drop for RunningOutpost {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

#[tokio::test]
async fn a_running_outpost_exits_cleanly_on_interrupt() {
    use rustix::process::{Pid, Signal, kill_process};

    let dir = Dir::new("interrupt");
    let factory_id = factory_id_of(&dir);
    let outpost_id = id_of(&dir.join("outpost.db"));
    let served = serve(&dir, &outpost_id);
    let log = dir.0.join("stdout");
    // A late tick can win select! even twice before ctrl_c is polled. Inherit
    // SIG_IGN across exec so an early interrupt cannot kill the Outpost.
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", r#"trap '' INT; exec "$@""#, "outpost"])
        .arg(env!("CARGO_BIN_EXE_jidoka-outpost"))
        .args([
            "run",
            "--manager-only",
            "--db",
            &dir.join("outpost.db"),
            "--secret-seed",
            SEED,
            "--factory",
            &factory_id,
            "--factory-direct",
            &format!("127.0.0.1:{}", served.port),
            "--work-dir",
            &dir.join("work"),
            "--interval-ms",
            "100",
            "--",
            "true",
        ])
        .stdout(std::fs::File::create(&log).unwrap());
    let mut child = RunningOutpost(command.spawn().unwrap());

    let mut interrupted_after = 0;
    let status = tokio::time::timeout(Duration::from_secs(3), async {
        let mut poll = tokio::time::interval(Duration::from_millis(10));
        loop {
            poll.tick().await;
            if let Some(status) = child.0.try_wait().unwrap() {
                return status;
            }
            let passes = std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .filter(|line| line.contains("a pass") && !line.contains("a pass failed"))
                .count();
            // The second pass normally follows a pending tick. If an interrupt
            // was ignored, send another only when a further pass completes.
            if passes >= 2 && passes > interrupted_after {
                kill_process(Pid::from_child(&child.0), Signal::INT).unwrap();
                interrupted_after = passes;
            }
        }
    })
    .await
    .expect("Outpost did not complete two passes and exit on SIGINT");
    served.stop.send(()).unwrap();
    served.task.await.unwrap();
    assert!(
        interrupted_after >= 2 && status.success(),
        "{status}: {}",
        std::fs::read_to_string(log).unwrap()
    );
}

#[tokio::test]
async fn an_outpost_keeps_passing_until_it_is_stopped() {
    let dir = Dir::new("loop");
    let factory_id = factory_id_of(&dir);
    let outpost_id = id_of(&dir.join("outpost.db"));
    place(&dir, &outpost_id);
    let served = serve(&dir, &outpost_id);

    let driver = Arc::new(FakeDriver::default());
    let watched = Arc::clone(&driver);
    let given = Arc::clone(&driver);
    let stop_when_started = async move {
        while watched.started() == 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(
        Duration::from_secs(30),
        run_with(
            outpost_cli(&dir, &factory_id, served.port, &[]),
            stop_when_started,
            move |_owner| given,
        ),
    )
    .await
    .expect("the loop ends when it is stopped")
    .unwrap();
    assert_eq!(driver.started(), 1);

    served.stop.send(()).unwrap();
    served.task.await.unwrap();
}

#[tokio::test]
async fn a_failed_pass_is_an_error_for_one_pass_and_survived_in_the_loop() {
    let dir = Dir::new("failing");
    let factory_id = factory_id_of(&dir);
    // The Outpost is not registered: every call is refused.
    let served = serve(&dir, &id_of(&dir.join("someone.db")));

    let driver = Arc::new(FakeDriver::default());
    let given = Arc::clone(&driver);
    let once = tokio::time::timeout(
        Duration::from_secs(30),
        run_with(
            outpost_cli(&dir, &factory_id, served.port, &["--once"]),
            std::future::pending(),
            move |_owner| given,
        ),
    )
    .await
    .expect("the pass finishes");
    assert!(once.is_err());

    let given = Arc::clone(&driver);
    let survived = tokio::time::timeout(
        Duration::from_millis(500),
        run_with(
            outpost_cli(&dir, &factory_id, served.port, &[]),
            std::future::pending(),
            move |_owner| given,
        ),
    )
    .await;
    assert!(
        survived.is_err(),
        "the loop goes on: only the timeout ends it"
    );

    served.stop.send(()).unwrap();
    served.task.await.unwrap();
}

async fn prepare_terminal(
    dir: &Dir,
    terminal: &jidoka_outpost_driver::Terminal,
    helper: &[String],
    attempt: &Path,
) -> std::process::Child {
    use std::os::unix::fs::PermissionsExt as _;
    for (name, body) in [
        ("mise", "echo '[]'"),
        (
            "agent",
            "test \"$1\" = --go && test -s \"$JIDOKA_BEARER_FILE\"",
        ),
    ] {
        let path = dir.0.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let (program, args) = helper.split_first().unwrap();
    let child = std::process::Command::new(program)
        .args(args)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.0.display()))
        .current_dir(&terminal.cwd)
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if attempt.join("report.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        attempt.join("report.json").exists(),
        "no preparation receipt"
    );
    child
}

#[tokio::test]
async fn an_outpost_serves_its_mcp_endpoint_and_a_bad_address_stops_it() {
    let dir = Dir::new("mcp");
    let factory_id = factory_id_of(&dir);
    let outpost_id = id_of(&dir.join("outpost.db"));
    place(&dir, &outpost_id);
    let served = serve(&dir, &outpost_id);

    let driver = Arc::new(FakeDriver::default());
    let given = Arc::clone(&driver);
    tokio::time::timeout(
        Duration::from_secs(30),
        run_with(
            outpost_cli(
                &dir,
                &factory_id,
                served.port,
                &[
                    "--once",
                    "--mcp-bind",
                    &format!("127.0.0.1:{}", free_tcp_port()),
                    "--factory-origin",
                    "https://fac.example",
                ],
            ),
            std::future::pending(),
            move |_owner| given,
        ),
    )
    .await
    .expect("the pass finishes")
    .unwrap();
    assert_eq!(driver.started(), 1);
    let name = terminal_name(&jidoka_domain::command::WorkerId("w1".into()));
    let bearer = Path::new(&dir.join("work"))
        .join("agents")
        .join(format!("{name}.bearer"));
    assert!(!bearer.exists());
    let terminal = driver.list().unwrap().remove(0);
    let helper = driver.argv(&terminal.id).unwrap();
    let attempt = Path::new(&helper[2]);
    let mut child = prepare_terminal(&dir, &terminal, &helper, attempt).await;
    assert!(!bearer.exists());
    run_with(
        outpost_cli(
            &dir,
            &factory_id,
            served.port,
            &[
                "--once",
                "--mcp-bind",
                &format!("127.0.0.1:{}", free_tcp_port()),
                "--factory-origin",
                "https://fac.example",
            ],
        ),
        std::future::pending(),
        move |_owner| driver,
    )
    .await
    .unwrap();
    assert!(bearer.exists());
    assert!(child.wait().unwrap().success());
    let launch: serde_json::Value =
        serde_json::from_slice(&std::fs::read(attempt.join("launch.json")).unwrap()).unwrap();
    assert_eq!(launch["argv"], serde_json::json!(["agent", "--go"]));

    let bad = run_with(
        outpost_cli(
            &dir,
            &factory_id,
            served.port,
            &["--once", "--mcp-bind", "not an address"],
        ),
        std::future::pending(),
        |_owner| Arc::new(FakeDriver::default()),
    )
    .await;
    assert!(bad.unwrap_err().to_string().contains("the MCP address"));

    let unfixed = run_with(
        outpost_cli(
            &dir,
            &factory_id,
            served.port,
            &["--once", "--mcp-bind", "127.0.0.1:0"],
        ),
        std::future::pending(),
        |_owner| Arc::new(FakeDriver::default()),
    )
    .await;
    assert!(unfixed.unwrap_err().to_string().contains("fixed port"));

    served.stop.send(()).unwrap();
    served.task.await.unwrap();
}

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

/// The endpoint id the Factory over the database of `dir` is known by: its key is kept in that database, sealed under the seed.
fn factory_id_of(dir: &Dir) -> String {
    let store = Sqlite::open(Path::new(&dir.join("factory.db"))).unwrap();
    let vault = jidoka_secrets::Vault::new(Arc::new(
        jidoka_secrets::Seed::new(&[jidoka_secrets::Secret::new(SEED)]).unwrap(),
    ));
    jidoka_factory_cli::identity::node_key(&store, &vault)
        .unwrap()
        .public()
        .to_string()
}

/// A User registers the Outpost in the Factory's Directory, as they do in the UI: that is how the Factory knows whom to serve.
fn register(dir: &Dir, outpost_id: &str) {
    use jidoka_auth::Account;
    use jidoka_factory_store::People as _;

    let store = Sqlite::open(Path::new(&dir.join("factory.db"))).unwrap();
    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let root = Account {
        forge: "gitlab".to_owned(),
        id: "1".to_owned(),
        username: "root".to_owned(),
    };
    store
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let user = directory.forge_sign_in(&root, 1)?;
            directory.register_outpost(user, outpost_id)
        })
        .unwrap();
}
