//! A stand-in for the `hc` command line that keeps its terminals in memory and answers in the JSON that `hc` 0.1.20 prints
//! (`hc ls --all --json`, `hc get <t> --json`, `hc run --bg --json`). A test ends a program by editing its record.

#![expect(
    clippy::unnecessary_wraps,
    clippy::indexing_slicing,
    clippy::format_push_string,
    clippy::assigning_clones,
    reason = "a stand-in in the shape of the real call, whose arguments a test chooses: a bad index is a failed test"
)]
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use jidoka_outpost_driver::hc::{Cli, CliError, Output};
use serde_json::{Value, json};

#[derive(Default)]
struct Inner {
    terminals: BTreeMap<String, Value>,
    sent: BTreeMap<String, String>,
    count: u64,
    mode: String,
    gets: usize,
}

/// The stand-in.
#[derive(Default)]
pub struct Fake(Mutex<Inner>);

fn answer(stdout: &str) -> Result<Output, CliError> {
    Ok(Output {
        success: true,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    })
}

fn fail(code_stdout: &str, stderr: &str) -> Result<Output, CliError> {
    Ok(Output {
        success: false,
        stdout: code_stdout.to_owned(),
        stderr: stderr.to_owned(),
    })
}

fn missing(address: &str) -> Result<Output, CliError> {
    fail(
        &format!(
            "{}\n",
            json!({"error": {"hint": "see `hc ls --all`", "kind": "not_found", "message": format!("no terminal \"{address}\"")}})
        ),
        "",
    )
}

fn summary(terminal: &Value) -> Value {
    let field = |name: &str| terminal.get(name).cloned().unwrap_or(Value::Null);
    json!({
        "address": field("address"), "agent": field("agent"), "cwd": field("cwd"),
        "name": field("name"), "state": field("state"), "turn": field("turn"),
    })
}

