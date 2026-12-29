//! The adapter for `orca` (Orca CLI), through its `--json` command line: human-readable tab titles, persisted handle metadata for
//! Outpost ownership and labels across restarts, rendered screen reads, and POSIX-quoted `cd && exec env` launches.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

pub use crate::cli::{Cli, CliError, Output};
use crate::cli::{CommandLine, call_program};
use crate::{
    Change, Driver, Error, Exit, Input, Key, Observation, Open, Probe, State, Terminal, TerminalId,
};

/// Metadata persisted per Orca terminal handle so Outpost ownership and labels survive restarts while keeping Orca tab titles short.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    name: String,
    labels: BTreeMap<String, String>,
    cwd: PathBuf,
    // The cursor is process-local; a restart rediscovers exits from the retained handles.
    exit_seq: Option<u64>,
}

#[derive(Default)]
struct OrcaState {
    tracked: BTreeMap<String, Tracked>,
    dirty: bool,
    unpersisted: BTreeSet<String>,
    last_seq: u64,
}

/// The `orca` terminal driver of one Outpost.
pub struct Orca {
    cli: CommandLine,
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

// Orca has no create key or immutable labels. A lost create reply must leave only a
// bounded reader, never an installer we cannot identify. Only the persisted handle
// receives the attempt; no terminal input is evaluated as a command.
fn startup_command(open: &Open) -> String {
    let command = shell_command(&open.cwd, &open.env, &open.argv);
    let Some(attempt) = open.labels.get("preparation") else {
        return command;
    };
    let gate = format!(r#"IFS= read -r -t 30 reply && [ "$reply" = "$0" ] && {command}"#);
    format!(
        "exec /bin/bash --noprofile --norc -c {} {}",
        quote_word(&gate),
        quote_word(attempt)
    )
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
                exit_seq: None,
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
    let mut file = File::create(&tmp).map_err(driver)?;
    file.write_all(text.as_bytes()).map_err(driver)?;
    file.sync_all().map_err(driver)?;
    std::fs::rename(&tmp, path).map_err(driver)?;
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(driver)
}

fn is_missing(message: &str) -> bool {
    let Some(message) = message
        .strip_prefix("orca terminal: ")
        .or_else(|| message.strip_prefix("orca error: "))
    else {
        return false;
    };
    let lower = message.to_lowercase();
    lower.contains("terminal_not_found")
        || lower.contains("terminal_exited")
        || (lower.contains("terminal") && lower.contains("not found"))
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

fn is_create_rejection(response: &Value) -> bool {
    let Some(error) = response.get("error") else {
        return false;
    };
    let code = match error {
        Value::String(message) => Some(message.as_str()),
        _ if error.get("message").is_some_and(Value::is_string) => {
            error.get("code").and_then(Value::as_str)
        }
        _ => None,
    };
    let Some(code) = code.filter(|code| !code.trim().is_empty()) else {
        return false;
    };
    if error.pointer("/data/requestSent") == Some(&Value::Bool(false))
        || error.pointer("/data/effectsApplied") == Some(&Value::Bool(false))
    {
        return true;
    }
    // Orca can emit an error envelope when it lost or could not read the runtime's reply.
    !matches!(
        code,
        "runtime_timeout"
            | "timeout"
            | "runtime_unavailable"
            | "remote_runtime_unavailable"
            | "invalid_runtime_response"
            | "runtime_error"
    )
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
        Self::from_cli(CommandLine::new(program.into()), owner, state_path)
    }

    /// The driver that calls `orca` through `cli`.
    #[must_use]
    pub fn with(cli: Box<dyn Cli>, owner: &str, state_path: Option<PathBuf>) -> Self {
        Self::from_cli(CommandLine::Injected(cli), owner, state_path)
    }

    /// Run the real CLI noninteractively as the Agents' OS user.
    #[must_use]
    pub fn with_agent_user(mut self, user: &str) -> Self {
        self.cli.set_agent_user(user);
        self
    }

    fn from_cli(cli: CommandLine, owner: &str, state_path: Option<PathBuf>) -> Self {
        let tracked = state_path
            .as_deref()
            .map_or_else(BTreeMap::new, |path| load_tracked(path, owner));
        Self {
            cli,
            owner: owner.to_owned(),
            state_path,
            state: Mutex::new(OrcaState {
                tracked,
                ..OrcaState::default()
            }),
        }
    }

    fn persist(&self, state: &mut OrcaState) -> Result<(), Error> {
        if let Some(path) = &self.state_path {
            state.dirty = true;
            save_tracked(path, &self.owner, &state.tracked).map_err(|error| {
                driver(format!(
                    "persist Orca terminal identities at {}: {error}",
                    path.display()
                ))
            })?;
        }
        state.dirty = false;
        state.unpersisted.clear();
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
        listing
            .pointer("/result/terminals")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| driver("Orca listed terminals without a terminal array"))
    }

    fn probe_tracked(&self, handle: &str) -> Result<State, Error> {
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
            Err(Error::Driver(message)) if is_missing(&message) => {
                return Ok(State::Exited(Exit::Code(0)));
            }
            Err(other) => return Err(other),
        };
        let status = read
            .pointer("/result/status")
            .or_else(|| read.pointer("/result/terminal/status"))
            .or_else(|| read.pointer("/result/terminal/verdict"))
            .and_then(Value::as_str);
        if status == Some("exited") {
            Ok(State::Exited(Exit::Code(0)))
        } else {
            Ok(State::Running)
        }
    }

