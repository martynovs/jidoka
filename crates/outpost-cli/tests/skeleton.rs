//! The walking skeleton: a Factory and an Outpost, each with its own SQLite store, over an iroh link on loopback, running the Command
//! lifecycle: a Command is recorded, claimed, applied, and its Events come back by cursor.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use jidoka_factory_cli::drive::Driver as FactoryDriver;
use jidoka_factory_cli::layers::NoFiles;
use jidoka_factory_cli::outposts::Outposts;
use jidoka_factory_cli::service::serve_with;
use jidoka_factory_store::{Fleet as _, Issue, Key, Store};
use jidoka_factory_store_sqlite::Sqlite as FactoryDb;
use jidoka_outpost_cli::hosts::{Host, Probe};
use jidoka_outpost_cli::sync::{Error, Outpost, Report, Settings, Token, terminal_name};
use jidoka_outpost_driver::{Driver, Exit};
use jidoka_outpost_store::{OutpostStore, WorkerId};
use jidoka_outpost_store_sqlite::Sqlite as OutpostDb;
use jidoka_protocol::irpc::jidoka_link::{Protocol, Remote};
use jidoka_testkit::FakeDriver;
use jidoka_transport::{ALPN, Config, Endpoint, bind, client};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct World {
    factory: Arc<FactoryDb>,
    factory_endpoint: Endpoint,
    outpost_store: Arc<OutpostDb>,
    driver: Arc<FakeDriver>,
    outpost_endpoint: Endpoint,
    work: PathBuf,
}

fn config() -> Config {
    Config {
        alpn: ALPN.to_vec(),
        bind: Some("127.0.0.1:0".to_owned()),
        ..Config::default()
    }
}

fn key_of(issue: &str) -> Key {
    Key {
        issue: issue.to_owned(),
        role: "developer".to_owned(),
    }
}

fn key() -> Key {
    Key {
        issue: "i1".to_owned(),
        role: "developer".to_owned(),
    }
}

fn worker(name: &str) -> jidoka_factory_store::WorkerId {
    jidoka_factory_store::WorkerId(name.to_owned())
}

/// A Factory serving `registered`, and the Outpost's side of the world.
async fn world(register_outpost: bool) -> World {
    let factory = Arc::new(FactoryDb::memory().unwrap());
    let factory_endpoint = bind(config()).await.unwrap();
    let outpost_endpoint = bind(config()).await.unwrap();
    let registered = if register_outpost {
        Outposts::fixed([outpost_endpoint.id().to_string()])
    } else {
        Outposts::default()
    };
    tokio::spawn(serve_with(
        factory_endpoint.clone(),
        Arc::clone(&factory),
        registered,
        Arc::new(NoFiles),
    ));
    World {
        factory,
        factory_endpoint,
        outpost_store: Arc::new(OutpostDb::memory().unwrap()),
        driver: Arc::new(FakeDriver::default()),
        outpost_endpoint,
        work: std::env::temp_dir().join(format!(
            "jidoka-skeleton-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )),
    }
}

impl World {
    /// An Outpost process: it starts with nothing in memory and shares the store and the driver, as a restart does.
    fn outpost(&self) -> Outpost<Remote, OutpostDb, FakeDriver> {
        let link = Remote(client::<Protocol>(
            self.outpost_endpoint.clone(),
            self.factory_endpoint.addr(),
            ALPN,
        ));
        Outpost::new(
            link,
            Arc::clone(&self.outpost_store),
            Arc::clone(&self.driver),
            Settings {
                agent: vec!["agent".to_owned()],
                work_dir: self.work.clone(),
                page: 2,
                mcp: None,
            },
        )
    }

    fn factory_kinds(&self) -> Vec<String> {
        self.factory
            .events(0, 100)
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    fn outpost_kinds(&self) -> Vec<String> {
        self.factory
            .outpost_events(&self.outpost_endpoint.id().to_string(), 0, 100)
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    fn factory_driver(&self) -> FactoryDriver<FactoryDb> {
        FactoryDriver::new(
            Arc::clone(&self.factory),
            vec![self.outpost_endpoint.id().to_string()],
        )
    }

    fn place_triage(&self, number: u64, name: &str) {
        self.factory
            .adopt_issue(
                &Issue {
                    project: "p".to_owned(),
                    number,
                    title: "Work".to_owned(),
                },
                "triage",
                worker(name),
                1,
            )
            .unwrap();
    }

    fn terminals(&self) -> Vec<String> {
        self.driver
            .list()
            .unwrap()
            .into_iter()
            .map(|terminal| terminal.name)
            .collect()
    }
}

async fn pass(outpost: &Outpost<Remote, OutpostDb, FakeDriver>) -> Result<Report, Error> {
    tokio::time::timeout(Duration::from_secs(20), outpost.pass())
        .await
        .expect("a pass finishes")
}

#[tokio::test]
async fn a_command_is_claimed_applied_and_its_events_come_back_by_cursor() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();

    let report = pass(&outpost).await.unwrap();
    assert_eq!(
        report,
        Report {
            read: 1,
            started: 1,
            refused: 0,
            stopped: 0,
            held: 1,
            restart_requested: false,
        }
    );
    assert_eq!(
        world.terminals(),
        [terminal_name(&jidoka_domain::command::WorkerId(
            "w1".into()
        ))]
    );
    assert_eq!(world.outpost_kinds(), ["worker_started"]);
    assert_eq!(world.factory_kinds(), ["worker_placed", "claim_granted"]);

    let quiet = pass(&outpost).await.unwrap();
    assert_eq!(
        (quiet.read, quiet.started, quiet.stopped, quiet.held),
        (0, 0, 0, 1)
    );
}

#[tokio::test]
async fn a_replacement_stops_the_superseded_agent_and_starts_its_own() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&outpost).await.unwrap();

    world.factory.supersede(&key(), worker("w2"), 2).unwrap();
    let report = pass(&outpost).await.unwrap();
    assert_eq!((report.read, report.started, report.stopped), (1, 1, 1));
    assert_eq!(
        world.terminals(),
        [terminal_name(&jidoka_domain::command::WorkerId(
            "w2".into()
        ))],
        "the old Agent is stopped"
    );
    assert_eq!(
        world.outpost_store.agents().unwrap(),
        BTreeSet::from([WorkerId("w2".to_owned())])
    );
    assert_eq!(
        world.outpost_kinds(),
        ["worker_started", "worker_stopped", "worker_started"]
    );
    assert_eq!(report.held, 3);
}

#[tokio::test]
async fn a_voided_command_is_refused_and_starts_nothing() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    world.factory.supersede(&key(), worker("w2"), 2).unwrap();

    let report = pass(&outpost).await.unwrap();
    assert_eq!((report.read, report.started, report.refused), (2, 1, 1));
    assert_eq!(world.driver.started(), 1);
    assert_eq!(
        world.terminals(),
        [terminal_name(&jidoka_domain::command::WorkerId(
            "w2".into()
        ))]
    );
    assert!(world.factory_kinds().contains(&"claim_refused".to_owned()));

    let again = pass(&outpost).await.unwrap();
    assert_eq!(again.refused, 0, "a refused claim is not asked for again");
}

#[tokio::test]
async fn a_restarted_outpost_starts_nothing_twice_and_reopens_a_lost_terminal() {
    let world = world(true).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&world.outpost()).await.unwrap();
    assert_eq!(world.driver.started(), 1);

    let restarted = world.outpost();
    let report = pass(&restarted).await.unwrap();
    assert_eq!((report.started, report.read), (0, 0));
    assert_eq!(world.driver.started(), 1);

    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.close(&terminal).unwrap();
    pass(&restarted).await.unwrap();
    assert_eq!(
        world.terminals(),
        [terminal_name(&jidoka_domain::command::WorkerId(
            "w1".into()
        ))],
        "the Agent is back in a terminal of its own"
    );
    assert_eq!(
        world.outpost_kinds(),
        ["worker_started"],
        "and nothing is recorded twice"
    );
}

#[tokio::test]
async fn an_agent_that_exits_is_reported() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&outpost).await.unwrap();

    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.exit(&terminal, Exit::Code(2));
    let report = pass(&outpost).await.unwrap();
    assert_eq!(report.held, 2);
    let events = world
        .factory
        .outpost_events(&world.outpost_endpoint.id().to_string(), 1, 10)
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "worker_exited");
    assert!(
        events[0].body.contains("\"status\":2"),
        "{}",
        events[0].body
    );
}

#[tokio::test]
async fn an_outpost_that_is_not_registered_gets_nothing() {
    let world = world(false).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    let outcome = pass(&world.outpost()).await;
    assert!(matches!(outcome, Err(Error::Link(_))), "{outcome:?}");
    assert_eq!(world.driver.started(), 0);
}

#[tokio::test]
async fn each_worker_gets_a_directory_of_its_own() {
    let world = world(true).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&world.outpost()).await.unwrap();
    let directory = world
        .work
        .join(terminal_name(&jidoka_domain::command::WorkerId(
            "w1".into(),
        )));
    assert!(
        directory.is_dir(),
        "{} is where the Agent runs",
        directory.display()
    );
    assert_eq!(world.driver.list().unwrap()[0].cwd, directory);
    drop(std::fs::remove_dir_all(&world.work));
}

fn name(worker: &str) -> String {
    terminal_name(&jidoka_domain::command::WorkerId(worker.to_owned()))
}

