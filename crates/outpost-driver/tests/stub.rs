//! The `hc` adapter against a stand-in for the `hc` command line that keeps its terminals in memory and prints what `hc` 0.1.20 prints.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

#[path = "stub/fake.rs"]
mod fake;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use jidoka_outpost_driver::hc::{Cli, CliError, Hc, Output};
use jidoka_outpost_driver::{Change, Driver, Error, Exit, Input, Key, Open, State, TerminalId};
use jidoka_testkit::driver_conformance;
use serde_json::json;

use fake::Fake;

/// The stand-in, which the drivers of several Outposts can share as they share one `hc`.
struct Stub(Arc<Fake>);

struct Shared(Arc<Fake>);

impl Cli for Shared {
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError> {
        self.0.call(arguments)
    }
}

impl Stub {
    fn new() -> Self {
        Self(Arc::new(Fake::default()))
    }

    fn driver(&self, owner: &str) -> Hc {
        Hc::with(Box::new(Shared(Arc::clone(&self.0))), owner)
    }
}

impl std::ops::Deref for Stub {
    type Target = Fake;

    fn deref(&self) -> &Fake {
        &self.0
    }
}

fn open(name: &str) -> Open {
    Open {
        name: name.to_owned(),
        argv: vec!["agent".to_owned(), "--go".to_owned()],
        cwd: PathBuf::from("/work"),
        env: BTreeMap::from([("JIDOKA_WORKER".to_owned(), "w1".to_owned())]),
        labels: BTreeMap::from([("worker".to_owned(), "w1".to_owned())]),
    }
}

#[test]
fn the_adapter_conforms_to_the_port() {
    let stub = Stub::new();
    driver_conformance(
        || stub.driver("outpost-a"),
        &["cat"],
        |_, _, _| {},
        |_, terminal| stub.finish(&terminal.0, &json!({"state": "finished", "exit_code": 0})),
    );
}

#[test]
fn a_terminal_is_opened_with_its_program_labels_and_environment() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    assert_eq!(hc.probe().unwrap().version, "0.0.0-stub");
    let terminal = hc.open(&open("w-w1")).unwrap();
    let listed = hc.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, terminal);
    assert_eq!(listed[0].name, "w-w1");
    assert_eq!(listed[0].state, State::Running);
    assert_eq!(
        listed[0].labels.get("worker").map(String::as_str),
        Some("w1")
    );
    assert!(
        !listed[0].labels.contains_key("jidoka-outpost"),
        "the owner mark is the adapter's own"
    );
    assert_eq!(listed[0].cwd, PathBuf::from("/work"));
    let detail = stub.record("t1");
    assert!(
        detail.contains("\"env\""),
        "the program runs under env so that the Worker is named: {detail}"
    );
    assert!(detail.contains("JIDOKA_WORKER=w1"), "{detail}");
}

#[test]
fn an_outpost_sees_only_its_own_terminals_and_a_live_name_is_taken_for_all() {
    let stub = Stub::new();
    let mine = stub.driver("outpost-a");
    let theirs = stub.driver("outpost-b");
    mine.open(&open("w-w1")).unwrap();
    assert_eq!(mine.list().unwrap().len(), 1);
    assert_eq!(theirs.list().unwrap().len(), 0);
    // hc names are unique among live terminals whoever opened them: the other Outpost's open fails and starts nothing.
    assert!(matches!(theirs.open(&open("w-w1")), Err(Error::Driver(_))));
    assert_eq!(theirs.list().unwrap().len(), 0);
    assert_eq!(mine.list().unwrap().len(), 1);
}

#[test]
fn an_uncertain_run_keeps_the_original_preparation_across_restart() {
    let mut request = open("w-w1");
    request
        .labels
        .insert("preparation".to_owned(), "first".to_owned());
    for mode in [
        "lost-run",
        "garbled-run",
        "failed-run",
        "no-run-address",
        "empty-run-address",
    ] {
        let stub = Stub::new();
        stub.mode(mode);
        assert!(
            matches!(
                stub.driver("o").open(&request),
                Err(Error::UnconfirmedOpen(_))
            ),
            "{mode}"
        );
        let driver = stub.driver("o");
        let id = driver.open(&request).unwrap();
        assert_eq!(id.0, "t1");
        let mut replacement = request.clone();
        replacement
            .labels
            .insert("preparation".to_owned(), "second".to_owned());
        assert!(matches!(
            driver.open(&replacement),
            Err(Error::OpenNotStarted(_))
        ));
        stub.finish(&id.0, &json!({"state": "finished", "exit_code": 1}));
        assert_eq!(driver.open(&request).unwrap(), id);
        assert_eq!(driver.list().unwrap().len(), 1);
    }
    let stub = Stub::new();
    stub.mode("spawn-failed");
    let driver = stub.driver("o");
    assert!(matches!(
        driver.open(&request),
        Err(Error::OpenNotStarted(_))
    ));
    assert_eq!(driver.list().unwrap().len(), 0);
}