impl Fake {
    fn guard(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Make the stand-in answer as a broken `hc` would.
    pub fn mode(&self, mode: &str) {
        self.guard().mode = mode.to_owned();
    }

    /// The record of a terminal, as `hc get` prints it.
    pub fn record(&self, address: &str) -> String {
        self.guard()
            .terminals
            .get(address)
            .map_or_else(String::new, ToString::to_string)
    }

    /// What was sent to a terminal, a line for each send or key.
    pub fn sent(&self, address: &str) -> String {
        self.guard().sent.get(address).cloned().unwrap_or_default()
    }

    /// The program of a terminal ends: `changes` are fields of its record.
    pub fn finish(&self, address: &str, changes: &Value) {
        let mut inner = self.guard();
        let record = inner.terminals.get_mut(address).unwrap();
        for (key, value) in changes.as_object().unwrap() {
            record[key] = value.clone();
        }
    }

    /// How many times `hc get` was called.
    pub fn gets(&self) -> usize {
        self.guard().gets
    }

    /// The host restarts and counts addresses from the start again.
    pub fn restart_counting(&self) {
        self.guard().count = 0;
    }
}

impl Cli for Fake {
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError> {
        let mut inner = self.guard();
        match inner.mode.as_str() {
            "garbled" => return answer("not json\n"),
            "failing" => return fail("", "broken\n"),
            "no-address" => return answer("{\"terminals\":[{\"state\":\"live\"}]}\n"),
            _ => {}
        }
        let Some((command, rest)) = arguments.split_first() else {
            return fail("", "stub hc: no command\n");
        };
        match *command {
            "--version" => answer("hc 0.0.0-stub\n"),
            "run" if inner.mode == "spawn-failed" => Err(CliError::Spawn("hc missing".to_owned())),
            "run" => start(&mut inner, rest),
            "ls" => list(&inner, rest),
            "get" => {
                inner.gets += 1;
                with_terminal(&inner, rest, |record| answer(&format!("{record}\n")))
            }
            "send" => send(&mut inner, rest),
            "keys" => {
                let address = rest.first().copied().unwrap_or_default();
                if let Some(refused) = refuse_input(&inner, address, false) {
                    return refused;
                }
                let key = rest.get(1).copied().unwrap_or_default();
                inner
                    .sent
                    .entry(address.to_owned())
                    .or_default()
                    .push_str(&format!("keys {key}\n"));
                answer("")
            }
            "read" => {
                let address = rest.first().copied().unwrap_or_default();
                if !inner.terminals.contains_key(address) {
                    return missing(address);
                }
                answer(&inner.sent.get(address).cloned().unwrap_or_default())
            }
            "kill" => {
                let address = rest.first().copied().unwrap_or_default();
                let Some(record) = inner.terminals.get_mut(address) else {
                    return missing(address);
                };
                if record["state"] == "finished" {
                    return fail(r#"{"error": {"kind": "finished"}}"#, "");
                }
                record["state"] = json!("finished");
                record["reason"] = json!("killed");
                record["signal"] = json!(1);
                answer("")
            }
            "rm" => {
                let address = rest.first().copied().unwrap_or_default();
                if inner
                    .terminals
                    .get(address)
                    .is_some_and(|record| record["state"] == "live")
                {
                    return fail(
                        "",
                        "stub hc: a live terminal is not removed; kill it first\n",
                    );
                }
                if inner.terminals.remove(address).is_none() {
                    return missing(address);
                }
                inner.sent.remove(address);
                answer(&format!("{}\n", json!({"removed": address})))
            }
            other => fail("", &format!("stub hc: unknown command {other}\n")),
        }
    }
}

fn with_terminal(
    inner: &Inner,
    rest: &[&str],
    then: impl FnOnce(&Value) -> Result<Output, CliError>,
) -> Result<Output, CliError> {
    let address = rest.first().copied().unwrap_or_default();
    inner
        .terminals
        .get(address)
        .map_or_else(|| missing(address), then)
}

fn list(inner: &Inner, rest: &[&str]) -> Result<Output, CliError> {
    let wanted = rest
        .windows(2)
        .find(|pair| pair[0] == "--label")
        .and_then(|pair| pair[1].split_once('='));
    let chosen: Vec<Value> = inner
        .terminals
        .values()
        .filter(|terminal| {
            wanted.is_none_or(|(key, value)| {
                terminal["labels"].get(key).and_then(Value::as_str) == Some(value)
            })
        })
        .map(summary)
        .collect();
    answer(&format!(
        "{}\n",
        json!({"machines": [], "terminals": chosen})
    ))
}

fn start(inner: &mut Inner, rest: &[&str]) -> Result<Output, CliError> {
    let (mut name, mut cwd) = (String::new(), String::new());
    let mut labels = serde_json::Map::new();
    let (mut background, mut no_parent, mut outlive) = (false, false, false);
    let mut argv: Vec<&str> = Vec::new();
    let mut index = 0;
    while index < rest.len() {
        let value = rest.get(index + 1).copied().unwrap_or_default();
        let step = match rest[index] {
            "--name" => {
                name = value.to_owned();
                2
            }
            "--cwd" => {
                cwd = value.to_owned();
                2
            }
            "--label" => {
                let (key, text) = value.split_once('=').unwrap_or((value, ""));
                labels.insert(key.to_owned(), Value::String(text.to_owned()));
                2
            }
            "--bg" => {
                background = true;
                1
            }
            "--no-parent" => {
                no_parent = true;
                1
            }
            "--outlive-parent" => {
                outlive = true;
                1
            }
            "--" => {
                argv = rest[index + 1..].to_vec();
                break;
            }
            _ => 1,
        };
        index += step;
    }
    if !(background && no_parent && outlive) {
        return fail("", "stub hc: run needs --bg --no-parent --outlive-parent\n");
    }
    if inner
        .terminals
        .values()
        .any(|terminal| terminal["state"] == "live" && terminal["name"] == name.as_str())
    {
        return fail(
            &format!(
                "{}\n",
                json!({"error": {"kind": "name_taken", "message": format!("name \"{name}\" is in use")}})
            ),
            "",
        );
    }
    inner.count += 1;
    let address = format!("t{}", inner.count);
    let record = json!({
        "address": address, "agent": argv.first(), "argv": argv, "cwd": cwd, "name": name,
        "labels": labels, "state": "live", "turn": 0, "exit_code": null, "signal": null,
    });
    let printed = format!("{}\n", summary(&record));
    inner.terminals.insert(address, record);
    match inner.mode.as_str() {
        "lost-run" => Err(CliError::Response("lost reply".to_owned())),
        "garbled-run" => answer("{"),
        "failed-run" => fail(r#"{"error":{"kind":"timeout"}}"#, ""),
        "no-run-address" => answer("{}"),
        "empty-run-address" => answer(r#"{"address":""}"#),
        _ => answer(&printed),
    }
}

/// Why real `hc` would not type into a terminal: it is not there, its program has ended, or it is blocked on a question and `--force`
/// was not given.
fn refuse_input(inner: &Inner, address: &str, force: bool) -> Option<Result<Output, CliError>> {
    let Some(record) = inner.terminals.get(address) else {
        return Some(missing(address));
    };
    let kind = if record["state"] == "finished" {
        "finished"
    } else if record["status"]["state"] == "blocked" && !force {
        "blocked"
    } else {
        return None;
    };
    Some(fail(
        &format!(
            "{}\n",
            json!({"error": {"kind": kind, "message": format!("{address} does not take input: {kind}")}})
        ),
        "",
    ))
}

fn send(inner: &mut Inner, rest: &[&str]) -> Result<Output, CliError> {
    let address = rest.first().copied().unwrap_or_default();
    let (mut force, mut text) = (false, None);
    let mut tail = rest[1.min(rest.len())..].iter().copied();
    while let Some(argument) = tail.next() {
        match argument {
            "--force" => force = true,
            "--" => {
                text = tail.next();
                break;
            }
            flag if flag.starts_with('-') => {
                return fail("", &format!("error: unexpected argument '{flag}' found\n"));
            }
            plain => {
                text = Some(plain);
                break;
            }
        }
    }
    if let Some(refused) = refuse_input(inner, address, force) {
        return refused;
    }
    inner
        .sent
        .entry(address.to_owned())
        .or_default()
        .push_str(&format!("send {}\n", text.unwrap_or_default()));
    answer("")
}