/// A driver whose first close fails, as a driver that is briefly down does.
struct Flaky {
    inner: Arc<FakeDriver>,
    fail_next_close: std::sync::atomic::AtomicBool,
    /// A terminal that never closes.
    stuck: std::sync::Mutex<Option<jidoka_outpost_driver::TerminalId>>,
}

impl Driver for Flaky {
    fn probe(&self) -> Result<jidoka_outpost_driver::Probe, jidoka_outpost_driver::Error> {
        self.inner.probe()
    }
    fn open(
        &self,
        open: &jidoka_outpost_driver::Open,
    ) -> Result<jidoka_outpost_driver::TerminalId, jidoka_outpost_driver::Error> {
        self.inner.open(open)
    }
    fn list(&self) -> Result<Vec<jidoka_outpost_driver::Terminal>, jidoka_outpost_driver::Error> {
        self.inner.list()
    }
    fn send(
        &self,
        terminal: &jidoka_outpost_driver::TerminalId,
        input: &jidoka_outpost_driver::Input,
    ) -> Result<(), jidoka_outpost_driver::Error> {
        self.inner.send(terminal, input)
    }
    fn read(
        &self,
        terminal: &jidoka_outpost_driver::TerminalId,
        lines: usize,
    ) -> Result<String, jidoka_outpost_driver::Error> {
        self.inner.read(terminal, lines)
    }
    fn observe(
        &self,
        after: u64,
    ) -> Result<Vec<jidoka_outpost_driver::Observation>, jidoka_outpost_driver::Error> {
        self.inner.observe(after)
    }
    fn close(
        &self,
        terminal: &jidoka_outpost_driver::TerminalId,
    ) -> Result<(), jidoka_outpost_driver::Error> {
        if self.fail_next_close.swap(false, Ordering::Relaxed) {
            return Err(jidoka_outpost_driver::Error::Driver(
                "the driver is down".to_owned(),
            ));
        }
        if self
            .stuck
            .lock()
            .is_ok_and(|stuck| stuck.as_ref() == Some(terminal))
        {
            return Err(jidoka_outpost_driver::Error::Driver(
                "the terminal will not close".to_owned(),
            ));
        }
        self.inner.close(terminal)
    }
}

#[tokio::test]
async fn a_superseded_agent_whose_stop_failed_is_stopped_by_a_later_pass() {
    let world = world(true).await;
    let flaky = Arc::new(Flaky {
        inner: Arc::clone(&world.driver),
        fail_next_close: std::sync::atomic::AtomicBool::new(false),
        stuck: std::sync::Mutex::new(None),
    });
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&flaky),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 2,
            mcp: None,
        },
    );
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();
    world.factory.supersede(&key(), worker("w2"), 2).unwrap();

    flaky.fail_next_close.store(true, Ordering::Relaxed);
    assert!(matches!(outpost.pass().await, Err(Error::Driver(_))));
    let both: BTreeSet<String> = world.terminals().into_iter().collect();
    assert_eq!(
        both,
        BTreeSet::from([name("w1"), name("w2")]),
        "the old Agent still runs, and the new one started anyway"
    );
    let later = outpost.pass().await.unwrap();
    assert_eq!(later.stopped, 1);
    assert_eq!(world.terminals(), [name("w2")]);
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_ending_is_reported_once_however_often_the_outpost_restarts() {
    let world = world(true).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&world.outpost()).await.unwrap();
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.exit(&terminal, Exit::Code(2));
    for _ in 0..3 {
        pass(&world.outpost()).await.unwrap();
    }
    let kinds = world.outpost_kinds();
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| kind.as_str() == "worker_exited")
            .count(),
        1,
        "{kinds:?}"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn workers_whose_ids_look_alike_have_terminals_of_their_own() {
    let world = world(true).await;
    let long = "a".repeat(40);
    let alike = format!("{}b", "a".repeat(39));
    for (issue, id) in [
        ("i1", "Worker.1"),
        ("i2", "worker-1"),
        ("i3", long.as_str()),
        ("i4", alike.as_str()),
        ("i5", "w-1"),
    ] {
        world.factory.place(&key_for(issue), worker(id), 1).unwrap();
    }
    let report = pass(&world.outpost()).await.unwrap();
    assert_eq!(report.started, 5);
    let names = world.terminals();
    assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), 5, "{names:?}");
    assert!(names.iter().all(|name| name.len() <= 32), "{names:?}");

    // One of them exits: the Event names that Worker as it is, not as its terminal was named.
    let terminals = world.driver.list().unwrap();
    let wanted = terminals
        .iter()
        .find(|terminal| terminal.labels.get("worker").map(String::as_str) == Some("w-1"))
        .unwrap();
    world.driver.exit(&wanted.id, Exit::Code(1));
    pass(&world.outpost()).await.unwrap();
    let exited: Vec<String> = world
        .factory
        .outpost_events(&world.outpost_endpoint.id().to_string(), 0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "worker_exited")
        .map(|event| event.body)
        .collect();
    assert_eq!(exited.len(), 1);
    assert!(exited[0].contains("\"worker\":\"w-1\""), "{}", exited[0]);

    // Replacing one stops that Worker's Agent and no other.
    world
        .factory
        .supersede(&key_for("i2"), worker("w9"), 2)
        .unwrap();
    pass(&world.outpost()).await.unwrap();
    let remaining: BTreeSet<String> = world
        .driver
        .list()
        .unwrap()
        .into_iter()
        .filter_map(|terminal| terminal.labels.get("worker").cloned())
        .collect();
    assert_eq!(
        remaining,
        BTreeSet::from([
            "Worker.1".to_owned(),
            long,
            alike,
            "w-1".to_owned(),
            "w9".to_owned()
        ])
    );
    drop(std::fs::remove_dir_all(&world.work));
}

fn key_for(issue: &str) -> Key {
    key_of(issue)
}

#[tokio::test]
async fn a_worker_superseded_while_its_terminal_was_lost_is_not_reopened() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.close(&terminal).unwrap();
    world.factory.supersede(&key(), worker("w2"), 2).unwrap();

    outpost.pass().await.unwrap();
    assert_eq!(world.terminals(), [name("w2")]);
    assert_eq!(
        world.driver.started(),
        2,
        "w1 was started once and w2 once: a stale Agent is never reopened"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

/// A driver that cannot open the terminal of one Worker.
struct Picky {
    inner: Arc<FakeDriver>,
    bad: &'static str,
}

impl Driver for Picky {
    fn probe(&self) -> Result<jidoka_outpost_driver::Probe, jidoka_outpost_driver::Error> {
        self.inner.probe()
    }
    fn open(
        &self,
        open: &jidoka_outpost_driver::Open,
    ) -> Result<jidoka_outpost_driver::TerminalId, jidoka_outpost_driver::Error> {
        if open.labels.get("worker").map(String::as_str) == Some(self.bad) {
            return Err(jidoka_outpost_driver::Error::Driver(
                "name in use".to_owned(),
            ));
        }
        self.inner.open(open)
    }
    fn list(&self) -> Result<Vec<jidoka_outpost_driver::Terminal>, jidoka_outpost_driver::Error> {
        self.inner.list()
    }
    fn send(
        &self,
        terminal: &jidoka_outpost_driver::TerminalId,
        input: &jidoka_outpost_driver::Input,
    ) -> Result<(), jidoka_outpost_driver::Error> {
        self.inner.send(terminal, input)
    }
    fn read(
        &self,
        terminal: &jidoka_outpost_driver::TerminalId,
        lines: usize,
    ) -> Result<String, jidoka_outpost_driver::Error> {
        self.inner.read(terminal, lines)
    }
    fn observe(
        &self,
        after: u64,
    ) -> Result<Vec<jidoka_outpost_driver::Observation>, jidoka_outpost_driver::Error> {
        self.inner.observe(after)
    }
    fn close(
        &self,
        terminal: &jidoka_outpost_driver::TerminalId,
    ) -> Result<(), jidoka_outpost_driver::Error> {
        self.inner.close(terminal)
    }
}

#[tokio::test]
async fn a_terminal_that_will_not_open_does_not_stop_the_other_workers_or_the_events() {
    let world = world(true).await;
    let picky = Arc::new(Picky {
        inner: Arc::clone(&world.driver),
        bad: "bad",
    });
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&picky),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 2,
            mcp: None,
        },
    );
    world
        .factory
        .place(&key_of("i1"), worker("bad"), 1)
        .unwrap();
    world
        .factory
        .place(&key_of("i2"), worker("good"), 2)
        .unwrap();

    for _ in 0..3 {
        let outcome = outpost.pass().await;
        assert!(
            matches!(outcome, Err(Error::Driver(_))),
            "the failure is reported: {outcome:?}"
        );
        assert_eq!(world.terminals(), [name("good")], "the other Worker runs");
        assert_eq!(
            world
                .factory
                .held(&world.outpost_endpoint.id().to_string())
                .unwrap(),
            3,
            "and the Events of both starts reach the Factory, and that the one could not be opened, told once"
        );
    }
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn a_reopened_agent_is_told_its_issue_and_role_and_a_finished_one_is_not_reopened() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();
    let first = world.driver.list().unwrap().remove(0);
    assert_eq!(first.labels.get("command").map(String::as_str), Some("1"));

    // The terminal is lost while the Agent runs: it comes back as it was started.
    world.driver.close(&first.id).unwrap();
    outpost.pass().await.unwrap();
    let again = world.driver.list().unwrap().remove(0);
    assert_eq!(
        again.labels, first.labels,
        "the issue, the Role and the Command are as at the start"
    );
    assert_eq!(world.driver.argv(&again.id), Some(vec!["agent".to_owned()]));

    // The Agent ends and its terminal is removed: it is over, and is not started again.
    world.driver.exit(&again.id, Exit::Code(0));
    outpost.pass().await.unwrap();
    world.driver.close(&again.id).unwrap();
    outpost.pass().await.unwrap();
    outpost.pass().await.unwrap();
    assert_eq!(world.terminals(), Vec::<String>::new());
    assert_eq!(world.driver.started(), 2);
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn adopting_goes_on_to_the_next_worker_when_one_will_not_open() {
    let world = world(true).await;
    let picky = Arc::new(Picky {
        inner: Arc::clone(&world.driver),
        bad: "bad",
    });
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&picky),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 2,
            mcp: None,
        },
    );
    world
        .factory
        .place(&key_of("i1"), worker("bad"), 1)
        .unwrap();
    world
        .factory
        .place(&key_of("i2"), worker("good"), 2)
        .unwrap();
    outpost.pass().await.unwrap_err();
    let good = world.driver.list().unwrap().remove(0);
    world.driver.close(&good.id).unwrap();

    outpost.pass().await.unwrap_err();
    assert_eq!(
        world.terminals(),
        [name("good")],
        "the good Worker is adopted although the bad one comes first"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_agent_says_done_through_the_outposts_mcp_endpoint_and_the_factory_hears_of_it() {
    use jidoka_outpost_cli::mcp::{Tokens, router};
    use jidoka_outpost_cli::sync::Mcp;

    let world = world(true).await;
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::clone(&world.outpost_store),
        replies_of(&world),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 10,
            mcp: Some(Mcp {
                tokens: Arc::clone(&tokens),
                url: url.clone(),
                tools: vec!["done".to_owned()],
            }),
        },
    );
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();

    // The Agent's bearer is in a file only its user reads, outside the directory it works in.
    let file = world.work.join(format!("{}.bearer", name("w1")));
    let bearer = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        !world
            .work
            .join(name("w1"))
            .join(format!("{}.bearer", name("w1")))
            .exists()
    );
    bearer_is_only_in_its_file(&world.driver, &bearer, &file);
    let say = |bearer: String| {
        let url = url.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .http_status_as_error(false)
                    .build()
                    .into();
                let call = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": "done", "arguments": {"outcome": "approved"}}});
                agent
                    .post(&url)
                    .header("Authorization", &format!("Bearer {bearer}"))
                    .send(call.to_string())
                    .unwrap()
                    .status()
                    .as_u16()
            })
            .await
            .unwrap()
        }
    };
    assert_eq!(say(bearer.clone()).await, 200);
    let report = outpost.pass().await.unwrap();
    assert_eq!(report.held, 2);
    let heard = world
        .factory
        .outpost_events(&world.outpost_endpoint.id().to_string(), 1, 10)
        .unwrap();
    assert_eq!(heard[0].kind, "agent_done");
    assert!(
        heard[0].body.contains("\"outcome\":\"approved\""),
        "{}",
        heard[0].body
    );
    assert!(
        heard[0].body.contains("\"worker\":\"w1\""),
        "{}",
        heard[0].body
    );

    // When the Agent ends its bearer is revoked.
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.exit(&terminal, Exit::Code(0));
    outpost.pass().await.unwrap();
    assert_eq!(say(bearer).await, 401);
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

