//! Fakes for the ports, for tests.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a conformance suite that is a library: a failed check is a panic"
)]

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use jidoka_outpost_driver::{
    Change, Driver, Error, Exit, Input, Key, Observation, Open, Probe, State, Terminal, TerminalId,
};

/// A terminal driver in memory: it starts no program. A test says what the programs do.
#[derive(Default)]
pub struct FakeDriver {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    terminals: BTreeMap<TerminalId, Fake>,
    observations: Vec<Observation>,
    opened: u64,
}

struct Fake {
    terminal: Terminal,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    sent: Vec<Input>,
}

impl FakeDriver {
    fn guard(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many programs were started: a repeated open of one name adds none.
    #[must_use]
    pub fn started(&self) -> u64 {
        self.guard().opened
    }

    /// The argument list a terminal was opened with.
    #[must_use]
    pub fn argv(&self, terminal: &TerminalId) -> Option<Vec<String>> {
        self.guard()
            .terminals
            .get(terminal)
            .map(|fake| fake.argv.clone())
    }

    /// The environment a terminal was opened with.
    #[must_use]
    pub fn env(&self, terminal: &TerminalId) -> Option<BTreeMap<String, String>> {
        self.guard()
            .terminals
            .get(terminal)
            .map(|fake| fake.env.clone())
    }

    /// What was sent to a terminal, in order.
    #[must_use]
    pub fn sent(&self, terminal: &TerminalId) -> Vec<Input> {
        self.guard()
            .terminals
            .get(terminal)
            .map_or_else(Vec::new, |fake| fake.sent.clone())
    }

    /// The program of a terminal ends.
    pub fn exit(&self, terminal: &TerminalId, exit: Exit) {
        let mut inner = self.guard();
        if let Some(fake) = inner.terminals.get_mut(terminal) {
            fake.terminal.state = State::Exited(exit.clone());
            Self::observe_change(&mut inner, terminal, Change::Exited(exit));
        }
    }

    /// The program of a terminal reports a status.
    pub fn report(&self, terminal: &TerminalId, state: &str, message: &str) {
        let mut inner = self.guard();
        Self::observe_change(
            &mut inner,
            terminal,
            Change::Status {
                state: state.to_owned(),
                message: message.to_owned(),
            },
        );
    }

    fn observe_change(inner: &mut Inner, terminal: &TerminalId, change: Change) {
        let seq = u64::try_from(inner.observations.len()).unwrap() + 1;
        inner.observations.push(Observation {
            seq,
            terminal: terminal.clone(),
            change,
        });
    }
}

impl Driver for FakeDriver {
    fn probe(&self) -> Result<Probe, Error> {
        Ok(Probe {
            driver: "fake".to_owned(),
            version: "0".to_owned(),
        })
    }

    fn open(&self, open: &Open) -> Result<TerminalId, Error> {
        let mut inner = self.guard();
        if let Some(fake) = inner
            .terminals
            .values()
            .find(|fake| fake.terminal.name == open.name && fake.terminal.state == State::Running)
        {
            return Ok(fake.terminal.id.clone());
        }
        inner.opened += 1;
        let id = TerminalId(format!("t{}", inner.opened));
        inner.terminals.insert(
            id.clone(),
            Fake {
                terminal: Terminal {
                    id: id.clone(),
                    name: open.name.clone(),
                    labels: open.labels.clone(),
                    cwd: open.cwd.clone(),
                    state: State::Running,
                },
                argv: open.argv.clone(),
                env: open.env.clone(),
                sent: Vec::new(),
            },
        );
        Ok(id)
    }

    fn list(&self) -> Result<Vec<Terminal>, Error> {
        Ok(self
            .guard()
            .terminals
            .values()
            .map(|fake| fake.terminal.clone())
            .collect())
    }

    fn send(&self, terminal: &TerminalId, input: &Input) -> Result<(), Error> {
        let mut inner = self.guard();
        let fake = inner
            .terminals
            .get_mut(terminal)
            .ok_or_else(|| Error::NoTerminal(terminal.0.clone()))?;
        fake.sent.push(input.clone());
        Ok(())
    }

