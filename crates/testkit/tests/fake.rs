//! The fake driver, against the port's contract and as a test double.

use std::collections::BTreeMap;
use std::path::PathBuf;

use jidoka_outpost_driver::{Change, Driver, Exit, Input, Open, State};
use jidoka_testkit::{FakeDriver, driver_conformance};

fn open(name: &str) -> Open {
    Open {
        name: name.to_owned(),
        argv: vec!["agent".to_owned(), "--resume".to_owned()],
        cwd: PathBuf::from("/work"),
        env: BTreeMap::new(),
        labels: BTreeMap::new(),
    }
}

#[test]
fn the_fake_driver_conforms() {
    driver_conformance(
        FakeDriver::default,
        &["cat"],
        |_, _, _| {},
        |driver, terminal| driver.exit(terminal, Exit::Code(0)),
    );
}

#[test]
fn a_test_says_what_the_programs_do() {
    let driver = FakeDriver::default();
    let terminal = driver.open(&open("worker-1")).unwrap();
    assert_eq!(driver.started(), 1);
    driver.open(&open("worker-1")).unwrap();
    assert_eq!(driver.started(), 1);
    assert_eq!(
        driver.argv(&terminal),
        Some(vec!["agent".to_owned(), "--resume".to_owned()])
    );
    assert_eq!(
        driver.argv(&jidoka_outpost_driver::TerminalId("x".into())),
        None
    );

    driver
        .send(&terminal, &Input::Text("a Brief".to_owned()))
        .unwrap();
    assert_eq!(driver.sent(&terminal), [Input::Text("a Brief".to_owned())]);
    assert_eq!(driver.read(&terminal, 5).unwrap(), "a Brief");

    driver.report(&terminal, "working", "starting");
    driver.exit(&terminal, Exit::Code(0));
    let seen = driver.observe(0).unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].seq, 1);
    assert!(matches!(&seen[0].change, Change::Status { state, .. } if state == "working"));
    assert_eq!(seen[1].change, Change::Exited(Exit::Code(0)));
    assert_eq!(driver.observe(1).unwrap().len(), 1);
    assert_eq!(
        driver.list().unwrap()[0].state,
        State::Exited(Exit::Code(0))
    );
}

#[test]
fn an_unknown_terminal_changes_nothing() {
    let driver = FakeDriver::default();
    driver.exit(
        &jidoka_outpost_driver::TerminalId("nothing".into()),
        Exit::Code(1),
    );
    assert_eq!(driver.observe(0).unwrap().len(), 0);
    assert_eq!(
        driver.sent(&jidoka_outpost_driver::TerminalId("nothing".into())),
        vec![]
    );
}