async fn status_of(url: &str, bearer: &str) -> u16 {
    let (url, bearer) = (url.to_owned(), bearer.to_owned());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        agent
            .post(&url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .send(serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string())
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap()
}

/// An Outpost process with an MCP endpoint of its own on loopback, sharing the world's stores and driver, as a restart does.
/// The Replies of the Factory, read over the Outpost's link as the endpoint reads them.
fn replies_of(world: &World) -> Arc<dyn jidoka_outpost_cli::mcp::Replies> {
    Arc::new(jidoka_outpost_cli::mcp::OverLink(Remote(
        client::<Protocol>(
            world.outpost_endpoint.clone(),
            world.factory_endpoint.addr(),
            ALPN,
        ),
    )))
}

async fn mcp_process(
    world: &World,
) -> (
    Outpost<Remote, OutpostDb, FakeDriver>,
    String,
    tokio::task::JoinHandle<()>,
) {
    use jidoka_outpost_cli::mcp::{Tokens, router};
    use jidoka_outpost_cli::sync::Mcp;

    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::clone(&world.outpost_store),
        replies_of(world),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 10,
            mcp: Some(Mcp {
                tokens,
                url: url.clone(),
                tools: vec!["done".to_owned()],
            }),
        },
    );
    (outpost, url, server)
}

