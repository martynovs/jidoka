//! The adapter for `orca` (Orca CLI), through its `--json` command line: human-readable tab titles, persisted handle metadata for
//! Outpost ownership and labels across restarts, rendered screen reads, and POSIX-quoted `cd && exec env` launches.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

use crate::cli::Program;
pub use crate::cli::{Cli, Output};
use crate::{
    Change, Driver, Error, Exit, Input, Key, Observation, Open, Probe, State, Terminal, TerminalId,
};

/// Metadata persisted per Orca terminal handle so Outpost ownership and labels survive restarts while keeping Orca tab titles short.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    name: String,
    labels: BTreeMap<String, String>,
    cwd: PathBuf,
}

#[derive(Default)]
struct OrcaState {
    tracked: BTreeMap<String, Tracked>,
    log: Vec<Observation>,
}

impl OrcaState {
    fn record(&mut self, handle: &str, change: Change) {
        let seq = u64::try_from(self.log.len()).unwrap_or(u64::MAX) + 1;
        self.log.push(Observation {
            seq,
            terminal: TerminalId(handle.to_owned()),
            change,
        });
    }
}

/// The `orca` terminal driver of one Outpost.
pub struct Orca {
    cli: Box<dyn Cli>,
    owner: String,
    state_path: Option<PathBuf>,
    state: Mutex<OrcaState>,
}

fn driver(message: impl std::fmt::Display) -> Error {
    Error::Driver(message.to_string())
}

/// Escape a single POSIX shell word with single quotes.
fn quote_word(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('\'');
    for ch in word.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Build `cd '<cwd>' && exec [env 'K=V' ...] 'prog' 'arg' ...` for `orca terminal create --command`.
fn shell_command(cwd: &Path, env: &BTreeMap<String, String>, argv: &[String]) -> String {
    let mut parts = vec![
        "cd".to_owned(),
        quote_word(&cwd.display().to_string()),
        "&&".to_owned(),
        "exec".to_owned(),
    ];
    if !env.is_empty() {
        parts.push("env".to_owned());
        for (key, value) in env {
            parts.push(quote_word(&format!("{key}={value}")));
        }
    }
    for arg in argv {
        parts.push(quote_word(arg));
    }
    parts.join(" ")
}

/// If `cwd` is a git worktree whose `.git` file points to `<repo>/.git/worktrees/<name>`,
/// return `<repo>` so Orca registers the parent Git project once and nests all worktrees under it.
fn parent_git_repo(cwd: &Path) -> Option<PathBuf> {
    let dot_git = cwd.join(".git");
    if !dot_git.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let raw = text.lines().next()?.trim().strip_prefix("gitdir:")?.trim();
    let gitdir = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        cwd.join(raw)
    };
    let worktrees_dir = gitdir.parent()?;
    if worktrees_dir.file_name().and_then(std::ffi::OsStr::to_str) != Some("worktrees") {
        return None;
    }
    let repo_git = worktrees_dir.parent()?;
    if repo_git.file_name().and_then(std::ffi::OsStr::to_str) != Some(".git") {
        return None;
    }
    std::fs::canonicalize(repo_git.parent()?).ok()
}

/// Short, human-meaningful tab title shown in Orca's UI.
fn tab_title(open: &Open) -> &str {
    open.labels
        .get("worker")
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(&open.name)
}

fn load_tracked(path: &Path, owner: &str) -> BTreeMap<String, Tracked> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return BTreeMap::new();
    };
    if root.get("owner").and_then(Value::as_str) != Some(owner) {
        return BTreeMap::new();
    }
    let Some(map) = root.get("terminals").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut tracked = BTreeMap::new();
    for (handle, entry) in map {
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let cwd = entry
            .get("cwd")
            .and_then(Value::as_str)
            .map_or_else(PathBuf::new, PathBuf::from);
        let labels =
            entry
                .get("labels")
                .and_then(Value::as_object)
                .map_or_else(BTreeMap::new, |items| {
                    items
                        .iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                        .collect()
                });
        tracked.insert(
            handle.clone(),
            Tracked {
                name: name.to_owned(),
                labels,
                cwd,
            },
        );
    }
    tracked
}