#[test]
fn closing_and_acknowledging_an_exited_helper_releases_its_address_and_observation() {
    let stub = Stub::new();
    let driver = stub.driver("o");
    let mut request = open("w-w1");
    request
        .labels
        .insert("preparation".to_owned(), "first".to_owned());
    let id = driver.open(&request).unwrap();
    stub.finish(&id.0, &json!({"state": "finished", "exit_code": 1}));
    let cursor = driver.observe(0).unwrap().remove(0).seq;
    assert_eq!(
        driver.list().unwrap()[0].state,
        State::Exited(Exit::Code(1))
    );
    driver.close(&id).unwrap();
    driver.acknowledge_exit(&id).unwrap();
    assert_eq!(driver.list().unwrap().len(), 0);
    assert_eq!(driver.observe(0).unwrap().len(), 0);

    stub.restart_counting();
    request
        .labels
        .insert("preparation".to_owned(), "second".to_owned());
    let next = driver.open(&request).unwrap();
    assert_eq!(next, id);
    stub.finish(&next.0, &json!({"state": "finished", "exit_code": 0}));
    let exit = driver.observe(cursor).unwrap().remove(0);
    assert_eq!(exit.change, Change::Exited(Exit::Code(0)));
    assert_eq!(driver.list().unwrap()[0].labels, request.labels);
}

#[test]
fn input_goes_to_the_terminal_and_the_screen_comes_back() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let terminal = hc.open(&open("w-w1")).unwrap();
    hc.send(&terminal, &Input::Text("a Brief".to_owned()))
        .unwrap();
    hc.send(&terminal, &Input::Key(Key::Enter)).unwrap();
    hc.send(&terminal, &Input::Key(Key::Escape)).unwrap();
    hc.send(&terminal, &Input::Key(Key::Interrupt)).unwrap();
    let sent = stub.sent("t1");
    assert_eq!(sent, "send a Brief\nkeys enter\nkeys esc\nkeys ctrl+c\n");
    assert_eq!(hc.read(&terminal, 2).unwrap(), "keys esc\nkeys ctrl+c");
}

#[test]
fn a_program_that_ends_is_observed_once() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let code = hc.open(&open("w-code")).unwrap();
    let signal = hc.open(&open("w-signal")).unwrap();
    assert_eq!(hc.observe(0).unwrap().len(), 0);
    stub.finish("t1", &json!({"state": "finished", "exit_code": 3}));
    stub.finish("t2", &json!({"state": "finished", "signal": 9}));
    let seen = hc.observe(0).unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!((seen[0].seq, &seen[0].terminal), (1, &code));
    assert_eq!(seen[0].change, Change::Exited(Exit::Code(3)));
    assert_eq!(seen[1].terminal, signal);
    assert_eq!(seen[1].change, Change::Exited(Exit::Signal("9".to_owned())));
    assert_eq!(
        hc.observe(2).unwrap(),
        vec![],
        "each ending is reported once"
    );
    assert_eq!(
        hc.observe(1).unwrap().len(),
        1,
        "and read again from a cursor"
    );
    assert_eq!(
        hc.list()
            .unwrap()
            .iter()
            .map(|t| t.state.clone())
            .collect::<Vec<_>>(),
        [
            State::Exited(Exit::Code(3)),
            State::Exited(Exit::Signal("9".to_owned()))
        ]
    );
}

#[test]
fn a_terminal_that_is_not_there_and_a_driver_that_cannot_run_are_errors() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let gone = TerminalId("t9".to_owned());
    assert!(matches!(
        hc.send(&gone, &Input::Text("x".into())),
        Err(Error::NoTerminal(_))
    ));
    assert!(matches!(hc.read(&gone, 1), Err(Error::NoTerminal(_))));
    hc.close(&gone).unwrap();

    let broken = Hc::new("/nonexistent/hc", "outpost-a");
    assert!(matches!(broken.probe(), Err(Error::Driver(_))));
    assert!(matches!(broken.list(), Err(Error::Driver(_))));
}

#[test]
fn a_driver_that_answers_wrongly_or_fails_is_an_error() {
    let gone = TerminalId("t9".to_owned());
    let other = Stub::new();
    other.mode("garbled");
    let garbled = other.driver("outpost-a");
    assert!(matches!(garbled.list(), Err(Error::Driver(_))));
    other.mode("failing");
    assert!(matches!(
        garbled.send(&gone, &Input::Text("x".into())),
        Err(Error::Driver(_))
    ));
    assert!(
        matches!(garbled.close(&gone), Err(Error::Driver(_))),
        "a close that failed is not a close"
    );
    other.mode("no-address");
    assert!(
        matches!(garbled.list(), Err(Error::Driver(_))),
        "a terminal without an address"
    );
}