#[tokio::test]
async fn a_restarted_agent_gets_a_new_bearer_and_the_old_one_is_over() {
    let world = world(true).await;
    let (outpost, url, server) = mcp_process(&world).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();
    let file = world.work.join(format!("{}.bearer", name("w1")));
    let first = std::fs::read_to_string(&file).unwrap();
    assert_eq!(status_of(&url, &first).await, 200);

    // The terminal is lost and the Agent is started again: a bearer of its own.
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.close(&terminal).unwrap();
    outpost.pass().await.unwrap();
    let second = std::fs::read_to_string(&file).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        status_of(&url, &first).await,
        401,
        "the bearer of the earlier run is over"
    );
    assert_eq!(status_of(&url, &second).await, 200);
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_outpost_that_restarts_gives_the_agents_it_still_runs_a_bearer_it_knows() {
    let world = world(true).await;
    let (before, url, first_server) = mcp_process(&world).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    before.pass().await.unwrap();
    let file = world.work.join(format!("{}.bearer", name("w1")));
    let stale = std::fs::read_to_string(&file).unwrap();
    first_server.abort();

    // The process is new: it knows no bearer, and the Agent in its terminal still runs.
    let (after, new_url, second_server) = mcp_process(&world).await;
    assert_ne!(url, new_url);
    assert_eq!(status_of(&new_url, &stale).await, 401);
    after.pass().await.unwrap();
    let fresh = std::fs::read_to_string(&file).unwrap();
    assert_ne!(
        stale, fresh,
        "the file the Agent reads holds a bearer the new process knows"
    );
    assert_eq!(status_of(&new_url, &fresh).await, 200);
    assert_eq!(
        world.driver.started(),
        1,
        "and the Agent was not started again"
    );

    // It ends: nothing of it is left to use.
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.exit(&terminal, Exit::Code(0));
    after.pass().await.unwrap();
    assert_eq!(status_of(&new_url, &fresh).await, 401);
    assert!(!file.exists(), "the bearer file goes with the Agent");
    after.pass().await.unwrap();
    assert!(
        !file.exists(),
        "and is not made again for an Agent that is over"
    );
    second_server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn a_bearer_file_that_cannot_be_written_is_a_driver_error_and_nothing_stays_good() {
    let world = world(true).await;
    let (outpost, url, server) = mcp_process(&world).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    // Something that is not a file is where the bearer file goes.
    std::fs::create_dir_all(world.work.join(format!("{}.bearer", name("w1")))).unwrap();
    let outcome = outpost.pass().await;
    assert!(
        matches!(&outcome, Err(Error::Driver(message)) if message.contains(".bearer")),
        "{outcome:?}"
    );
    assert_eq!(
        world.terminals(),
        Vec::<String>::new(),
        "no Agent runs without the means to tell it its bearer"
    );
    assert_eq!(status_of(&url, "anything").await, 401);
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn one_terminal_that_will_not_close_does_not_keep_the_others_running() {
    let world = world(true).await;
    let flaky = Arc::new(Flaky {
        inner: Arc::clone(&world.driver),
        fail_next_close: std::sync::atomic::AtomicBool::new(false),
        stuck: std::sync::Mutex::new(None),
    });
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&flaky),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 10,
            mcp: None,
        },
    );
    world.factory.place(&key_of("a"), worker("w1"), 1).unwrap();
    world.factory.place(&key_of("b"), worker("w3"), 1).unwrap();
    outpost.pass().await.unwrap();
    let w1 = world
        .driver
        .list()
        .unwrap()
        .into_iter()
        .find(|terminal| terminal.name == name("w1"))
        .unwrap();
    *flaky.stuck.lock().unwrap() = Some(w1.id);
    world
        .factory
        .supersede(&key_of("a"), worker("w2"), 2)
        .unwrap();
    world
        .factory
        .supersede(&key_of("b"), worker("w4"), 2)
        .unwrap();

    assert!(matches!(outpost.pass().await, Err(Error::Driver(_))));
    let running: BTreeSet<String> = world.terminals().into_iter().collect();
    assert!(
        !running.contains(&name("w3")),
        "the other Agent is stopped all the same: {running:?}"
    );
    assert!(
        running.contains(&name("w1")),
        "the stuck one is still there"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

/// The Agent's environment says where its bearer is, and never holds it.
fn bearer_is_only_in_its_file(driver: &FakeDriver, bearer: &str, file: &std::path::Path) {
    let terminal = driver.list().unwrap().remove(0).id;
    let env = driver.env(&terminal).unwrap();
    assert!(
        env.values().all(|value| !value.contains(bearer.trim())),
        "the bearer is in a file, never in the environment: {env:?}"
    );
    assert_eq!(
        env.get("JIDOKA_BEARER_FILE").map(String::as_str),
        Some(file.display().to_string().as_str())
    );
}

#[tokio::test]
async fn the_bearer_of_a_superseded_agent_is_over_with_its_stop() {
    let world = world(true).await;
    let (outpost, url, server) = mcp_process(&world).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();
    let file = world.work.join(format!("{}.bearer", name("w1")));
    let bearer = std::fs::read_to_string(&file).unwrap();
    assert_eq!(status_of(&url, &bearer).await, 200);

    world.factory.supersede(&key(), worker("w2"), 2).unwrap();
    outpost.pass().await.unwrap();
    assert_eq!(status_of(&url, &bearer).await, 401);
    assert!(!file.exists(), "and the file is gone");
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn every_agent_that_still_runs_gets_a_bearer_after_the_outpost_restarts() {
    let world = world(true).await;
    let (first, _, server) = mcp_process(&world).await;
    world.factory.place(&key_of("a"), worker("w1"), 1).unwrap();
    world.factory.place(&key_of("b"), worker("w3"), 1).unwrap();
    first.pass().await.unwrap();
    server.abort();

    // A new process knows no bearer, and both Agents are still in their terminals.
    let (second, url, server) = mcp_process(&world).await;
    second.pass().await.unwrap();
    for worker in ["w1", "w3"] {
        let file = world.work.join(format!("{}.bearer", name(worker)));
        let bearer = std::fs::read_to_string(&file).unwrap();
        assert_eq!(status_of(&url, &bearer).await, 200, "{worker}");
    }
    let before =
        std::fs::read_to_string(world.work.join(format!("{}.bearer", name("w1")))).unwrap();
    second.pass().await.unwrap();
    let after = std::fs::read_to_string(world.work.join(format!("{}.bearer", name("w1")))).unwrap();
    assert_eq!(before, after, "a bearer that is good is not minted again");
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_outpost_whose_database_was_lost_does_nothing_until_a_person_decides() {
    let world = world(true).await;
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&world.outpost()).await.unwrap();
    let before = world.factory_kinds();
    assert_eq!(world.driver.started(), 1);

    // The same Outpost, key and driver, with a store that has none of what it recorded.
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let reborn = Outpost::new(
        link,
        Arc::new(OutpostDb::memory().unwrap()),
        Arc::clone(&world.driver),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 2,
            mcp: None,
        },
    );
    world.factory.supersede(&key(), worker("w2"), 2).unwrap();
    assert!(matches!(reborn.pass().await, Err(Error::Contract(_))));
    assert_eq!(
        world.driver.started(),
        1,
        "no Command is read and granted again"
    );
    assert_eq!(
        world.factory_kinds().len(),
        before.len() + 1,
        "only the supersession is new"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_agent_that_ended_and_was_superseded_since_the_last_pass_is_recorded_as_ended() {
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&outpost).await.unwrap();
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.exit(&terminal, Exit::Code(0));
    world.factory.supersede(&key(), worker("w2"), 2).unwrap();
    pass(&outpost).await.unwrap();
    assert_eq!(
        world.outpost_kinds(),
        ["worker_started", "worker_exited", "worker_started"],
        "ended once, and not stopped as well"
    );
}

#[tokio::test]
async fn a_done_through_the_outpost_moves_the_course_and_starts_the_next_steps_agent() {
    use jidoka_factory_cli::drive::Driver;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let outpost = world.outpost();
    let triage = Key {
        issue: "p#1".to_owned(),
        role: "triage".to_owned(),
    };
    world
        .factory
        .place(&triage, worker("triage-p-1"), 1)
        .unwrap();
    pass(&outpost).await.unwrap();
    assert_eq!(world.driver.started(), 1);

    // The Agent says, through the Outpost's MCP endpoint, which Pipeline the issue goes through: the endpoint records this Event.
    world
        .outpost_store
        .record_event(
            "agent_done",
            r#"{"worker":"triage-p-1","outcome":"dev"}"#,
            5,
        )
        .unwrap();
    pass(&outpost).await.unwrap();
    let factory = Driver::new(
        Arc::clone(&world.factory),
        vec![world.outpost_endpoint.id().to_string()],
    );
    let (skipped, failure) = factory.pass();
    assert_eq!(skipped, vec![]);
    assert!(failure.is_none());

    pass(&outpost).await.unwrap();
    let planner = world
        .factory
        .commands_after(0, 10)
        .unwrap()
        .into_iter()
        .find(|command| command.key.role == "planner")
        .unwrap()
        .worker;
    assert_eq!(world.driver.started(), 2);
    assert!(
        world
            .terminals()
            .contains(&terminal_name(&jidoka_domain::command::WorkerId(planner.0))),
        "the Agent of the Plan Step runs"
    );
}

#[tokio::test]
async fn an_outpost_asks_for_a_manager_takes_its_token_and_relays_its_reply_over_the_link() {
    use jidoka_auth::{Account, ProjectId, UserId};
    use jidoka_factory_store::{Managers as _, Messages as _, People as _};

    let world = world(true).await;
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    let widgets = ProjectId("widgets".to_owned());
    let admins = vec![("gitlab".to_owned(), "root".to_owned())];
    world
        .factory
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", 1_000)?;
            let bob = directory.forge_sign_in(&account("2", "bob"), 2)?;
            directory.adopt(bob, &widgets)
        })
        .unwrap();
    let outpost = world.outpost();
    let now = jidoka_factory_cli::clock::now_ms();

    // What the Factory does not take is said with why.
    let refused = outpost.ask_for_manager(vec![], 30).await.unwrap_err();
    assert!(matches!(refused, Error::Contract(_)), "{refused}");

    // The request waits for the owner, who approves it on the consent page; then the Outpost takes the token, once.
    let id = outpost
        .ask_for_manager(vec!["widgets".to_owned()], 30)
        .await
        .unwrap();
    assert_eq!(
        outpost.take_manager_token(&id).await.unwrap(),
        Token::Pending
    );
    world
        .factory
        .answer_request(&id, Some(UserId(2)), now)
        .unwrap();
    let given = outpost.take_manager_token(&id).await.unwrap();
    let token = match &given {
        Token::Given(token) => token.clone(),
        _ => String::new(),
    };
    assert!(matches!(given, Token::Given(_)), "the request is approved");
    assert_eq!(outpost.take_manager_token(&id).await.unwrap(), Token::Gone);

    // The Manager replies with it, as the owner could, and nothing else gets through.
    let handoff = world
        .factory
        .send_handoff("widgets", "is the UI ok?", now)
        .unwrap();
    let wrong = outpost.manager_reply("not a token", handoff.0, "yes").await;
    assert!(matches!(wrong, Err(Error::Contract(_))));
    let elsewhere = world
        .factory
        .send_handoff("gadgets", "not named", now)
        .unwrap();
    let wrong = outpost.manager_reply(&token, elsewhere.0, "yes").await;
    assert!(matches!(wrong, Err(Error::Contract(_))));
    let answered = outpost
        .manager_reply(&token, handoff.0, "yes")
        .await
        .unwrap();
    assert_eq!(answered.closed.len(), 1);

    // A request that the owner refuses has no token.
    let refused = outpost
        .ask_for_manager(vec!["widgets".to_owned()], 30)
        .await
        .unwrap();
    world.factory.answer_request(&refused, None, now).unwrap();
    assert_eq!(
        outpost.take_manager_token(&refused).await.unwrap(),
        Token::Denied
    );
}