fn save_tracked(
    path: &Path,
    owner: &str,
    tracked: &BTreeMap<String, Tracked>,
) -> Result<(), Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(driver)?;
    }
    let mut terminals = serde_json::Map::new();
    for (handle, entry) in tracked {
        terminals.insert(
            handle.clone(),
            json!({
                "name": entry.name,
                "cwd": entry.cwd.display().to_string(),
                "labels": entry.labels,
            }),
        );
    }
    let payload = json!({
        "owner": owner,
        "terminals": terminals,
    });
    let text = serde_json::to_string_pretty(&payload).map_err(driver)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(driver)?;
    std::fs::rename(&tmp, path).map_err(driver)
}

fn is_missing(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("not_found")
        || lower.contains("not found")
        || lower.contains("no terminal")
        || lower.contains("no live terminal")
        || lower.contains("unknown terminal")
        || lower.contains("terminal_handle_stale")
}

fn is_unregistered_worktree(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("not registered")
        || lower.contains("worktree_not_found")
        || lower.contains("no matching worktree")
        || lower.contains("no orca workspace matched")
        || lower.contains("unknown worktree")
        || lower.contains("not a registered")
}

fn missing(terminal: &TerminalId, error: Error) -> Error {
    match error {
        Error::Driver(message) if is_missing(&message) => Error::NoTerminal(terminal.0.clone()),
        other => other,
    }
}

fn is_live(entry: &Value) -> bool {
    entry
        .get("verdict")
        .and_then(Value::as_str)
        .is_none_or(|verdict| verdict == "live")
}

#[cfg(target_os = "linux")]
const DEFAULT_PROGRAM: &str = "orca-ide";
#[cfg(not(target_os = "linux"))]
const DEFAULT_PROGRAM: &str = "orca";

impl Orca {
    /// Resolve the default Orca CLI executable: `ORCA_CLI_COMMAND` when set, `orca-ide` on Linux (avoiding GNOME's screen reader), `orca` otherwise.
    #[must_use]
    pub fn default_program() -> PathBuf {
        Self::default_program_with(std::env::var("ORCA_CLI_COMMAND").ok().as_deref())
    }

    /// Resolve the default Orca CLI executable given an optional explicit override (such as `ORCA_CLI_COMMAND`).
    #[must_use]
    pub fn default_program_with(explicit: Option<&str>) -> PathBuf {
        if let Some(value) = explicit
            && !value.trim().is_empty()
        {
            return PathBuf::from(value);
        }
        PathBuf::from(DEFAULT_PROGRAM)
    }