#[test]
fn an_address_that_the_driver_gives_again_is_a_new_terminal() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let first = hc.open(&open("w-w1")).unwrap();
    stub.finish("t1", &json!({"state": "finished", "exit_code": 1}));
    assert_eq!(hc.observe(0).unwrap().len(), 1);
    hc.close(&first).unwrap();
    assert_eq!(hc.observe(0).unwrap().len(), 1, "what was seen stays seen");

    // The driver restarts and counts from the start again.
    stub.restart_counting();
    let again = hc.open(&open("w-w1")).unwrap();
    assert_eq!(again, first, "the same address, another terminal");
    stub.finish("t1", &json!({"state": "finished", "exit_code": 2}));
    let seen = hc.observe(1).unwrap();
    assert_eq!(seen.len(), 1, "its ending is seen: {seen:?}");
    assert_eq!(seen[0].change, Change::Exited(Exit::Code(2)));
}

#[test]
fn a_terminal_lost_with_its_host_is_not_a_signal_that_was_never_sent() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let lost = hc.open(&open("w-lost")).unwrap();
    stub.finish(
        "t1",
        &json!({"state": "finished", "reason": "host_shutdown", "exit_code": null, "signal": null}),
    );
    let seen = hc.observe(0).unwrap();
    assert_eq!(seen[0].terminal, lost);
    assert_eq!(
        seen[0].change,
        Change::Exited(Exit::Signal("host_shutdown".to_owned()))
    );
}

#[test]
fn the_program_is_started_for_each_call_and_what_it_says_is_read() {
    // A program that answers any call with success and its arguments (`echo` itself prints its version for `--version`, on some systems);
    // `false` fails every call.
    let dir = std::env::temp_dir().join(format!("jidoka-stub-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("says-its-arguments");
    std::fs::write(&program, "#!/bin/sh\necho \"$@\"\n").unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let says = Hc::new(program.to_str().unwrap(), "outpost-a")
        .probe()
        .unwrap();
    drop(std::fs::remove_dir_all(&dir));
    assert_eq!(says.version, "--version");
    assert!(matches!(
        Hc::new("false", "outpost-a").probe(),
        Err(Error::Driver(_))
    ));
}

#[test]
fn what_a_program_says_about_itself_is_observed_when_it_changes() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let terminal = hc.open(&open("w-w1")).unwrap();
    assert_eq!(hc.observe(0).unwrap(), vec![], "nothing said yet");
    let said = |state: &str, msg: &str| json!({"status": {"app": "agent", "kind": "question", "state": state, "msg": msg}});
    stub.finish("t1", &said("blocked", "may I?"));
    let seen = hc.observe(0).unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].terminal, terminal);
    assert_eq!(
        seen[0].change,
        Change::Status {
            state: "blocked".to_owned(),
            message: "may I?".to_owned()
        }
    );
    assert_eq!(hc.observe(1).unwrap(), vec![], "the same status is not new");
    stub.finish("t1", &said("working", ""));
    let later = hc.observe(1).unwrap();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].seq, 2);
    stub.finish("t1", &json!({"state": "finished", "exit_code": 0}));
    assert_eq!(hc.observe(2).unwrap().len(), 1, "and then it ends");
}

#[test]
fn a_terminal_that_ended_is_asked_about_once_however_often_the_list_is_read() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    for name in ["w-a", "w-b", "w-c"] {
        hc.open(&open(name)).unwrap();
    }
    stub.finish("t1", &json!({"state": "finished", "exit_code": 0}));
    stub.finish("t2", &json!({"state": "finished", "exit_code": 1}));
    let first = hc.list().unwrap();
    assert_eq!(stub.gets(), 3, "each is asked about the first time");
    let again = hc.list().unwrap();
    assert_eq!(first, again);
    assert_eq!(
        stub.gets(),
        4,
        "only the one that still runs is asked about again"
    );
    // Once removed, an address may be given to another terminal, which is asked about afresh.
    hc.close(&first[0].id).unwrap();
    hc.list().unwrap();
    stub.restart_counting();
    let reborn = hc.open(&open("w-d")).unwrap();
    assert_eq!(reborn, first[0].id);
    stub.finish("t1", &json!({"state": "finished", "exit_code": 7}));
    let relisted = hc.list().unwrap();
    assert_eq!(
        relisted
            .iter()
            .find(|terminal| terminal.id == reborn)
            .unwrap()
            .name,
        "w-d"
    );
}

#[test]
fn a_blocked_agent_is_answered_by_typing_and_a_finished_terminal_takes_no_input() {
    let stub = Stub::new();
    let hc = stub.driver("outpost-a");
    let terminal = hc.open(&open("w-w1")).unwrap();
    stub.finish(
        "t1",
        &json!({"status": {"app": "agent", "kind": "question", "state": "blocked", "msg": "may I?"}}),
    );
    hc.send(&terminal, &Input::Text("yes".to_owned())).unwrap();
    assert_eq!(
        stub.sent("t1"),
        "send yes\n",
        "typed although the program is blocked"
    );
    stub.finish("t1", &json!({"state": "finished", "exit_code": 0}));
    assert!(matches!(
        hc.send(&terminal, &Input::Text("more".to_owned())),
        Err(Error::NoTerminal(_))
    ));
    assert!(matches!(
        hc.send(&terminal, &Input::Key(Key::Enter)),
        Err(Error::NoTerminal(_))
    ));
}
