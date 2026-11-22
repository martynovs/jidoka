//! The adapter for `hc` (herdr-core, the herdr server), through its command line: terminals that stay alive, started from an argument
//! list, addressed durably, and labelled.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use serde_json::Value;

use crate::{
    Change, Driver, Error, Exit, Input, Key, Observation, Open, Probe, State, Terminal, TerminalId,
};

/// A label that marks the terminals of one Outpost, so that it lists and observes only its own.
const OWNER: &str = "jidoka-outpost";

/// What a call of the `hc` command line came to.
pub struct Output {
    /// Whether it exited with success.
    pub success: bool,
    /// What it printed.
    pub stdout: String,
    /// What it printed as errors.
    pub stderr: String,
}

/// The `hc` command line, as the adapter calls it: the program starts a process, and a test can answer in memory.
pub trait Cli: Send + Sync {
    /// Call `hc` with the arguments.
    ///
    /// # Errors
    /// A message when the call could not be made at all.
    fn call(&self, arguments: &[&str]) -> Result<Output, String>;
}

/// The `hc` program, started for each call.
struct Program(PathBuf);

impl Cli for Program {
    fn call(&self, arguments: &[&str]) -> Result<Output, String> {
        let output = Command::new(&self.0)
            .args(arguments)
            .output()
            .map_err(|error| format!("{}: {error}", self.0.display()))?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// The `hc` driver of one Outpost.
pub struct Hc {
    cli: Box<dyn Cli>,
    owner: String,
    observed: Mutex<Observed>,
}

#[derive(Default)]
struct Observed {
    finished: Vec<String>,
    /// The status each live terminal last reported: its state and its message.
    statuses: BTreeMap<String, (String, String)>,
    log: Vec<Observation>,
    /// A terminal whose program ended does not change again: what `hc get` said of it, so that listing asks only about the others.
    ended: BTreeMap<String, Terminal>,
}

impl Observed {
    /// Add a change to the log, with the next place in it.
    fn record(&mut self, address: &str, change: Change) {
        let seq = u64::try_from(self.log.len()).unwrap_or(u64::MAX) + 1;
        self.log.push(Observation {
            seq,
            terminal: TerminalId(address.to_owned()),
            change,
        });
    }
}

fn driver(message: impl std::fmt::Display) -> Error {
    Error::Driver(message.to_string())
}

impl Hc {
    /// The driver that runs `program` (`hc`), for the terminals marked as `owner`'s.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, owner: &str) -> Self {
        Self::with(Box::new(Program(program.into())), owner)
    }

    /// The driver that calls `hc` through `cli`.
    #[must_use]
    pub fn with(cli: Box<dyn Cli>, owner: &str) -> Self {
        Self {
            cli,
            owner: owner.to_owned(),
            observed: Mutex::new(Observed::default()),
        }
    }

    fn run(&self, arguments: &[&str]) -> Result<String, Error> {
        let output = self.cli.call(arguments).map_err(driver)?;
        let text = output.stdout;
        if output.success {
            Ok(text)
        } else {
            Err(driver(format!(
                "hc {}: {}{}",
                arguments.first().copied().unwrap_or(""),
                text.trim(),
                output.stderr.trim()
            )))
        }
    }

    fn json(&self, arguments: &[&str]) -> Result<Value, Error> {
        let text = self.run(arguments)?;
        serde_json::from_str(&text)
            .map_err(|error| driver(format!("hc answered {text:?}: {error}")))
    }

    fn mine(&self) -> String {
        format!("{OWNER}={}", self.owner)
    }

    /// The terminals this Outpost owns, finished ones too.
    fn terminals(&self) -> Result<Vec<Value>, Error> {
        let mine = self.mine();
        let listing = self.json(&["ls", "--all", "--json", "--label", &mine])?;
        Ok(listing
            .get("terminals")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    fn terminal(&self, summary: &Value) -> Result<Terminal, Error> {
        let address = summary
            .get("address")
            .and_then(Value::as_str)
            .ok_or_else(|| driver("a terminal without an address"))?;
        let finished = summary.get("state").and_then(Value::as_str) == Some("finished");
        let name = summary
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if finished
            && let Some(known) = self.observed.lock().map_err(driver)?.ended.get(address)
            && known.name == name
        {
            return Ok(known.clone());
        }
        let detail = self.json(&["get", address, "--json"])?;
        let labels =
            detail
                .get("labels")
                .and_then(Value::as_object)
                .map_or_else(BTreeMap::new, |labels| {
                    labels
                        .iter()
                        .filter(|(key, _)| key.as_str() != OWNER)
                        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                        .collect()
                });
        let terminal = Terminal {
            id: TerminalId(address.to_owned()),
            name: summary
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            labels,
            cwd: PathBuf::from(
                summary
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            state: state_of(&detail),
        };
        if matches!(terminal.state, State::Exited(_)) {
            self.observed
                .lock()
                .map_err(driver)?
                .ended
                .insert(address.to_owned(), terminal.clone());
        }
        Ok(terminal)
    }
}

fn state_of(detail: &Value) -> State {
    if detail.get("state").and_then(Value::as_str) != Some("finished") {
        return State::Running;
    }
    if let Some(code) = detail.get("exit_code").and_then(Value::as_i64) {
        return State::Exited(Exit::Code(i32::try_from(code).unwrap_or(i32::MAX)));
    }
    let signal = detail
        .get("signal")
        .and_then(Value::as_i64)
        .map(|signal| signal.to_string())
        .or_else(|| {
            detail
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".to_owned());
    State::Exited(Exit::Signal(signal))
}

impl Driver for Hc {
    fn probe(&self) -> Result<Probe, Error> {
        let text = self.run(&["--version"])?;
        Ok(Probe {
            driver: "hc".to_owned(),
            version: text.trim().trim_start_matches("hc ").to_owned(),
        })
    }

    fn open(&self, open: &Open) -> Result<TerminalId, Error> {
        for summary in self.terminals()? {
            let live = summary.get("state").and_then(Value::as_str) == Some("live");
            let address = summary.get("address").and_then(Value::as_str);
            if let (true, Some(address), true) = (
                live,
                address,
                summary.get("name").and_then(Value::as_str) == Some(open.name.as_str()),
            ) {
                return Ok(TerminalId(address.to_owned()));
            }
        }
        let mine = self.mine();
        let cwd = open.cwd.display().to_string();
        let labels: Vec<String> = open
            .labels
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let mut arguments: Vec<&str> = vec![
            "run",
            "--bg",
            "--json",
            "--no-parent",
            "--outlive-parent",
            "--name",
            &open.name,
            "--cwd",
            &cwd,
            "--label",
            &mine,
        ];
        for label in &labels {
            arguments.push("--label");
            arguments.push(label);
        }
        // The terminal has no environment option: `env` sets it for the program.
        let environment: Vec<String> = open.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        arguments.push("--");
        if !environment.is_empty() {
            arguments.push("env");
            arguments.extend(environment.iter().map(String::as_str));
        }
        arguments.extend(open.argv.iter().map(String::as_str));
        let started = self.json(&arguments)?;
        started
            .get("address")
            .and_then(Value::as_str)
            .map(|address| TerminalId(address.to_owned()))
            .ok_or_else(|| {
                driver(format!(
                    "hc started a terminal without an address: {started}"
                ))
            })
    }

    fn list(&self) -> Result<Vec<Terminal>, Error> {
        let summaries = self.terminals()?;
        let present: Vec<&str> = summaries
            .iter()
            .filter_map(|summary| summary.get("address").and_then(Value::as_str))
            .collect();
        self.observed
            .lock()
            .map_err(driver)?
            .ended
            .retain(|address, _| present.contains(&address.as_str()));
        summaries
            .iter()
            .map(|summary| self.terminal(summary))
            .collect()
    }

    fn send(&self, terminal: &TerminalId, input: &Input) -> Result<(), Error> {
        let result = match input {
            // `--force`: a Worker that is blocked on a question is answered by typing, which hc refuses without it.
            Input::Text(text) => self.run(&["send", &terminal.0, "--force", "--", text]),
            Input::Key(key) => {
                let name = match key {
                    Key::Enter => "enter",
                    Key::Escape => "esc",
                    Key::Interrupt => "ctrl+c",
                };
                self.run(&["keys", &terminal.0, name])
            }
        };
        result.map(drop).map_err(|error| missing(terminal, error))
    }

    fn read(&self, terminal: &TerminalId, lines: usize) -> Result<String, Error> {
        let screen = self
            .run(&["read", &terminal.0])
            .map_err(|error| missing(terminal, error))?;
        let all: Vec<&str> = screen.lines().collect();
        Ok(all
            .get(all.len().saturating_sub(lines)..)
            .unwrap_or_default()
            .join("\n"))
    }

    fn observe(&self, after: u64) -> Result<Vec<Observation>, Error> {
        let mut observed = self.observed.lock().map_err(driver)?;
        let terminals = self.terminals()?;
        // A terminal that is gone is forgotten, so that the address a restarted driver gives again to another is a new terminal.
        let present: Vec<&str> = terminals
            .iter()
            .filter_map(|summary| summary.get("address").and_then(Value::as_str))
            .collect();
        observed
            .finished
            .retain(|seen| present.contains(&seen.as_str()));
        observed
            .statuses
            .retain(|seen, _| present.contains(&seen.as_str()));
        for summary in terminals {
            let Some(address) = summary.get("address").and_then(Value::as_str) else {
                continue;
            };
            match summary.get("state").and_then(Value::as_str) {
                Some("finished") if !observed.finished.iter().any(|seen| seen == address) => {
                    let detail = self.json(&["get", address, "--json"])?;
                    if let State::Exited(exit) = state_of(&detail) {
                        observed.finished.push(address.to_owned());
                        observed.record(address, Change::Exited(exit));
                    }
                }
                Some("live") => {
                    let detail = self.json(&["get", address, "--json"])?;
                    if let Some(status) = status_of(&detail)
                        && observed.statuses.get(address) != Some(&status)
                    {
                        observed.statuses.insert(address.to_owned(), status.clone());
                        let (state, message) = status;
                        observed.record(address, Change::Status { state, message });
                    }
                }
                _ => {}
            }
        }
        Ok(observed
            .log
            .iter()
            .filter(|observation| observation.seq > after)
            .cloned()
            .collect())
    }

    fn close(&self, terminal: &TerminalId) -> Result<(), Error> {
        // A terminal that is gone is closed all the same; any other failure is the caller's to retry.
        for step in ["kill", "rm"] {
            match self
                .run(&[step, &terminal.0])
                .map_err(|e| missing(terminal, e))
            {
                Ok(_) | Err(Error::NoTerminal(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

fn missing(terminal: &TerminalId, error: Error) -> Error {
    match error {
        Error::Driver(message)
            if message.contains("not_found")
                || message.contains("no terminal")
                || message.contains(r#""kind":"finished""#) =>
        {
            Error::NoTerminal(terminal.0.clone())
        }
        other => other,
    }
}

/// The status a live terminal's program reported about itself, as `hc get` shows it.
fn status_of(detail: &Value) -> Option<(String, String)> {
    let status = detail.get("status")?;
    let state = status.get("state")?.as_str()?.to_owned();
    let message = status
        .get("msg")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some((state, message))
}