    /// The driver that runs `program` (`orca` or `orca-ide`), scoping tracked terminals to `owner` and optionally persisting metadata at `state_path`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, owner: &str, state_path: Option<PathBuf>) -> Self {
        Self::with(Box::new(Program(program.into())), owner, state_path)
    }

    /// The driver that calls `orca` through `cli`.
    #[must_use]
    pub fn with(cli: Box<dyn Cli>, owner: &str, state_path: Option<PathBuf>) -> Self {
        let tracked = state_path
            .as_deref()
            .map_or_else(BTreeMap::new, |path| load_tracked(path, owner));
        Self {
            cli,
            owner: owner.to_owned(),
            state_path,
            state: Mutex::new(OrcaState {
                tracked,
                log: Vec::new(),
            }),
        }
    }

    fn persist(&self, tracked: &BTreeMap<String, Tracked>) -> Result<(), Error> {
        if let Some(path) = &self.state_path {
            save_tracked(path, &self.owner, tracked)?;
        }
        Ok(())
    }

    fn run(&self, arguments: &[&str]) -> Result<String, Error> {
        let output = self.cli.call(arguments).map_err(driver)?;
        if output.success {
            Ok(output.stdout)
        } else {
            let detail = [output.stdout.trim(), output.stderr.trim()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            Err(driver(format!(
                "orca {}: {detail}",
                arguments.first().copied().unwrap_or("")
            )))
        }
    }

    fn json(&self, arguments: &[&str]) -> Result<Value, Error> {
        let text = self.run(arguments)?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| driver(format!("orca answered {text:?}: {error}")))?;
        if value.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(driver(format!("orca error: {value}")));
        }
        Ok(value)
    }

    fn live_entries(&self) -> Result<Vec<Value>, Error> {
        let listing = self.json(&["terminal", "list", "--limit", "500", "--json"])?;
        Ok(listing
            .pointer("/result/terminals")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    fn probe_tracked(&self, handle: &str) -> Result<Option<State>, Error> {
        let read = match self.json(&[
            "terminal",
            "read",
            "--terminal",
            handle,
            "--limit",
            "1",
            "--json",
        ]) {
            Ok(read) => read,
            Err(Error::Driver(message)) if is_missing(&message) => return Ok(None),
            Err(other) => return Err(other),
        };
        let status = read
            .pointer("/result/status")
            .or_else(|| read.pointer("/result/terminal/status"))
            .or_else(|| read.pointer("/result/terminal/verdict"))
            .and_then(Value::as_str);
        if status == Some("exited") {
            Ok(Some(State::Exited(Exit::Code(0))))
        } else {
            Ok(Some(State::Running))
        }
    }

    fn create_terminal(&self, open: &Open) -> Result<Value, Error> {
        let worktree = format!("path:{}", open.cwd.display());
        let title = tab_title(open);
        let command = shell_command(&open.cwd, &open.env, &open.argv);
        let args = [
            "terminal",
            "create",
            "--worktree",
            &worktree,
            "--title",
            title,
            "--command",
            &command,
            "--json",
        ];
        match self.json(&args) {
            Ok(created) => Ok(created),
            Err(Error::Driver(message)) if is_unregistered_worktree(&message) => {
                if let Some(repo_root) = parent_git_repo(&open.cwd) {
                    let repo = repo_root.display().to_string();
                    // Idempotent when already registered; `repo set` immediately below verifies registration.
                    drop(self.json(&["repo", "add", "--path", &repo, "--kind", "git", "--json"]));
                    let selector = format!("path:{repo}");
                    let _ = self.json(&[
                        "repo",
                        "set",
                        "--repo",
                        &selector,
                        "--external-worktree-visibility",
                        "show",
                        "--json",
                    ])?;
                } else {
                    let cwd = open.cwd.display().to_string();
                    let _ =
                        self.json(&["repo", "add", "--path", &cwd, "--kind", "folder", "--json"])?;
                }
                self.json(&args)
            }
            Err(other) => Err(other),
        }
    }
}

impl Driver for Orca {
    fn probe(&self) -> Result<Probe, Error> {
        let status = self.json(&["status", "--json"])?;
        let reachable = status
            .pointer("/result/runtime/reachable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !reachable {
            return Err(driver("orca runtime is not reachable"));
        }
        let version = match status
            .pointer("/result/runtime/appVersion")
            .and_then(Value::as_str)
        {
            Some(version) if !version.is_empty() => version.to_owned(),
            _ => self.run(&["--version"])?.trim().to_owned(),
        };
        Ok(Probe {
            driver: "orca".to_owned(),
            version,
        })
    }

    fn open(&self, open: &Open) -> Result<TerminalId, Error> {
        if open.argv.is_empty() {
            return Err(driver("orca open requires a program in argv"));
        }
        for terminal in self.list()? {
            if terminal.name == open.name && matches!(terminal.state, State::Running) {
                return Ok(terminal.id);
            }
        }
        let created = self.create_terminal(open)?;
        let handle = created
            .pointer("/result/terminal/handle")
            .or_else(|| created.pointer("/result/handle"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                driver(format!(
                    "orca created a terminal without a handle: {created}"
                ))
            })?
            .to_owned();
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.tracked.retain(|_, tracked| tracked.name != open.name);
        guard.tracked.insert(
            handle.clone(),
            Tracked {
                name: open.name.clone(),
                labels: open.labels.clone(),
                cwd: open.cwd.clone(),
            },
        );
        self.persist(&guard.tracked)?;
        Ok(TerminalId(handle))
    }

    fn list(&self) -> Result<Vec<Terminal>, Error> {
        let entries = self.live_entries()?;
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let missing: Vec<(String, Tracked)> = {
            let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            for entry in entries {
                let Some(handle) = entry.get("handle").and_then(Value::as_str) else {
                    continue;
                };
                let Some(tracked) = guard.tracked.get(handle) else {
                    continue;
                };
                seen.insert(handle.to_owned());
                let cwd = entry
                    .get("worktreePath")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .map_or_else(|| tracked.cwd.clone(), PathBuf::from);
                let state = if is_live(&entry) {
                    State::Running
                } else {
                    State::Exited(Exit::Code(0))
                };
                out.push(Terminal {
                    id: TerminalId(handle.to_owned()),
                    name: tracked.name.clone(),
                    labels: tracked.labels.clone(),
                    cwd,
                    state,
                });
            }
            guard
                .tracked
                .iter()
                .filter(|(handle, _)| !seen.contains(handle.as_str()))
                .map(|(handle, tracked)| (handle.clone(), tracked.clone()))
                .collect()
        };
        // A tracked terminal omitted by `terminal list` (for example by a row limit) is still probed directly so `open` never respawns a duplicate.
        let mut gone = Vec::new();
        for (handle, tracked) in missing {
            if let Some(state) = self.probe_tracked(&handle)? {
                out.push(Terminal {
                    id: TerminalId(handle),
                    name: tracked.name,
                    labels: tracked.labels,
                    cwd: tracked.cwd,
                    state,
                });
            } else {
                gone.push(handle);
            }
        }
        if !gone.is_empty() {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            for handle in gone {
                guard.tracked.remove(&handle);
            }
            self.persist(&guard.tracked)?;
        }
        Ok(out)
    }

    fn send(&self, terminal: &TerminalId, input: &Input) -> Result<(), Error> {
        let result = match input {
            Input::Text(text) => self.json(&[
                "terminal",
                "send",
                "--terminal",
                &terminal.0,
                "--text",
                text,
                "--enter",
                "--json",
            ]),
            Input::Key(Key::Enter) => self.json(&[
                "terminal",
                "send",
                "--terminal",
                &terminal.0,
                "--enter",
                "--json",
            ]),
            Input::Key(Key::Escape) => self.json(&[
                "terminal",
                "send",
                "--terminal",
                &terminal.0,
                "--text",
                "\x1b",
                "--json",
            ]),
            Input::Key(Key::Interrupt) => self.json(&[
                "terminal",
                "send",
                "--terminal",
                &terminal.0,
                "--interrupt",
                "--json",
            ]),
        };
        result.map(drop).map_err(|error| missing(terminal, error))
    }

    fn read(&self, terminal: &TerminalId, lines: usize) -> Result<String, Error> {
        let limit = lines.to_string();
        let response = self
            .json(&[
                "terminal",
                "read",
                "--terminal",
                &terminal.0,
                "--screen",
                "--limit",
                &limit,
                "--json",
            ])
            .map_err(|error| missing(terminal, error))?;
        let tail = response
            .pointer("/result/terminal/tail")
            .and_then(Value::as_array)
            .ok_or_else(|| driver(format!("orca read answered without tail: {response}")))?;
        let joined: Vec<&str> = tail.iter().filter_map(Value::as_str).collect();
        Ok(joined.join("\n"))
    }

    fn observe(&self, after: u64) -> Result<Vec<Observation>, Error> {
        let entries = self.live_entries()?;
        let live: BTreeSet<String> = entries
            .iter()
            .filter(|entry| is_live(entry))
            .filter_map(|entry| entry.get("handle").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let gone: Vec<String> = guard
            .tracked
            .keys()
            .filter(|handle| !live.contains(*handle))
            .cloned()
            .collect();
        for handle in &gone {
            guard.tracked.remove(handle);
            guard.record(handle, Change::Exited(Exit::Code(0)));
        }
        if !gone.is_empty() {
            self.persist(&guard.tracked)?;
        }
        Ok(guard
            .log
            .iter()
            .filter(|observation| observation.seq > after)
            .cloned()
            .collect())
    }

    fn close(&self, terminal: &TerminalId) -> Result<(), Error> {
        let result = self
            .json(&[
                "terminal",
                "close",
                "--terminal",
                &terminal.0,
                "--tab",
                "--json",
            ])
            .map_err(|error| missing(terminal, error));
        match result {
            Ok(_) | Err(Error::NoTerminal(_)) => {
                let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.tracked.remove(&terminal.0).is_some() {
                    self.persist(&guard.tracked)?;
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}