    fn read(&self, terminal: &TerminalId, lines: usize) -> Result<String, Error> {
        let inner = self.guard();
        let fake = inner
            .terminals
            .get(terminal)
            .ok_or_else(|| Error::NoTerminal(terminal.0.clone()))?;
        let screen: Vec<String> = fake
            .sent
            .iter()
            .filter_map(|input| match input {
                Input::Text(text) => Some(text.clone()),
                Input::Key(_) => None,
            })
            .collect();
        let start = screen.len().saturating_sub(lines);
        Ok(screen.get(start..).unwrap_or_default().join("\n"))
    }

    fn observe(&self, after: u64) -> Result<Vec<Observation>, Error> {
        Ok(self
            .guard()
            .observations
            .iter()
            .filter(|observation| observation.seq > after)
            .cloned()
            .collect())
    }

    fn close(&self, terminal: &TerminalId) -> Result<(), Error> {
        self.guard().terminals.remove(terminal);
        Ok(())
    }
}

/// The checks that every [`Driver`] must pass, written once. The program must echo what it is sent (`cat`); `settle` waits, for a driver
/// whose screen lags, until a terminal shows the text sent, and `end` makes the program of a terminal end.
///
/// # Panics
/// When the driver answers differently from the port's contract.
pub fn driver_conformance<D: Driver>(
    make: impl Fn() -> D,
    program: &[&str],
    settle: impl Fn(&D, &TerminalId, &str),
    end: impl Fn(&D, &TerminalId),
) {
    let driver = make();
    let probe = driver.probe().unwrap();
    assert_ne!(probe.driver, "");

    let open = Open {
        name: "worker-1".to_owned(),
        argv: program.iter().map(|part| (*part).to_owned()).collect(),
        cwd: std::env::temp_dir(),
        env: BTreeMap::new(),
        labels: BTreeMap::from([("worker".to_owned(), "w1".to_owned())]),
    };
    let first = driver.open(&open).unwrap();
    let again = driver.open(&open).unwrap();
    assert_eq!(first, again, "a name in use returns its terminal");
    let listed = driver.list().unwrap();
    let ours: Vec<_> = listed
        .iter()
        .filter(|terminal| terminal.labels.get("worker").map(String::as_str) == Some("w1"))
        .collect();
    assert_eq!(ours.len(), 1, "a retried open starts no second program");
    assert_eq!(ours[0].id, first);
    assert_eq!(ours[0].name, "worker-1");
    assert_eq!(ours[0].state, State::Running);

    assert!(matches!(
        driver.send(&TerminalId("nothing".to_owned()), &Input::Key(Key::Enter)),
        Err(Error::NoTerminal(_))
    ));
    assert!(matches!(
        driver.read(&TerminalId("nothing".to_owned()), 5),
        Err(Error::NoTerminal(_))
    ));
    for text in ["hello", "- a bullet that is not a flag", "--force"] {
        driver.send(&first, &Input::Text(text.to_owned())).unwrap();
        settle(&driver, &first, text);
        assert!(
            driver.read(&first, 50).unwrap().contains(text),
            "the screen shows what was sent: {text}"
        );
    }
    driver.send(&first, &Input::Key(Key::Enter)).unwrap();

    assert_eq!(
        driver.observe(0).unwrap(),
        vec![],
        "a program that runs has not changed"
    );
    end(&driver, &first);
    let seen = driver.observe(0).unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].terminal, first);
    assert!(matches!(seen[0].change, Change::Exited(_)));
    assert_eq!(
        driver.observe(seen[0].seq).unwrap(),
        vec![],
        "nothing after the last"
    );
    assert!(matches!(
        driver
            .list()
            .unwrap()
            .iter()
            .find(|terminal| terminal.id == first)
            .map(|terminal| terminal.state.clone()),
        Some(State::Exited(_))
    ));

    let reopened = driver.open(&open).unwrap();
    assert_ne!(
        reopened, first,
        "a name whose program ended is free: a new program starts"
    );
    driver.close(&reopened).unwrap();
    driver.close(&reopened).unwrap();
    driver.close(&first).unwrap();
    assert!(
        driver
            .list()
            .unwrap()
            .iter()
            .all(|terminal| terminal.id != reopened && terminal.id != first),
        "a closed terminal is gone"
    );
}
