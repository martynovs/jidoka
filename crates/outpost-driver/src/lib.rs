//! The terminal-driver port: the seven operations that every adapter (`hc`, Rex, Orca) can honour, and an Outpost needs to run and watch
//! an Agent in a terminal. Anything more is an optional capability that an adapter advertises. The port is blocking, as the store ports
//! are: a shell that is asynchronous runs a call on a thread of its own.
//!
//! An Agent's state is what it reports in its terminal and how it exited; no hook is written into an Agent's configuration.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// The durable address of a terminal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TerminalId(pub String);

/// How a program ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// The program's exit code.
    Code(i32),
    /// The name of the signal that ended it.
    Signal(String),
}

/// Whether a terminal's program runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// The program runs.
    Running,
    /// The program ended.
    Exited(Exit),
}

/// What a terminal is opened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    /// A unique name. Opening a name that is in use returns that terminal and starts no second program, so a retry after an unknown
    /// outcome cannot start a second Agent.
    pub name: String,
    /// The program and its arguments: an argument list, not a shell line.
    pub argv: Vec<String>,
    /// The directory it runs in.
    pub cwd: PathBuf,
    /// Environment on top of the driver's own.
    pub env: BTreeMap<String, String>,
    /// The Outpost's own labels (Worker, Job, Command id), kept with the terminal.
    pub labels: BTreeMap<String, String>,
}

/// A terminal as a listing shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    /// Its address.
    pub id: TerminalId,
    /// The name it was opened with.
    pub name: String,
    /// The labels it was opened with.
    pub labels: BTreeMap<String, String>,
    /// The directory its program runs in.
    pub cwd: PathBuf,
    /// Whether its program runs.
    pub state: State,
}

/// A key that can be pressed in a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Enter.
    Enter,
    /// Escape.
    Escape,
    /// The interrupt key (Ctrl-C).
    Interrupt,
}

/// What can be sent to a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Text, pasted as one piece and submitted: a long Brief is not typed.
    Text(String),
    /// A named key.
    Key(Key),
}

/// A change in a terminal that an Outpost observes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// The program ended.
    Exited(Exit),
    /// The program reported a status in its terminal (OSC 7501): its state and a message.
    Status {
        /// What the program says it is doing: working, waiting, done.
        state: String,
        /// What it says about it.
        message: String,
    },
}

/// A change, with its place in the driver's own stream of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// Its place, counted from 1.
    pub seq: u64,
    /// The terminal it is about.
    pub terminal: TerminalId,
    /// What changed.
    pub change: Change,
}

/// Which driver this is and whether it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// The driver's name.
    pub driver: String,
    /// Its version.
    pub version: String,
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// There is no such terminal.
    #[error("no terminal {0}")]
    NoTerminal(String),
    /// The driver failed or cannot be reached.
    #[error("driver: {0}")]
    Driver(String),
}

/// The seven operations.
pub trait Driver: Send + Sync {
    /// Say which driver this is and whether it answers.
    ///
    /// # Errors
    /// [`Error::Driver`] when it cannot be reached.
    fn probe(&self) -> Result<Probe, Error>;

    /// Open a terminal and start the program, or return the terminal that already has `open.name`.
    ///
    /// # Errors
    /// [`Error::Driver`] when the program cannot be started.
    fn open(&self, open: &Open) -> Result<TerminalId, Error>;

    /// The terminals, whoever opened them: an Outpost filters by its own labels to adopt after a restart.
    ///
    /// # Errors
    /// [`Error::Driver`] when the driver fails.
    fn list(&self) -> Result<Vec<Terminal>, Error>;

    /// Send input to a terminal.
    ///
    /// # Errors
    /// [`Error::NoTerminal`] or [`Error::Driver`].
    fn send(&self, terminal: &TerminalId, input: &Input) -> Result<(), Error>;

    /// The last `lines` lines of a terminal's screen and scrollback.
    ///
    /// # Errors
    /// [`Error::NoTerminal`] or [`Error::Driver`].
    fn read(&self, terminal: &TerminalId, lines: usize) -> Result<String, Error>;

    /// The changes after a cursor, in order. An Outpost takes a fresh listing to reconcile after a stretch it missed.
    ///
    /// # Errors
    /// [`Error::Driver`] when the driver fails.
    fn observe(&self, after: u64) -> Result<Vec<Observation>, Error>;

    /// End the program and remove the terminal. Closing a terminal that is gone is not an error.
    ///
    /// # Errors
    /// [`Error::Driver`] when the driver fails.
    fn close(&self, terminal: &TerminalId) -> Result<(), Error>;
}

pub mod hc;