    fn request_create(&self, args: &[&str]) -> Result<Value, Error> {
        let output = self.cli.call(args).map_err(CliError::opening)?;
        let stdout = output.stdout.trim();
        let stderr = output.stderr.trim();
        let reply = if !output.success && stdout.is_empty() {
            stderr
        } else {
            stdout
        };
        match serde_json::from_str::<Value>(reply) {
            Ok(value) if value.get("ok") == Some(&Value::Bool(false)) => {
                let detail = format!("orca error: {value}");
                if is_create_rejection(&value) {
                    Err(Error::Driver(detail))
                } else {
                    Err(Error::UnconfirmedOpen(detail))
                }
            }
            Ok(value) if output.success && value.get("ok") == Some(&Value::Bool(true)) => Ok(value),
            Err(_)
                if !output.success
                    && stdout.is_empty()
                    && !stderr.starts_with('{')
                    && (stderr.eq_ignore_ascii_case("disk full")
                        || is_unregistered_worktree(stderr)) =>
            {
                Err(driver(format!("orca terminal create: {stderr}")))
            }
            _ => Err(Error::UnconfirmedOpen(format!(
                "unreadable Orca terminal create response (stdout {stdout:?}, stderr {stderr:?})"
            ))),
        }
    }

    fn create_terminal(&self, open: &Open) -> Result<Value, Error> {
        let worktree = format!("path:{}", open.cwd.display());
        let title = tab_title(open);
        let command = startup_command(open);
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
        match self.request_create(&args) {
            Ok(created) => Ok(created),
            Err(Error::Driver(message)) if is_unregistered_worktree(&message) => {
                if let Some(repo_root) = self.parent_git_repo(&open.cwd)? {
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
                self.request_create(&args)
            }
            Err(other) => Err(other),
        }
    }

    fn parent_git_repo(&self, cwd: &Path) -> Result<Option<PathBuf>, Error> {
        let Some(user) = self.cli.agent_user() else {
            return Ok(parent_git_repo(cwd));
        };
        let cwd = cwd
            .to_str()
            .ok_or_else(|| driver("Orca needs a UTF-8 Worktree path"))?;
        let output = call_program(
            Path::new("git"),
            Some(user),
            &[
                "-C",
                cwd,
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
            ],
        )
        .map_err(driver)?;
        parent_from_git(&output)
    }
}

fn parent_from_git(output: &Output) -> Result<Option<PathBuf>, Error> {
    if !output.success {
        if output.stderr.contains("not a git repository") {
            return Ok(None);
        }
        return Err(driver(format!(
            "find the Orca Worktree’s Git directory: {}",
            output.stderr.trim()
        )));
    }
    let mut dirs = output.stdout.lines();
    let (Some(git_dir), Some(common_dir)) = (dirs.next(), dirs.next()) else {
        return Err(driver(
            "Git did not identify the Orca Worktree’s Git directory",
        ));
    };
    let common = Path::new(common_dir);
    if git_dir == common_dir || !common.ends_with(".git") {
        return Ok(None);
    }
    Ok(common.parent().map(Path::to_path_buf))
}

#[test]
fn only_linked_worktrees_register_the_agents_parent_repository() {
    let parent = |stdout: &str, stderr: &str| {
        parent_from_git(&Output {
            success: stderr.is_empty(),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        })
    };
    assert_eq!(
        parent("/my repo/.git/worktrees/review\n/my repo/.git\n", "").unwrap(),
        Some(PathBuf::from("/my repo"))
    );
    for dirs in [
        "/repo/.git\n/repo/.git\n",
        "/bare/worktrees/review\n/bare\n",
    ] {
        assert_eq!(parent(dirs, "").unwrap(), None);
    }
    assert_eq!(parent("", "fatal: not a git repository").unwrap(), None);
    assert!(
        matches!(parent("/repo/.git\n", ""), Err(Error::Driver(why)) if why.contains("did not identify"))
    );
    assert!(
        matches!(parent("", "permission denied"), Err(Error::Driver(why)) if why.contains("permission denied"))
    );
}

#[test]
fn a_managed_runtime_must_be_reachable_and_list_the_agents_terminals() {
    let probe = |reachable: bool| {
        let cli = crate::cli::ProbeCli {
            initial: &["status", "--json"],
            answer: json!({"result":{"runtime":{"reachable":reachable,"appVersion":"1"}}})
                .to_string(),
        };
        Orca::from_cli(CommandLine::Managed("agents", Box::new(cli)), "owner", None).probe()
    };
    assert!(matches!(
        probe(false),
        Err(Error::Driver(why)) if why.contains("start Orca") && why.contains("agents")
    ));
    assert!(matches!(
        probe(true),
        Err(Error::Driver(why)) if why.contains("cannot list Orca terminals") && why.contains("agents") && why.contains("terminal list")
    ));
    let invalid_user = Orca::new("orca", "owner", None).with_agent_user("bad\0user");
    assert!(matches!(
        invalid_user.parent_git_repo(Path::new("/")),
        Err(Error::Driver(why)) if why.contains("noninteractive sudo")
    ));
}

impl Driver for Orca {
    fn probe(&self) -> Result<Probe, Error> {
        let status = self.json(&["status", "--json"])?;
        let reachable = status
            .pointer("/result/runtime/reachable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !reachable {
            let message = self.cli.agent_user().map_or_else(
                || "orca runtime is not reachable".to_owned(),
                |user| {
                    format!(
                        "start Orca or orca serve for Agents’ OS user {user:?}; its runtime is not reachable"
                    )
                },
            );
            return Err(driver(message));
        }
        if let Some(user) = self.cli.agent_user() {
            self.live_entries().map_err(|error| {
                driver(format!(
                    "cannot list Orca terminals as Agents’ OS user {user:?}: {error}"
                ))
            })?;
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
        let preparation = open.labels.get("preparation");
        if preparation.is_some() && self.state_path.is_none() {
            return Err(Error::OpenNotStarted(
                "Orca preparation requires persistent terminal identities".to_owned(),
            ));
        }
        let terminals = self.list().map_err(|error| {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.unpersisted.contains(&open.name) {
                Error::UnconfirmedOpen(error.to_string())
            } else {
                Error::OpenNotStarted(error.to_string())
            }
        })?;
        if let Some(terminal) = terminals
            .into_iter()
            .find(|terminal| terminal.name == open.name)
        {
            if preparation.is_some() {
                if terminal.labels != open.labels || terminal.cwd != open.cwd {
                    return Err(Error::OpenNotStarted(
                        "Orca terminal belongs to a different launch".to_owned(),
                    ));
                }
                return Ok(terminal.id);
            }
            return match terminal.state {
                State::Running => Ok(terminal.id),
                State::Exited(_) => Err(Error::OpenNotStarted(format!(
                    "Orca terminal {} has an unacknowledged exit",
                    terminal.id.0
                ))),
            };
        }
        let created = self.create_terminal(open)?;
        let handle = ["/result/terminal/handle", "/result/handle"]
            .into_iter()
            .find_map(|path| {
                created
                    .pointer(path)
                    .and_then(Value::as_str)
                    .filter(|handle| !handle.is_empty())
            })
            .ok_or_else(|| Error::UnconfirmedOpen("Orca returned no terminal handle".to_owned()))?
            .to_owned();
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.tracked.insert(
            handle.clone(),
            Tracked {
                name: open.name.clone(),
                labels: open.labels.clone(),
                cwd: open.cwd.clone(),
                exit_seq: None,
            },
        );
        guard.unpersisted.insert(open.name.clone());
        self.persist(&mut guard)
            .map_err(|error| Error::UnconfirmedOpen(error.to_string()))?;
        drop(guard);
        let id = TerminalId(handle);
        if let Some(attempt) = preparation {
            self.send(&id, &Input::Text(attempt.clone()))
                .map_err(|error| Error::UnconfirmedOpen(error.to_string()))?;
        }
        Ok(id)
    }

    fn list(&self) -> Result<Vec<Terminal>, Error> {
        let entries = self.live_entries()?;
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let missing: Vec<(String, Tracked)> = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            // Outpost adopts by listing; retry the saved handle before exposing its identity.
            if guard.dirty {
                self.persist(&mut guard)?;
            }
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
                let state = if tracked.exit_seq.is_none() && is_live(&entry) {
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
        // A row limit can hide a running terminal. A confirmed exit stays identifiable until acknowledged.
        for (handle, tracked) in missing {
            let state = if tracked.exit_seq.is_some() {
                State::Exited(Exit::Code(0))
            } else {
                self.probe_tracked(&handle)?
            };
            out.push(Terminal {
                id: TerminalId(handle),
                name: tracked.name,
                labels: tracked.labels,
                cwd: tracked.cwd,
                state,
            });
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
        let listed: BTreeMap<_, _> = entries
            .iter()
            .filter_map(|entry| Some((entry.get("handle")?.as_str()?, is_live(entry))))
            .collect();
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.dirty {
            self.persist(&mut guard)?;
        }
        let OrcaState {
            tracked, last_seq, ..
        } = &mut *guard;
        let mut observations = Vec::new();
        for (handle, tracked) in tracked {
            if tracked.exit_seq.is_none() {
                let exited = match listed.get(handle.as_str()) {
                    Some(live) => !*live,
                    None => matches!(self.probe_tracked(handle)?, State::Exited(_)),
                };
                if exited {
                    *last_seq += 1;
                    tracked.exit_seq = Some(*last_seq);
                }
            }
            if let Some(seq) = tracked.exit_seq.filter(|seq| *seq > after) {
                observations.push(Observation {
                    seq,
                    terminal: TerminalId(handle.clone()),
                    change: Change::Exited(Exit::Code(0)),
                });
            }
        }
        observations.sort_unstable_by_key(|observation| observation.seq);
        Ok(observations)
    }

    fn acknowledge_exit(&self, terminal: &TerminalId) -> Result<(), Error> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard
            .tracked
            .get(&terminal.0)
            .is_none_or(|tracked| tracked.exit_seq.is_none())
        {
            return Ok(());
        }
        if let Some((handle, tracked)) = guard.tracked.remove_entry(&terminal.0) {
            let dirty = guard.dirty;
            if let Err(error) = self.persist(&mut guard) {
                guard.tracked.insert(handle, tracked);
                guard.dirty = dirty;
                return Err(error);
            }
        }
        Ok(())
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
                let OrcaState {
                    tracked, last_seq, ..
                } = &mut *guard;
                if let Some(record) = tracked.get_mut(&terminal.0)
                    && record.exit_seq.is_none()
                {
                    *last_seq += 1;
                    record.exit_seq = Some(*last_seq);
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}