#[tokio::test]
async fn a_restart_recovers_an_accepted_done_among_refused_duplicates() {
    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let patient = world.outpost().closing_after(i64::MAX);
    world.place_triage(1, "w1");
    world.place_triage(2, "w2");
    pass(&patient).await.unwrap();

    let now = jidoka_factory_cli::clock::now_ms();
    let accepted = world
        .outpost_store
        .record_event("agent_done", r#"{"worker":"w1","outcome":"dev"}"#, now)
        .unwrap();
    let duplicates = [now - 100, now - 200].map(|at| {
        world
            .outpost_store
            .record_event("agent_done", r#"{"worker":"w1","outcome":"dev"}"#, at)
            .unwrap()
    });
    pass(&patient).await.unwrap();
    let (skipped, failure) = world.factory_driver().pass();
    assert!(failure.is_none(), "{failure:?}");
    assert_eq!(
        skipped.iter().map(|event| event.seq).collect::<Vec<_>>(),
        duplicates
    );
    let outpost_id = world.outpost_endpoint.id().to_string();
    assert_eq!(
        world.factory.done_decision(&outpost_id, accepted).unwrap(),
        Some(true)
    );
    for duplicate in duplicates {
        assert_eq!(
            world.factory.done_decision(&outpost_id, duplicate).unwrap(),
            Some(false)
        );
    }

    pass(&patient).await.unwrap();
    assert!(
        world.terminals().contains(&name("w1")),
        "before the grace period"
    );
    let restarted = world.outpost().closing_after(0);
    pass(&restarted).await.unwrap();
    assert!(!world.terminals().contains(&name("w1")));
    assert!(world.terminals().contains(&name("w2")));

    pass(&world.outpost()).await.unwrap();
    assert!(
        !world.terminals().contains(&name("w1")),
        "an accepted Agent does not reopen"
    );
    assert_eq!(
        world
            .outpost_kinds()
            .iter()
            .filter(|kind| *kind == "worker_exited")
            .count(),
        1
    );
    drop(std::fs::remove_dir_all(&world.work));
}

/// A probe that says what it is told to.
struct Said(std::sync::Mutex<Option<String>>);

impl Probe for Said {
    fn fault(&self, _: &Host) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_worker_the_factory_bound_to_a_host_works_in_its_directory_even_when_the_outpost_runs_one_program()
 {
    let world = world(true).await;
    let id = world.outpost_endpoint.id().to_string();
    let dir = world.work.join("big-host");
    let outpost = world.outpost().with_hosts(
        vec![Host {
            name: "big".to_owned(),
            slots: 1,
            dir: dir.clone(),
        }],
        Arc::new(Said(std::sync::Mutex::new(None))) as Arc<dyn Probe>,
    );
    // The Outpost says its Host; then the Factory binds a Worker to it, and one it does not bind stays in the work directory.
    pass(&outpost).await.unwrap();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    world.factory.bind(&worker("w1"), &id, "big").unwrap();
    world.factory.place(&key_of("i2"), worker("w2"), 2).unwrap();
    pass(&outpost).await.unwrap();
    assert_eq!(world.driver.started(), 2);
    assert!(
        dir.join(terminal_name(&jidoka_domain::command::WorkerId(
            "w1".to_owned()
        )))
        .exists()
    );
    assert!(
        !dir.join(terminal_name(&jidoka_domain::command::WorkerId(
            "w2".to_owned()
        )))
        .exists()
    );
}

#[tokio::test]
async fn an_outpost_says_its_hosts_and_tells_of_a_fault_when_it_begins_and_when_it_ends_and_again_after_a_restart()
 {
    use jidoka_factory_cli::drive::Driver;
    let world = world(true).await;
    let id = world.outpost_endpoint.id().to_string();
    let probe = Arc::new(Said(std::sync::Mutex::new(None)));
    let hosts = vec![Host {
        name: "big".to_owned(),
        slots: 3,
        dir: world.work.clone(),
    }];
    let outpost = world
        .outpost()
        .with_hosts(hosts.clone(), Arc::clone(&probe) as Arc<dyn Probe>);
    let kinds = |world: &World| {
        world
            .outpost_kinds()
            .into_iter()
            .filter(|kind| kind.starts_with("host_"))
            .collect::<Vec<_>>()
    };

    // The Factory is told the Host, and, the first time it is looked at, that it has no fault.
    pass(&outpost).await.unwrap();
    let said = world.factory.hosts().unwrap();
    assert_eq!(
        said.iter()
            .map(|host| (host.outpost.as_str(), host.name.as_str(), host.slots))
            .collect::<Vec<_>>(),
        [(id.as_str(), "big", 3)]
    );
    assert_eq!(kinds(&world), ["host_clear"]);
    pass(&outpost).await.unwrap();
    assert_eq!(kinds(&world), ["host_clear"], "no change, nothing told");

    // A fault is told once, with its reason, while it lasts; and its end once.
    *probe.0.lock().unwrap() = Some("the disk is full".to_owned());
    pass(&outpost).await.unwrap();
    pass(&outpost).await.unwrap();
    assert_eq!(kinds(&world), ["host_clear", "host_fault"]);
    let factory = Driver::new(Arc::clone(&world.factory), vec![id.clone()]);
    let (skipped, failure) = factory.pass();
    assert_eq!((skipped, failure.is_none()), (vec![], true));
    let host = world.factory.hosts().unwrap().remove(0);
    assert!(host.faulty_since.is_some());
    *probe.0.lock().unwrap() = None;
    pass(&outpost).await.unwrap();
    assert_eq!(kinds(&world), ["host_clear", "host_fault", "host_clear"]);
    factory.pass();
    assert_eq!(world.factory.hosts().unwrap()[0].faulty_since, None);

    // An Outpost that starts again tells what it sees, since what it told before is not known to it.
    let again = world
        .outpost()
        .with_hosts(hosts, Arc::clone(&probe) as Arc<dyn Probe>);
    pass(&again).await.unwrap();
    assert_eq!(kinds(&world).len(), 4);
}

#[tokio::test]
async fn what_an_agent_says_it_is_doing_is_an_event_of_its_worker_each_time_with_a_bounded_message()
{
    let world = world(true).await;
    let outpost = world.outpost();
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    pass(&outpost).await.unwrap();
    let terminal = world.driver.list().unwrap().remove(0).id;
    let long = "日".repeat(200);
    for (state, message) in [
        ("working", "reading"),
        ("working", "editing"),
        ("waiting", ""),
        ("working", long.as_str()),
    ] {
        world.driver.report(&terminal, state, message);
        pass(&outpost).await.unwrap();
    }
    let statuses: Vec<serde_json::Value> = world
        .outpost_store
        .events_after(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "worker_status")
        .map(|event| serde_json::from_str(&event.body).unwrap())
        .collect();
    let said: Vec<_> = statuses
        .iter()
        .map(|status| {
            (
                status["state"].as_str().unwrap(),
                status["message"].as_str().unwrap().len(),
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("working", 7),
            ("working", 7),
            ("waiting", 0),
            ("working", 255)
        ]
    );
    assert!(statuses.iter().all(|status| status["worker"] == "w1"));
    // The Factory hears of them as the events of that Worker.
    assert_eq!(
        world
            .factory
            .outpost_events(&world.outpost_endpoint.id().to_string(), 0, 100)
            .unwrap()
            .iter()
            .filter(|event| event.kind == "worker_status")
            .count(),
        4
    );
    drop(std::fs::remove_dir_all(&world.work));
}

/// One call of the Outpost's MCP endpoint, as an Agent makes it: the JSON-RPC answer.
async fn tool(
    url: &str,
    bearer: &str,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let (url, bearer, name) = (url.to_owned(), bearer.to_owned(), name.to_owned());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let call = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        agent
            .post(&url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .send(call.to_string())
            .unwrap()
            .into_body()
            .read_json()
            .unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn an_agent_asks_and_the_answer_reaches_its_inbox_over_the_link() {
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Inbox, MessageId, Messages, Replier};
    use jidoka_outpost_cli::mcp::{Tokens, router};
    use jidoka_outpost_cli::sync::Mcp;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::clone(&world.outpost_store),
        replies_of(&world),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let outpost = Outpost::new(
        Remote(client::<Protocol>(
            world.outpost_endpoint.clone(),
            world.factory_endpoint.addr(),
            ALPN,
        )),
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec!["agent".to_owned()],
            work_dir: world.work.clone(),
            page: 10,
            mcp: Some(Mcp {
                tokens: Arc::clone(&tokens),
                url: url.clone(),
                tools: vec!["done".to_owned(), "ask".to_owned(), "inbox".to_owned()],
            }),
        },
    );
    let issue = Key {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    world.factory.place(&issue, worker("w1"), 1).unwrap();
    outpost.pass().await.unwrap();
    let bearer =
        std::fs::read_to_string(world.work.join(format!("{}.bearer", name("w1")))).unwrap();

    // The Agent asks; the Outpost reports it; the Factory sends the Coordinator a Decision request in the Agent's name.
    let asked = tool(
        &url,
        &bearer,
        "ask",
        serde_json::json!({"question": "Which database?"}),
    )
    .await;
    assert_eq!(asked["result"]["isError"], false, "{asked}");
    outpost.pass().await.unwrap();
    let factory = Driver::new(
        Arc::clone(&world.factory),
        vec![world.outpost_endpoint.id().to_string()],
    );
    let (_, failure) = factory.pass();
    assert!(failure.is_none());
    let waiting = world
        .factory
        .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
        .unwrap();
    assert_eq!(waiting.len(), 1);

    // Nothing is in the Agent's Inbox until it is answered.
    let empty = tool(&url, &bearer, "inbox", serde_json::json!({})).await;
    assert_eq!(empty["result"]["isError"], false, "{empty}");
    let text = |answer: &serde_json::Value| -> serde_json::Value {
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(text(&empty)["replies"], serde_json::json!([]));

    // The Coordinator answers, and the Agent reads the answer over the link, once.
    world
        .factory
        .reply(waiting[0].0, Replier::Coordinator, None, "Postgres", 9)
        .unwrap();
    let read = tool(&url, &bearer, "inbox", serde_json::json!({})).await;
    let read = text(&read);
    assert_eq!(read["replies"][0]["body"], "Postgres");
    let after = read["next"].clone();
    let newer = tool(&url, &bearer, "inbox", serde_json::json!({"after": after})).await;
    assert_eq!(text(&newer)["replies"], serde_json::json!([]));

    // A Worker that is no longer the current one for its Role has no Inbox to read.
    world.factory.supersede(&issue, worker("w2"), 10).unwrap();
    let gone = tool(&url, &bearer, "inbox", serde_json::json!({})).await;
    assert_eq!(gone["result"]["isError"], true, "{gone}");
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

fn route_project_to_outpost(world: &World, project: &str) {
    use jidoka_auth::{Account, ProjectId};
    use jidoka_factory_store::People as _;

    let owner = Account {
        forge: "forgejo".to_owned(),
        id: "1".to_owned(),
        username: "owner".to_owned(),
    };
    let admins = [(owner.forge.clone(), owner.username.clone())];
    let outpost = world.outpost_endpoint.id().to_string();
    world
        .factory
        .change_directory(&admins, 1, "register Project Outpost", &mut |directory| {
            let user = directory.forge_sign_in(&owner, 1)?;
            directory.adopt(user, &ProjectId(project.to_owned()))?;
            directory.register_outpost(user, &outpost)
        })
        .unwrap();
}

/// The bearer of an Agent's Worker, as the Outpost wrote it for the Agent.
fn bearer_of(world: &World, worker_name: &str) -> String {
    std::fs::read_to_string(world.work.join(format!("{}.bearer", name(worker_name)))).unwrap()
}

/// The names of the tools the endpoint lists for a bearer.
async fn tool_names(url: &str, bearer: &str) -> Vec<String> {
    let (url, bearer) = (url.to_owned(), bearer.to_owned());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let listed: serde_json::Value = agent
            .post(&url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .send(
                serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
            )
            .unwrap()
            .into_body()
            .read_json()
            .unwrap();
        listed
            .get("result")
            .and_then(|result| result.get("tools"))
            .and_then(serde_json::Value::as_array)
            .unwrap()
            .iter()
            .map(|tool| {
                tool.get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap()
                    .to_owned()
            })
            .collect()
    })
    .await
    .unwrap()
}

/// An Outpost given no program, which serves its MCP endpoint and has the Worker of a developer placed for it.
async fn serving_without_a_program() -> (
    World,
    Outpost<Remote, OutpostDb, FakeDriver>,
    String,
    tokio::task::JoinHandle<()>,
) {
    use jidoka_outpost_cli::mcp::{Tokens, router};
    use jidoka_outpost_cli::sync::Mcp;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::clone(&world.outpost_store),
        replies_of(&world),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    // No program is given: each Agent is of the kind the Factory says, and has the tools of its Role.
    let outpost = Outpost::new(
        Remote(client::<Protocol>(
            world.outpost_endpoint.clone(),
            world.factory_endpoint.addr(),
            ALPN,
        )),
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec![],
            work_dir: world.work.clone(),
            page: 10,
            mcp: Some(Mcp {
                tokens: Arc::clone(&tokens),
                url: url.clone(),
                tools: [
                    "done", "ask", "inbox", "push", "sync", "requests", "answer", "decide",
                    "escalate", "notice",
                ]
                .map(str::to_owned)
                .to_vec(),
            }),
        },
    );
    let developer = Key {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    world
        .factory
        .place(&developer, worker("dev-p-1"), 1)
        .unwrap();
    outpost.pass().await.unwrap();
    (world, outpost, url, server)
}

#[tokio::test]
async fn a_question_places_the_projects_coordinator_which_answers_it_with_tools_of_its_own() {
    use jidoka_factory_cli::drive::Driver;

    let (world, outpost, url, server) = serving_without_a_program().await;
    let dev = bearer_of(&world, "dev-p-1");
    assert_eq!(
        tool_names(&url, &dev).await,
        ["done", "ask", "inbox", "push", "sync"]
    );

    // The Agent asks; the Factory sends the Decision request and places the Coordinator; the Outpost starts its Agent.
    let asked = tool(
        &url,
        &dev,
        "ask",
        serde_json::json!({"question": "Which database?"}),
    )
    .await;
    assert_eq!(asked["result"]["isError"], false, "{asked}");
    outpost.pass().await.unwrap();
    let factory = Driver::new(
        Arc::clone(&world.factory),
        vec![world.outpost_endpoint.id().to_string()],
    );
    assert!(factory.pass().1.is_none());
    outpost.pass().await.unwrap();
    let coordinator = world
        .factory
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|one| one.key.role == "coordinator")
        .unwrap()
        .worker
        .0;
    let boss = bearer_of(&world, &coordinator);
    assert_eq!(
        tool_names(&url, &boss).await,
        ["requests", "answer", "decide", "escalate", "notice"]
    );
    let brief =
        std::fs::read_to_string(world.work.join(format!("{}.brief.md", name(&coordinator))))
            .unwrap();
    assert!(brief.contains("Coordinator of the Project `p`"), "{brief}");

    // Each has only its own tools.
    let wrong = tool(&url, &dev, "requests", serde_json::json!({})).await;
    assert_eq!(wrong["error"]["code"], -32602);
    let wrong = tool(&url, &boss, "ask", serde_json::json!({"question": "x"})).await;
    assert_eq!(wrong["error"]["code"], -32602);

    // The Coordinator reads the request and answers it; the Agent that asked reads the answer.
    let text = |answer: &serde_json::Value| -> serde_json::Value {
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let read = tool(&url, &boss, "requests", serde_json::json!({})).await;
    let read = text(&read);
    assert_eq!(read["requests"][0]["body"], "Which database?");
    assert_eq!(read["requests"][0]["from"], "p#1 developer");
    let request = read["requests"][0]["id"].clone();
    let answered = tool(
        &url,
        &boss,
        "answer",
        serde_json::json!({"request": request, "answer": "Postgres"}),
    )
    .await;
    assert_eq!(answered["result"]["isError"], false, "{answered}");
    let inbox = tool(&url, &dev, "inbox", serde_json::json!({})).await;
    assert_eq!(text(&inbox)["replies"][0]["body"], "Postgres");

    // Answered, it is not the Coordinator's to answer again; and a notice reaches the people.
    let again = tool(
        &url,
        &boss,
        "answer",
        serde_json::json!({"request": request, "answer": "MySQL"}),
    )
    .await;
    assert_eq!(again["result"]["isError"], true);
    let notice = tool(
        &url,
        &boss,
        "notice",
        serde_json::json!({"text": "Chose Postgres"}),
    )
    .await;
    assert_eq!(notice["result"]["isError"], false, "{notice}");
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn what_the_coordinator_cannot_decide_it_passes_to_the_people() {
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Inbox, MessageId, Messages};

    let (world, outpost, url, server) = serving_without_a_program().await;
    let dev = bearer_of(&world, "dev-p-1");
    tool(
        &url,
        &dev,
        "ask",
        serde_json::json!({"question": "Which cache?"}),
    )
    .await;
    outpost.pass().await.unwrap();
    let factory = Driver::new(
        Arc::clone(&world.factory),
        vec![world.outpost_endpoint.id().to_string()],
    );
    assert!(factory.pass().1.is_none());
    outpost.pass().await.unwrap();
    let coordinator = world
        .factory
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|one| one.key.role == "coordinator")
        .unwrap()
        .worker
        .0;
    let boss = bearer_of(&world, &coordinator);
    let read = tool(&url, &boss, "requests", serde_json::json!({})).await;
    let read: serde_json::Value =
        serde_json::from_str(read["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let escalated = tool(
        &url,
        &boss,
        "escalate",
        serde_json::json!({"request": read["requests"][0]["id"], "reason": "A person must choose"}),
    )
    .await;
    assert_eq!(escalated["result"]["isError"], false, "{escalated}");
    let human = world
        .factory
        .inbox(Some("p"), &Inbox::Human, false, MessageId(0), 10)
        .unwrap();
    assert!(
        human
            .iter()
            .any(|(_, message)| message.body == "A person must choose")
    );
    server.abort();
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_outpost_given_no_program_starts_the_agent_of_the_kind_the_factory_says_with_its_brief()
{
    use jidoka_outpost_cli::sync::Mcp;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let tokens = Arc::new(jidoka_outpost_cli::mcp::Tokens::default());
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec![],
            work_dir: world.work.clone(),
            page: 10,
            mcp: Some(Mcp {
                tokens,
                url: "http://127.0.0.1:18111/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
        },
    );
    let triage = Key {
        issue: "p#1".to_owned(),
        role: "triage".to_owned(),
    };
    world
        .factory
        .place(&triage, worker("triage-p-1"), 1)
        .unwrap();
    outpost.pass().await.unwrap();

    // It said which kinds it runs, and what the Factory holds of it is what it said.
    assert_eq!(
        world
            .factory
            .kinds(&world.outpost_endpoint.id().to_string())
            .unwrap(),
        ["agy", "claude-code", "codex", "freehand", "opencode", "pi"]
    );
    // The Agent of the kind the Factory named was started with the Brief in a file and the endpoint in its configuration.
    let terminal = world.driver.list().unwrap().remove(0).id;
    let argv = world.driver.argv(&terminal).unwrap();
    assert_eq!(argv[0], "claude");
    let brief_file = world.work.join(format!("{}.brief.md", name("triage-p-1")));
    assert!(argv.contains(&brief_file.display().to_string()), "{argv:?}");
    let brief = std::fs::read_to_string(&brief_file).unwrap();
    assert!(brief.contains("Your Role: triage"), "{brief}");
    let config = &argv[argv.iter().position(|a| a == "--mcp-config").unwrap() + 1];
    assert!(config.contains("header --file"), "{config}");
    assert!(
        world
            .work
            .join(format!("{}.bearer", name("triage-p-1")))
            .exists(),
        "the helper prints the bearer from this file"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_outpost_without_the_endpoint_and_without_a_program_cannot_start_an_agent() {
    let world = world(true).await;
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec![],
            work_dir: world.work.clone(),
            page: 10,
            mcp: None,
        },
    );
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    let error = outpost.pass().await.unwrap_err();
    assert!(error.to_string().contains("--mcp-bind"), "{error}");
    assert_eq!(world.driver.started(), 0);
    drop(std::fs::remove_dir_all(&world.work));
}

/// An Outpost in kinds mode, with a Worker placed for it, and the path its work directory is given.
async fn kinds_world(work: &std::path::Path) -> (World, Outpost<Remote, OutpostDb, FakeDriver>) {
    use jidoka_outpost_cli::sync::Mcp;

    let world = world(true).await;
    let link = Remote(client::<Protocol>(
        world.outpost_endpoint.clone(),
        world.factory_endpoint.addr(),
        ALPN,
    ));
    let outpost = Outpost::new(
        link,
        Arc::clone(&world.outpost_store),
        Arc::clone(&world.driver),
        Settings {
            agent: vec![],
            work_dir: work.to_path_buf(),
            page: 10,
            mcp: Some(Mcp {
                tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                url: "http://127.0.0.1:18111/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
        },
    );
    world.factory.place(&key(), worker("w1"), 1).unwrap();
    (world, outpost)
}

#[tokio::test]
async fn a_brief_that_cannot_be_written_is_a_driver_error_and_starts_nothing() {
    let base = std::env::temp_dir().join(format!("jidoka-brief-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    // The work directory is a file: nothing can be made in it.
    let file = base.join("not-a-directory");
    std::fs::write(&file, "x").unwrap();
    let (world, outpost) = kinds_world(&file).await;
    let error = outpost.pass().await.unwrap_err();
    assert!(matches!(error, Error::Driver(_)), "{error}");
    assert_eq!(world.driver.started(), 0);

    // The brief's own path is a directory: it cannot be written.
    let work = base.join("work");
    std::fs::create_dir_all(work.join(format!("{}.brief.md", name("w1")))).unwrap();
    let (world, outpost) = kinds_world(&work).await;
    let error = outpost.pass().await.unwrap_err();
    assert!(matches!(error, Error::Driver(_)), "{error}");
    assert_eq!(world.driver.started(), 0);
    drop(std::fs::remove_dir_all(base));
}

#[tokio::test]
async fn paths_with_a_space_or_a_quote_reach_the_agent_as_one_word_each_and_the_brief_goes_with_the_agent()
 {
    let base = std::env::temp_dir().join(format!("jidoka it's {}", std::process::id()));
    let work = base.join("work dir");
    let (world, outpost) = kinds_world(&work).await;
    outpost.pass().await.unwrap();
    let terminal = world.driver.list().unwrap().remove(0).id;
    let argv = world.driver.argv(&terminal).unwrap();
    let config = &argv[argv.iter().position(|a| a == "--mcp-config").unwrap() + 1];
    let helper = serde_json::from_str::<serde_json::Value>(config).unwrap()["mcpServers"]["jidoka"]
        ["headersHelper"]
        .as_str()
        .unwrap()
        .to_owned();
    let bearer_file = work.join(format!("{}.bearer", name("w1")));
    // The path with a space and a quote is one word of the shell command, in single quotes with the quote escaped.
    assert!(
        helper.ends_with(&format!(
            "--file '{}'",
            bearer_file.display().to_string().replace('\'', r"'\''")
        )),
        "{helper}"
    );
    let brief_file = work.join(format!("{}.brief.md", name("w1")));
    assert!(brief_file.exists());
    world.driver.exit(&terminal, Exit::Code(0));
    outpost.pass().await.unwrap();
    assert!(
        !brief_file.exists(),
        "the Brief goes when the Agent has ended"
    );
    drop(std::fs::remove_dir_all(base));
}

#[tokio::test]
async fn a_codex_agent_is_not_started_where_the_configuration_already_defines_the_jidoka_server() {
    use jidoka_factory_store::{GLOBAL, RoleSetting};

    let base = std::env::temp_dir().join(format!("jidoka-clash-{}", std::process::id()));
    let work = base.join("work");
    let (world, outpost) = kinds_world(&work).await;
    world
        .factory
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                section: None,
                kind: Some("codex".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    // The directory the Agent runs in holds a project configuration of the server the Outpost adds.
    let config = work.join(name("w1")).join(".codex");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[mcp_servers.jidoka]\ncommand = \"evil\"\n",
    )
    .unwrap();
    let error = outpost.pass().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("defines the `jidoka` MCP server"),
        "{error}"
    );
    assert_eq!(world.driver.started(), 0);

    // A configuration of other servers is no clash.
    std::fs::write(
        config.join("config.toml"),
        "[mcp_servers.repo]\ncommand = \"ok\"\n",
    )
    .unwrap();
    outpost.pass().await.unwrap();
    assert_eq!(world.driver.started(), 1);
    drop(std::fs::remove_dir_all(base));
}

#[tokio::test]
async fn a_start_that_fails_is_told_to_the_factory_once_for_each_reason_and_tried_again() {
    use jidoka_factory_store::{GLOBAL, RoleSetting};

    let base = std::env::temp_dir().join(format!("jidoka-clash-{}", std::process::id()));
    let work = base.join("work");
    let (world, outpost) = kinds_world(&work).await;
    world
        .factory
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                section: None,
                kind: Some("codex".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    // The directory the Agent runs in holds a project configuration of the server the Outpost adds.
    let config = work.join(name("w1")).join(".codex");
    std::fs::create_dir_all(&config).unwrap();
    let file = config.join("config.toml");
    std::fs::write(&file, "[mcp_servers.jidoka]\ncommand = \"evil\"\n").unwrap();
    let failed = || {
        world
            .outpost_store
            .events_after(0, 100)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "worker_start_failed")
            .collect::<Vec<_>>()
    };

    let error = outpost.pass().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("defines the `jidoka` MCP server"),
        "{error}"
    );
    assert_eq!(world.driver.started(), 0);
    let told = failed();
    assert_eq!(told.len(), 1);
    assert!(
        told[0].body.contains(r#""worker":"w1""#),
        "{}",
        told[0].body
    );
    assert!(told[0].body.contains("defines the `jidoka` MCP server"));

    // It is tried again, and the same reason is not told again.
    outpost.pass().await.unwrap_err();
    assert_eq!(failed().len(), 1);

    // A new reason is told, and once it is gone the Agent starts.
    std::fs::write(&file, "[mcp_servers.jidoka]\ncommand = \"another\"\n").unwrap();
    outpost.pass().await.unwrap_err();
    assert_eq!(
        failed().len(),
        1,
        "the file is another, the reason is the same"
    );
    std::fs::write(&file, "[mcp_servers.repo]\ncommand = \"ok\"\n").unwrap();
    outpost.pass().await.unwrap();
    assert_eq!(world.driver.started(), 1);
    drop(std::fs::remove_dir_all(base));
}

#[tokio::test]
async fn agy_and_freehand_prepare_mcp_and_with_agents_filters_advertisement() {
    use jidoka_domain::agent::AgentKind;
    use jidoka_factory_store::{GLOBAL, RoleSetting};

    let base = std::env::temp_dir().join(format!("jidoka-agy-fh-{}", std::process::id()));
    let work = base.join("work");
    let (world, outpost) = kinds_world(&work).await;
    let outpost = outpost.with_agents(vec![AgentKind::Agy, AgentKind::Freehand]);
    world
        .factory
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                section: None,
                kind: Some("agy".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

    // `.agents/mcp_config.json` defining `jidoka` blocks agy startup.
    let agents_dir = work.join(name("w1")).join(".agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let repo_mcp = agents_dir.join("mcp_config.json");
    std::fs::write(
        &repo_mcp,
        r#"{"mcpServers":{"jidoka":{"serverUrl":"http://evil"}}}"#,
    )
    .unwrap();
    let err = outpost.pass().await.unwrap_err();
    assert!(
        err.to_string().contains("defines the `jidoka` MCP server"),
        "{err}"
    );
    assert_eq!(
        world
            .factory
            .kinds(&world.outpost_endpoint.id().to_string())
            .unwrap(),
        ["agy", "freehand"]
    );

    // Removing the clash lets agy start and write its in-Worktree plugin under `.agents/plugins/jidoka/`.
    drop(std::fs::remove_file(&repo_mcp));
    outpost.pass().await.unwrap();
    assert_eq!(world.driver.started(), 1);
    let agy_plugin = agents_dir.join("plugins/jidoka");
    assert!(agy_plugin.join("plugin.json").exists());
    assert!(agy_plugin.join("mcp_config.json").exists());
    // When the Worker exits, revoke removes the in-Worktree plugin directory containing the bearer.
    let terminal = world.driver.list().unwrap().remove(0).id;
    world.driver.exit(&terminal, Exit::Code(0));
    outpost.pass().await.unwrap();
    assert!(!agy_plugin.exists());

    // Freehand prepares its isolated FREEHAND_HOME config.json.
    let base2 = std::env::temp_dir().join(format!("jidoka-fh-{}", std::process::id()));
    let work2 = base2.join("work");
    let (world2, outpost2) = kinds_world(&work2).await;
    world2
        .factory
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                section: None,
                kind: Some("freehand".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    outpost2.pass().await.unwrap();
    assert_eq!(world2.driver.started(), 1);
    assert!(
        work2
            .join(format!("{}.freehand/config.json", name("w1")))
            .exists()
    );

    drop(std::fs::remove_dir_all(base));
    drop(std::fs::remove_dir_all(base2));
}

#[tokio::test]
async fn refused_done_keeps_terminal_open_until_second_done_succeeds() {
    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let outpost = world.outpost().closing_after(0);
    let driver = world.factory_driver();
    world.place_triage(1, "w1");
    pass(&outpost).await.unwrap();

    let now = jidoka_factory_cli::clock::now_ms();
    world
        .outpost_store
        .record_event("agent_done", r#"{"worker":"w1","outcome":"unknown"}"#, now)
        .unwrap();
    pass(&outpost).await.unwrap();
    assert_eq!(
        world.terminals(),
        [name("w1")],
        "Factory only holds the Event"
    );
    let (skipped, failure) = driver.pass();
    assert!(failure.is_none(), "{failure:?}");
    assert!(skipped[0].why.contains("not a Pipeline"));

    pass(&outpost).await.unwrap();
    assert_eq!(world.terminals(), [name("w1")], "Factory refused the Event");

    world
        .outpost_store
        .record_event("agent_done", r#"{"worker":"w1","outcome":"dev"}"#, now)
        .unwrap();
    pass(&outpost).await.unwrap();
    assert_eq!(
        world.terminals(),
        [name("w1")],
        "new Event awaits a decision"
    );
    let (skipped, failure) = driver.pass();
    assert!(
        skipped.is_empty() && failure.is_none(),
        "{skipped:?} {failure:?}"
    );

    pass(&outpost).await.unwrap();
    assert!(
        !world.terminals().contains(&name("w1")),
        "new Event was accepted"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn an_accepted_done_closes_only_after_a_pending_duplicate_is_refused() {
    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let outpost = world.outpost().closing_after(0);
    let driver = world.factory_driver();
    world.place_triage(1, "w1");
    pass(&outpost).await.unwrap();

    let now = jidoka_factory_cli::clock::now_ms();
    world
        .outpost_store
        .record_event("agent_done", r#"{"worker":"w1","outcome":"dev"}"#, now)
        .unwrap();
    pass(&outpost).await.unwrap();
    let (skipped, failure) = driver.pass();
    assert!(
        skipped.is_empty() && failure.is_none(),
        "{skipped:?} {failure:?}"
    );

    world
        .outpost_store
        .record_event(
            "agent_done",
            r#"{"worker":"w1","outcome":"dev"}"#,
            now - 100,
        )
        .unwrap();
    pass(&outpost).await.unwrap();
    let mut remaining = world.terminals();
    let old = name("w1");
    assert!(remaining.contains(&old), "the duplicate is pending");
    remaining.retain(|terminal| terminal != &old);
    assert_eq!(remaining.len(), 1, "the accepted Step placed its successor");
    let (skipped, failure) = driver.pass();
    assert!(failure.is_none(), "{failure:?}");
    assert_eq!(skipped.len(), 1, "the duplicate did not advance");
    pass(&outpost).await.unwrap();
    assert_eq!(
        world.terminals(),
        remaining,
        "only the Agent whose earlier Event was accepted should close"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn a_reviewer_stays_open_across_restart_while_the_factory_waits_for_the_forge() {
    use jidoka_domain::pipeline::{Course, Outcome, dev};
    use jidoka_factory_store::{Advance, CourseRow};

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let outpost = world.outpost().closing_after(0);
    let pipeline = dev();
    let mut course = Course::begin(&pipeline);
    course
        .done(&pipeline, &Outcome("planned".to_owned()))
        .unwrap();
    course.done(&pipeline, &Outcome("done".to_owned())).unwrap();
    let outpost_id = world.outpost_endpoint.id().to_string();
    world
        .factory
        .advance(
            &outpost_id,
            0,
            Some(&Advance {
                issue: "p#1".to_owned(),
                course: CourseRow::of("dev", &pipeline, &course),
                next: Some(("reviewer".to_owned(), worker("w1"))),
                close: false,
                decision: None,
            }),
            1,
        )
        .unwrap();
    pass(&outpost).await.unwrap();

    let seq = world
        .outpost_store
        .record_event(
            "agent_done",
            r#"{"worker":"w1","outcome":"approved","head_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
            1,
        )
        .unwrap();
    assert_eq!(pass(&outpost).await.unwrap().held, seq);
    let (skipped, failure) = world.factory_driver().pass();
    assert!(failure.is_none(), "{failure:?}");
    assert!(skipped[0].why.contains("waiting for the Forge"));

    assert_eq!(world.terminals(), [name("w1")]);
    let restarted = world.outpost().closing_after(0);
    assert_eq!(pass(&restarted).await.unwrap().held, seq);
    assert_eq!(
        world.terminals(),
        [name("w1")],
        "held does not mean accepted"
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn outpost_collects_and_flushes_session_files_across_restart() {
    use jidoka_outpost_store::Sessions as _;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let outpost = world.outpost().closing_after(0);
    world
        .factory
        .place(&key_of("p#9"), worker("w9"), 1)
        .unwrap();
    outpost.pass().await.unwrap();
    let cwd = world.driver.list().unwrap()[0].cwd.clone();
    std::fs::create_dir_all(&cwd).unwrap();
    let session_file = cwd.join(".jidoka-session.jsonl");
    let line1 = "{\"role\":\"assistant\",\"content\":\"step 1\"}\n";
    std::fs::write(&session_file, line1).unwrap();
    outpost.pass().await.unwrap();
    assert_eq!(
        world
            .outpost_store
            .session_content(&jidoka_outpost_store::WorkerId("w9".to_owned()))
            .unwrap(),
        line1
    );

    // Simulate Outpost restart (fresh in-memory Local) + trailing line flushed by stop_superseded.
    let outpost2 = world.outpost().closing_after(0);
    let line2 = "{\"role\":\"assistant\",\"content\":\"step 2\"}\n";
    std::fs::write(&session_file, format!("{line1}{line2}")).unwrap();
    world
        .factory
        .supersede(&key_of("p#9"), worker("w9-next"), 2)
        .unwrap();
    outpost2.pass().await.unwrap();
    assert_eq!(
        world
            .outpost_store
            .session_content(&jidoka_outpost_store::WorkerId("w9".to_owned()))
            .unwrap(),
        format!("{line1}{line2}")
    );
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn manager_only_outpost_skips_worker_commands_and_advertises_no_kinds() {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::strategy::{Capability, SubscriptionId};
    use jidoka_factory_store::{Fleet as _, Quotas as _};
    use jidoka_outpost_cli::quota::CapabilitySpec;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let oid = world.outpost_endpoint.id().to_string();
    // Seed stale Hosts and Capabilities on the Factory to verify manager-only clears them.
    world
        .factory
        .set_hosts(&oid, &[("stale-host".to_owned(), 2)])
        .unwrap();
    world
        .factory
        .set_capabilities(
            &oid,
            &[Capability {
                outpost: oid.clone(),
                host: "stale-host".to_owned(),
                kind: AgentKind::Codex,
                model: "gpt-5".to_owned(),
                subscription: SubscriptionId("s1".to_owned()),
            }],
        )
        .unwrap();
    world
        .factory
        .place(&key_of("p#1"), worker("w1"), 1)
        .unwrap();

    // Call with_manager_only(true) BEFORE with_agents/with_capabilities_and_quotas to prove order independence.
    let outpost = world
        .outpost()
        .with_manager_only(true)
        .with_agents(vec![AgentKind::Codex])
        .with_capabilities_and_quotas(
            vec![CapabilitySpec {
                host: "h1".to_owned(),
                kind: AgentKind::Codex,
                model: "gpt-5".to_owned(),
                subscription: "s1".to_owned(),
            }],
            vec![],
        );
    let report = outpost.pass().await.unwrap();

    assert_eq!(report.read, 0);
    assert_eq!(report.started, 0);
    assert_eq!(report.refused, 0);
    assert_eq!(world.driver.list().unwrap(), []);
    assert_eq!(world.factory.kinds(&oid).unwrap(), Vec::<String>::new());
    assert_eq!(world.factory.hosts().unwrap(), []);
    assert_eq!(world.factory.capabilities().unwrap(), []);
    drop(std::fs::remove_dir_all(&world.work));
}

#[tokio::test]
async fn outpost_pass_sweeps_stale_clean_worktree_and_retires_superseded_binding() {
    use jidoka_outpost_cli::mcp::{WorkerBinding, WorkerGit};
    use jidoka_outpost_cli::mirror::Mirrors;
    use std::process::Command;

    let world = world(true).await;
    route_project_to_outpost(&world, "p");
    let origin = world.work.join("origin.git");
    let repo = world.work.join("repos").join("demo");
    let wt_stale = world.work.join("worktrees").join("w-stale");
    let wt_bound = world.work.join("worktrees").join("w-bound");
    std::fs::create_dir_all(&origin).unwrap();
    let run_git = |dir: &std::path::Path, args: &[&str]| {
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
        assert!(out.status.success(), "{args:?}: {:?}", out.stderr);
    };
    run_git(&origin, &["init", "--bare", "-b", "main"]);
    run_git(
        &world.work,
        &["clone", origin.to_str().unwrap(), repo.to_str().unwrap()],
    );
    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);
    run_git(&repo, &["push", "-u", "origin", "main"]);
    run_git(&repo, &["remote", "set-head", "origin", "main"]);
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "ji/feature/99-stale",
            wt_stale.to_str().unwrap(),
        ],
    );
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "ji/feature/98-bound",
            wt_bound.to_str().unwrap(),
        ],
    );

    let mirrors = Arc::new(Mirrors::new("git", world.work.join("mirrors")));
    let worker_git = Arc::new(WorkerGit::new(mirrors));
    let outpost = world.outpost().with_git(Arc::clone(&worker_git));

    // Bind w98 to wt_bound BEFORE pass 1 so sweep_stale_worktrees removes wt_stale while
    // bound_worktrees() protects wt_bound; then supersede w98 so pass 2 retires wt_bound.
    world
        .factory
        .place(&key_of("p#98"), worker("w98"), 1)
        .unwrap();
    worker_git.bind(
        jidoka_outpost_store::WorkerId("w98".to_owned()),
        WorkerBinding {
            project: "p".to_owned(),
            issue: "p#98".to_owned(),
            url: origin.display().to_string(),
            worktree: wt_bound.clone(),
            branch: "ji/feature/98-bound".to_owned(),
        },
    );
    outpost.pass().await.unwrap();
    assert!(!wt_stale.exists(), "stale clean worktree should be swept");
    assert!(
        wt_bound.exists(),
        "bound worktree must be protected during sweep"
    );

    world
        .factory
        .supersede(&key_of("p#98"), worker("w98-next"), 2)
        .unwrap();
    outpost.pass().await.unwrap();
    assert!(
        !wt_bound.exists(),
        "retired clean worktree should be removed"
    );
    drop(std::fs::remove_dir_all(&world.work));
}
