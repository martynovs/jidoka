//! The adapter for `hc` (herdr-core, the herdr server), through its command line: terminals that stay alive, started from an argument
//! list, addressed durably, and labelled.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

use crate::cli::CommandLine;
pub use crate::cli::{Cli, CliError, Output};
use crate::{
    Change, Driver, Error, Exit, Input, Key, Observation, Open, Probe, State, Terminal, TerminalId,
};

/// A label that marks the terminals of one Outpost, so that it lists and observes only its own.
const OWNER: &str = "jidoka-outpost";

/// The `hc` driver of one Outpost.
pub struct Hc {
    cli: CommandLine,
    owner: String,
    observed: Mutex<Observed>,
}

#[derive(Default)]
struct Observed {
    finished: Vec<String>,
    /// The status each live terminal last reported: its state and its message.
    statuses: BTreeMap<String, (String, String)>,
    log: Vec<Observation>,
    last_seq: u64,
    /// A terminal whose program ended does not change again: what `hc get` said of it, so that listing asks only about the others.
    ended: BTreeMap<String, Terminal>,
}

impl Observed {
    /// Add a change to the log, with the next place in it.
    fn record(&mut self, address: &str, change: Change) {
        self.last_seq += 1;
        self.log.push(Observation {
            seq: self.last_seq,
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
        Self::from_cli(CommandLine::new(program.into()), owner)
    }

    /// The driver that calls `hc` through `cli`.
    #[must_use]
    pub fn with(cli: Box<dyn Cli>, owner: &str) -> Self {
        Self::from_cli(CommandLine::Injected(cli), owner)
    }

    /// Run the real CLI noninteractively as the Agents' OS user.
    #[must_use]
    pub fn with_agent_user(mut self, user: &str) -> Self {
        self.cli.set_agent_user(user);
        self
    }

    fn from_cli(cli: CommandLine, owner: &str) -> Self {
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
        listing
            .get("terminals")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| driver("hc listed terminals without a terminal array"))
    }

    fn existing(&self, open: &Open) -> Result<Option<TerminalId>, Error> {
        for summary in self.terminals()? {
            if summary.get("name").and_then(Value::as_str) != Some(open.name.as_str()) {
                continue;
            }
            let live = summary.get("state").and_then(Value::as_str) == Some("live");
            if open.labels.contains_key("preparation") {
                let terminal = self.terminal(&summary)?;
                if terminal.labels == open.labels && terminal.cwd == open.cwd {
                    return Ok(Some(terminal.id));
                }
                if live {
                    return Err(driver("hc terminal belongs to a different launch"));
                }
            } else if live {
                let address = summary
                    .get("address")
                    .and_then(Value::as_str)
                    .ok_or_else(|| driver("a terminal without an address"))?;
                return Ok(Some(TerminalId(address.to_owned())));
            }
        }
        Ok(None)
    }

    fn start(&self, arguments: &[&str]) -> Result<TerminalId, Error> {
        let output = self.cli.call(arguments).map_err(CliError::opening)?;
        let reply: Value = serde_json::from_str(&output.stdout)
            .map_err(|error| Error::UnconfirmedOpen(format!("unreadable hc run reply: {error}")))?;
        if !output.success {
            if reply.pointer("/error/kind").and_then(Value::as_str) == Some("name_taken") {
                return Err(driver("hc run: name already in use"));
            }
            return Err(Error::UnconfirmedOpen(
                "hc run failed without confirming launch".to_owned(),
            ));
        }
        reply
            .get("address")
            .and_then(Value::as_str)
            .filter(|address| !address.trim().is_empty())
            .map(|address| TerminalId(address.to_owned()))
            .ok_or_else(|| Error::UnconfirmedOpen("hc returned no terminal address".to_owned()))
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

#[test]
fn the_agents_runtime_must_answer_even_when_the_program_is_installed() {
    let cli = crate::cli::ProbeCli {
        initial: &["--version"],
        answer: "hc 1".to_owned(),
    };
    let hc = Hc::from_cli(CommandLine::Managed("agents", Box::new(cli)), "owner");
    assert!(matches!(
        hc.probe(),
        Err(Error::Driver(why)) if why.contains("start the hc runtime") && why.contains("agents") && why.contains("ls --all")
    ));
    let invalid_user = Hc::new("hc", "owner").with_agent_user("bad\0user");
    assert!(matches!(
        invalid_user.probe(),
        Err(Error::Driver(why)) if why.contains("noninteractive sudo")
    ));
}

impl Driver for Hc {
    fn probe(&self) -> Result<Probe, Error> {
        let text = self.run(&["--version"])?;
        if let Some(user) = self.cli.agent_user() {
            self.terminals().map_err(|error| {
                driver(format!(
                    "start the hc runtime for Agents’ OS user {user:?}: {error}"
                ))
            })?;
        }
        Ok(Probe {
            driver: "hc".to_owned(),
            version: text.trim().trim_start_matches("hc ").to_owned(),
        })
    }

    fn open(&self, open: &Open) -> Result<TerminalId, Error> {
        if let Some(id) = self
            .existing(open)
            .map_err(|error| Error::OpenNotStarted(error.to_string()))?
        {
            return Ok(id);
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
        self.start(&arguments)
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

    fn acknowledge_exit(&self, terminal: &TerminalId) -> Result<(), Error> {
        self.observed
            .lock()
            .map_err(driver)?
            .log
            .retain(|entry| entry.terminal != *terminal);
        Ok(())
    }

    fn close(&self, terminal: &TerminalId) -> Result<(), Error> {
        // A terminal that is gone is closed all the same; any other failure is the caller's to retry.
        for step in ["kill", "rm"] {
            match self
                .run(&[step, &terminal.0, "--json"])
                .map_err(|e| missing(terminal, e))
            {
                Ok(_) | Err(Error::NoTerminal(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let mut observed = self.observed.lock().map_err(driver)?;
        observed.finished.retain(|id| id != &terminal.0);
        observed.ended.remove(&terminal.0);
        observed.statuses.remove(&terminal.0);
        Ok(())
    }
}

fn missing(terminal: &TerminalId, error: Error) -> Error {
    match error {
        Error::Driver(message)
            if message.starts_with("hc ")
                && (message.contains("not_found")
                    || message.contains("no terminal")
                    || message.split_once(": ").is_some_and(|(_, text)| {
                        serde_json::from_str::<Value>(text).is_ok_and(|reply| {
                            reply.pointer("/error/kind").and_then(Value::as_str) == Some("finished")
                        })
                    })) =>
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
