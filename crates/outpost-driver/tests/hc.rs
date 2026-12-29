//! The `hc` adapter against a real `hc` server: it starts and ends real terminals, so it runs only when asked
//! (`just itest`).

use jidoka_outpost_driver::Driver;
use jidoka_outpost_driver::hc::Hc;
use jidoka_testkit::driver_conformance;

fn owner() -> String {
    format!("test-{}", std::process::id())
}

#[test]
#[ignore = "requires hc and passwordless sudo for a distinct JIDOKA_TEST_AGENT_USER"]
fn hc_adopts_a_terminal_running_as_the_agents_user() {
    use jidoka_outpost_driver::{Open, State};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    let Ok(user) = std::env::var("JIDOKA_TEST_AGENT_USER") else {
        eprintln!("set JIDOKA_TEST_AGENT_USER to exercise cross-user hc adoption");
        return;
    };
    let owner = format!("{}-agent-user", owner());
    let driver = || Hc::new("hc", &owner).with_agent_user(&user);
    let first = driver();
    first.probe().unwrap();
    let open = Open {
        name: owner.clone(),
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'jidoka account: %s\\n' \"$(id -un)\"; read -r line".into(),
        ],
        cwd: PathBuf::from("/tmp"),
        env: BTreeMap::new(),
        labels: BTreeMap::new(),
    };
    let terminal = first.open(&open).unwrap();
    let restarted = driver();
    let listed = restarted.list();
    let adopted = restarted.open(&open);
    let observed = restarted.observe(0);
    let account = format!("jidoka account: {user}");
    let launched_as_user = (0..100).any(|_| {
        restarted
            .read(&terminal, 10)
            .is_ok_and(|screen| screen.contains(&account))
    });
    restarted.close(&terminal).unwrap();
    assert!(
        listed
            .unwrap()
            .iter()
            .any(|item| item.id == terminal && item.state == State::Running)
    );
    assert_eq!(adopted.unwrap(), terminal);
    assert_eq!(observed.unwrap(), Vec::new());
    assert!(launched_as_user, "the terminal did not run as {user}");
}

#[test]
#[ignore = "needs an hc server on this machine, and starts terminals in it"]
fn hc_conforms_to_the_port() {
    let hc = |args: &[&str]| {
        std::process::Command::new("hc")
            .args(args)
            .output()
            .unwrap();
    };
    driver_conformance(
        || Hc::new("hc", &owner()),
        &["cat"],
        // The screen of a real terminal lags what was sent: read it until the text is there, with no sleeping.
        |driver, terminal, text| {
            for _ in 0..500 {
                if driver
                    .read(terminal, 50)
                    .is_ok_and(|screen| screen.contains(text))
                {
                    break;
                }
            }
        },
        |_, terminal| hc(&["kill", &terminal.0]),
    );
}

#[test]
#[ignore = "needs an hc server on this machine, and starts terminals in it"]
fn hc_observes_a_program_that_ends() {
    use jidoka_outpost_driver::{Change, Exit, Open};
    use std::collections::BTreeMap;

    let hc = Hc::new("hc", &format!("{}-exit", owner()));
    let terminal = hc
        .open(&Open {
            name: format!("jidoka-test-exit-{}", std::process::id()),
            argv: vec!["sh".into(), "-c".into(), "exit 3".into()],
            cwd: std::env::temp_dir(),
            env: BTreeMap::from([("JIDOKA_WORKER".to_owned(), "w1".to_owned())]),
            labels: BTreeMap::new(),
        })
        .unwrap();
    // `hc wait` blocks until the program has stopped, so the test never sleeps.
    let waited = std::process::Command::new("hc")
        .args(["wait", &terminal.0])
        .output()
        .unwrap();
    assert!(waited.status.success(), "{waited:?}");
    let seen = hc.observe(0).unwrap();
    hc.close(&terminal).unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].change, Change::Exited(Exit::Code(3)));
}

#[test]
#[ignore = "needs an hc server on this machine, and starts terminals in it"]
fn hc_observes_what_a_program_says_about_itself() {
    use jidoka_outpost_driver::{Change, Open};
    use std::collections::BTreeMap;

    let hc = Hc::new("hc", &format!("{}-status", owner()));
    let terminal = hc
        .open(&Open {
            name: format!("jidoka-test-status-{}", std::process::id()),
            // OSC 7501: the program says it is blocked on a question ("hi", base64).
            argv: vec![
                "sh".into(),
                "-c".into(),
                r"printf '\033]7501;state=blocked:kind=question:app=probe:msg=aGk=\033\\'; sleep 30".into(),
            ],
            cwd: std::env::temp_dir(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    // The status is on the terminal a moment after it is printed: ask until it is there, with no sleeping.
    let mut seen = Vec::new();
    for _ in 0..2000 {
        seen = hc.observe(0).unwrap();
        if !seen.is_empty() {
            break;
        }
    }
    hc.close(&terminal).unwrap();
    assert_eq!(
        seen.first().map(|observation| observation.change.clone()),
        Some(Change::Status {
            state: "blocked".to_owned(),
            message: "hi".to_owned()
        })
    );
}

#[test]
#[ignore = "needs an hc server on this machine, and starts terminals in it"]
fn hc_types_an_answer_to_a_program_that_is_blocked() {
    use jidoka_outpost_driver::{Input, Open};
    use std::collections::BTreeMap;

    let hc = Hc::new("hc", &format!("{}-answer", owner()));
    let terminal = hc
        .open(&Open {
            name: format!("jidoka-test-answer-{}", std::process::id()),
            // The program says it is blocked on a question, reads a line and shows it.
            argv: vec![
                "sh".into(),
                "-c".into(),
                r"printf '\033]7501;state=blocked:kind=question:app=probe:msg=aGk=\033\\'; read line; echo got:$line; sleep 30".into(),
            ],
            cwd: std::env::temp_dir(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    // It is blocked once its status shows: ask until it does, with no sleeping.
    for _ in 0..2000 {
        if !hc.observe(0).unwrap().is_empty() {
            break;
        }
    }
    hc.send(&terminal, &Input::Text("yes".to_owned())).unwrap();
    let mut screen = String::new();
    for _ in 0..2000 {
        screen = hc.read(&terminal, 20).unwrap();
        if screen.contains("got:yes") {
            break;
        }
    }
    hc.close(&terminal).unwrap();
    assert!(screen.contains("got:yes"), "{screen}");
}
