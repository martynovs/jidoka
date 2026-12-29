//! The terminal side of a claimed start. Only the Outpost can authorize a Run;
//! no Run inputs are supplied to mise, including when a Session resumes.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::io::{self, BufRead as _, BufReader, ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};
use wait_timeout::ChildExt as _;

use crate::{agent_files, clock};

const REPORT_LIMIT: usize = 256 * 1024;
const DATA_LIMIT: usize = 2 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Ready,
    InstallFailed,
    Expired,
    LaunchExpired,
    LaunchFailed,
    Started,
    Exited,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Installation {
    pub(crate) tool: String,
    pub(crate) version: String,
    pub(crate) file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Report {
    pub(crate) attempt: String,
    pub(crate) phase: Phase,
    pub(crate) tools: Vec<Installation>,
    pub(crate) duration_ms: i64,
    pub(crate) codex_home: Option<PathBuf>,
    pub(crate) started_at: Option<i64>,
    pub(crate) exited_at: Option<i64>,
    pub(crate) exit: Option<i32>,
}

#[derive(Serialize, Deserialize)]
struct Launch<'a> {
    attempt: &'a str,
    argv: Cow<'a, [String]>,
    env: Cow<'a, BTreeMap<String, String>>,
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn identifier(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && !text.starts_with('/')
        && !text.contains("://")
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-+:@/".contains(&c))
}

fn safe(text: &str, fallback: &str) -> String {
    (if identifier(text) { text } else { fallback }).to_owned()
}

fn valid_file(path: &str) -> bool {
    (1..=128).contains(&path.len())
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._+-@".contains(&c))
        })
}

fn valid_tool(tool: &Installation) -> bool {
    identifier(&tool.tool)
        && identifier(&tool.version)
        && tool.file.as_deref().is_none_or(valid_file)
}

fn lock_attempt(dir: &Path) -> io::Result<Option<File>> {
    let lock = File::open(dir)?;
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => Ok(None),
        result => result.map(|()| Some(lock)).map_err(io::Error::from),
    }
}

fn begin(dir: &Path) -> io::Result<File> {
    let lock = lock_attempt(dir)?.ok_or(ErrorKind::AlreadyExists)?;
    // A terminal replay must never consume the same permission twice, even
    // if the helper died between exec and publishing the start receipt.
    drop(File::create_new(dir.join("attempted"))?);
    // This terminal helper is a dedicated process. Keep its lock across
    // exec so a surviving installer or Agent prevents premature retry.
    fcntl_setfd(&lock, FdFlags::empty())?;
    Ok(lock)
}

// The driver may still deliver a delayed open. Fence it under the same lock
// the helper takes before checking whether the attempt was already consumed.
pub(crate) fn idle(user: Option<&str>, dir: &Path) -> io::Result<bool> {
    if let Some(user) = user {
        let command = agent_files::helper_command(user, "agent-preparation-idle")?;
        return helper_idle(command, dir);
    }
    let Some(_lock) = lock_attempt(dir)? else {
        return Ok(false);
    };
    match File::create_new(dir.join("attempted")) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(true),
        Err(err) => Err(err),
    }
}

fn helper_idle(mut command: Command, dir: &Path) -> io::Result<bool> {
    command.arg(dir);
    agent_files::helper_output(command, |reader| {
        let mut answer = [0];
        reader.read_exact(&mut answer)?;
        Ok(answer == [1])
    })
}

pub(crate) fn report(user: Option<&str>, dir: &Path, attempt: &str) -> io::Result<Option<Report>> {
    let Some(bytes) = optional(agent_files::read(
        user,
        &dir.join("report.json"),
        REPORT_LIMIT,
    ))?
    else {
        return Ok(None);
    };
    let result: Report = serde_json::from_slice(&bytes)?;
    if result.attempt != attempt || result.duration_ms < 0 || !result.tools.iter().all(valid_tool) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Some(result))
}

pub(crate) fn authorized(user: Option<&str>, dir: &Path) -> io::Result<bool> {
    Ok(optional(agent_files::read_from(user, &dir.join("launch.json"), 0, 0))?.is_some())
}

pub(crate) fn authorize(
    user: Option<&str>,
    dir: &Path,
    attempt: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(&Launch {
        attempt,
        argv: Cow::Borrowed(argv),
        env: Cow::Borrowed(env),
    })?;
    if bytes.len() > DATA_LIMIT || argv.is_empty() {
        return Err(ErrorKind::InvalidInput.into());
    }
    agent_files::write(user, &dir.join("launch.json"), &bytes, false)
}

impl Report {
    fn publish(&mut self, dir: &Path, phase: Phase) -> io::Result<()> {
        self.phase = phase;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > REPORT_LIMIT {
            return Err(ErrorKind::InvalidData.into());
        }
        agent_files::write(None, &dir.join("report.json"), &bytes, false)
    }
}

fn remaining(deadline: i64) -> io::Result<Duration> {
    let ms = deadline.saturating_sub(clock::now_ms());
    if ms <= 0 {
        return Err(ErrorKind::TimedOut.into());
    }
    Ok(Duration::from_millis(ms.unsigned_abs()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "polling an atomic file written by a different user, bounded by the preparation deadline"
)]
fn wait_for<T>(deadline: i64, mut observe: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    loop {
        let left = remaining(deadline)?;
        if let Some(value) = observe()? {
            return Ok(value);
        }
        std::thread::sleep(POLL.min(left));
    }
}

struct Pipe {
    socket: UnixStream,
    deadline: i64,
}

impl Pipe {
    fn pair(deadline: i64) -> io::Result<(Self, Stdio)> {
        let (socket, writer) = UnixStream::pair()?;
        Ok((
            Self { socket, deadline },
            Stdio::from(OwnedFd::from(writer)),
        ))
    }

    fn capture(self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.take(DATA_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > DATA_LIMIT {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(bytes)
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        match self.socket.read(buf) {
            Err(err) if err.kind() == ErrorKind::WouldBlock => Err(ErrorKind::TimedOut.into()),
            other => other,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("mise hook failed")]
struct HookFailure(&'static str);

fn failed_hook(error: &io::Error) -> Option<&'static str> {
    Some(error.get_ref()?.downcast_ref::<HookFailure>()?.0)
}

// mise deliberately exits successfully on a hook error. Inspect its warnings
// without keeping the commands, output or environment they can contain.
fn check_hooks(stderr: Pipe) -> io::Result<()> {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader).take(8192).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let warning = String::from_utf8_lossy(&line);
        if let Some((_, warning)) = warning.split_once("mise WARN")
            && let Some((hook, details)) = warning.split_once(" hook in ")
            && details.contains(" failed:")
        {
            let name = match hook.trim() {
                "Postinstall" => "mise:postinstall",
                "Enter" => "mise:enter",
                "Cd" => "mise:cd",
                _ => "mise:hook",
            };
            return Err(io::Error::other(HookFailure(name)));
        }
    }
}

// A hook may keep stdout open, or close it long before the build finishes.
// Both reading and waiting spend the same budget. Kill the group before reaping
// its leader so an expired build cannot continue writing into the next attempt.
fn bounded(mut command: Command, deadline: i64, collect: bool) -> io::Result<Vec<u8>> {
    remaining(deadline)?;
    let (reader, stdout) = if collect {
        let (reader, writer) = Pipe::pair(deadline)?;
        (Some(reader), writer)
    } else {
        (None, Stdio::null())
    };
    let (errors, stderr) = Pipe::pair(deadline)?;
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stderr(stderr)
        .stdout(stdout)
        .spawn()?;
    drop(command);
    let received = if let Some(reader) = reader {
        std::thread::scope(|scope| {
            let warnings = scope.spawn(|| check_hooks(errors));
            let output = reader.capture();
            warnings.join().expect("mise diagnostic reader panicked")?;
            output
        })
    } else {
        check_hooks(errors).map(|()| Vec::new())
    };
    let result = received.and_then(|bytes| {
        let status = child
            .wait_timeout(remaining(deadline)?)?
            .ok_or(ErrorKind::TimedOut)?;
        Ok((bytes, status))
    });
    let (bytes, status) = result.inspect_err(|_| {
        let _killed = kill_process_group(Pid::from_child(&child), Signal::KILL);
        drop(child.wait());
    })?;
    agent_files::checked(status, "running mise")?;
    Ok(bytes)
}

const MISE_INPUTS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "LANG",
    "LC_ALL",
    "TERM",
    "COLORTERM",
    "TMPDIR",
    "TZ",
];

#[derive(Deserialize)]
struct MiseEntry {
    installed: bool,
    version: String,
    source: Option<Source>,
}

#[derive(Deserialize)]
struct Source {
    path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Config {
    path: PathBuf,
    tools: Vec<String>,
}

fn diagnostic(name: &str, version: &str, file: Option<&Path>) -> Installation {
    Installation {
        tool: safe(name, "mise"),
        version: safe(version, "unknown"),
        file: file
            .and_then(Path::to_str)
            .filter(|s| valid_file(s))
            .map(str::to_owned),
    }
}

struct Activation {
    data: Vec<u8>,
    file: Option<PathBuf>,
}

struct Project<'a> {
    cwd: &'a Path,
    mise: &'a Path,
    deadline: i64,
}

impl Project<'_> {
    fn mise(&self, args: &[&str]) -> io::Result<Command> {
        let mut command = Command::new(self.mise);
        command.current_dir(self.cwd).env_clear();
        for key in MISE_INPUTS {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .args(args)
            .env(
                "MISE_CEILING_PATHS",
                self.cwd.parent().ok_or(ErrorKind::InvalidInput)?,
            )
            .env("MISE_TRUSTED_CONFIG_PATHS", self.cwd)
            .env("MISE_ACTIVATE_AGGRESSIVE", "1")
            .env("MISE_EXEC_AUTO_INSTALL", "0")
            .env("MISE_COLOR", "0")
            .env("MISE_LOG_LEVEL", "warn");
        Ok(command)
    }

    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let path = if path.is_absolute() {
            path.strip_prefix(self.cwd).ok()?
        } else {
            path
        };
        (!path
            .components()
            .any(|part| part == std::path::Component::ParentDir))
        .then_some(path)
    }

    fn tools(&self, file: Option<&Path>, tools: &mut Vec<Installation>) -> io::Result<()> {
        let bytes = bounded(
            self.mise(&["ls", "--current", "--json"])?,
            self.deadline,
            true,
        )?;
        let rows: BTreeMap<String, Vec<MiseEntry>> = serde_json::from_slice(&bytes)?;
        let mut missing = Vec::new();
        for (name, versions) in rows {
            for version in versions {
                let source = match version.source.as_ref().and_then(|s| s.path.as_deref()) {
                    Some(path) => {
                        let Some(relative) = self.relative(path) else {
                            continue;
                        };
                        Some(relative)
                    }
                    None => file,
                };
                let tool = diagnostic(&name, &version.version, source);
                if version.installed {
                    tools.push(tool);
                } else {
                    missing.push(tool);
                }
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        *tools = missing;
        Err(io::Error::other("mise reports missing tools"))
    }

    // A backend can fail to resolve a version even for `mise ls`. A single
    // request still identifies a tool; never copy diagnostics from stderr.
    fn unresolved(&self, files: &[Config]) -> Option<Installation> {
        let mut requests = files
            .iter()
            .flat_map(|config| config.tools.iter().map(move |name| (name, &config.path)));
        let (name, source) = requests.next()?;
        requests
            .next()
            .is_none()
            .then(|| diagnostic(name, "unknown", self.relative(source)))
    }

    fn activate(&self) -> io::Result<Vec<u8>> {
        // exec prepares dependencies; hook-env runs the first prompt's cd and
        // enter hooks. Apply shell hooks here too, before any Run inputs exist.
        let mut command = self.mise(&[
            "exec",
            "--",
            "/bin/bash",
            "--noprofile",
            "--norc",
            "-ec",
            r#"hook=$("$1" hook-env --force --shell bash)
               eval "$hook" >&2
               exec /usr/bin/env -0"#,
            "jidoka-activate",
        ])?;
        command.arg(self.mise);
        bounded(command, self.deadline, true)
    }

    fn prepare(&self, tools: &mut Vec<Installation>) -> io::Result<Option<Activation>> {
        let config = bounded(self.mise(&["config", "ls", "--json"])?, self.deadline, true)?;
        let mut files: Vec<Config> = serde_json::from_slice(&config)?;
        files.retain(|config| self.relative(&config.path).is_some());
        let file = match files.as_slice() {
            [] => return Ok(None),
            [only] => self.relative(&only.path),
            _ => None,
        };
        let installed = bounded(
            self.mise(&["install", "--include-lazy"])?,
            self.deadline,
            false,
        );
        if let Some(hook) = installed.as_ref().err().and_then(failed_hook) {
            // The warning names the directory, not which of several files owns the hook.
            tools.push(diagnostic(hook, "unknown", file));
        } else {
            let listed = self.tools(file, tools);
            if installed.is_err() || listed.is_err() {
                if listed.is_ok() && tools.len() > 1 {
                    tools.clear();
                }
                if tools.is_empty() {
                    tools.push(
                        self.unresolved(&files)
                            .unwrap_or_else(|| diagnostic("mise", "unknown", file)),
                    );
                }
                listed?;
            }
        }
        installed?;
        let data = self.activate().inspect_err(|error| {
            tools.clear();
            let name = failed_hook(error).unwrap_or("mise");
            tools.push(diagnostic(name, "unknown", file));
        })?;
        Ok(Some(Activation {
            data,
            file: file.map(Path::to_owned),
        }))
    }

    fn launch(
        &self,
        dir: &Path,
        attempt: &str,
        environment: &AgentEnvironment<'_>,
    ) -> io::Result<Child> {
        let path = dir.join("launch.json");
        let bytes = wait_for(self.deadline, || {
            optional(agent_files::read(None, &path, DATA_LIMIT))
        })?;
        let launch: Launch<'_> = serde_json::from_slice(&bytes)?;
        if launch.attempt != attempt {
            return Err(ErrorKind::InvalidData.into());
        }
        let (program, args) = launch.argv.split_first().ok_or(ErrorKind::InvalidData)?;
        let mut command = Command::new(program);
        command.current_dir(self.cwd).args(args);
        environment.apply(&mut command, &launch.env);
        remaining(self.deadline)?;
        command.spawn()
    }

    fn run(&self, dir: &Path, attempt: String) -> io::Result<i32> {
        let _lock = begin(dir)?;
        let mut result = Report {
            attempt,
            phase: Phase::Ready,
            tools: Vec::new(),
            duration_ms: 0,
            codex_home: None,
            started_at: None,
            exited_at: None,
            exit: None,
        };
        let start = Instant::now();
        let bytes = self.prepare(&mut result.tools);
        let prepared = bytes
            .as_ref()
            .map_err(io::Error::kind)
            .and_then(|snapshot| {
                snapshot
                    .as_ref()
                    .map(|activation| environment(&activation.data))
                    .transpose()
            });
        result.duration_ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
        if matches!(prepared, Err(ErrorKind::TimedOut))
            || (prepared.is_err() && clock::now_ms() >= self.deadline)
        {
            result.publish(dir, Phase::Expired)?;
            return Err(ErrorKind::TimedOut.into());
        }
        let Ok(environment) = prepared else {
            if let Ok(Some(activation)) = bytes {
                result.tools.clear();
                result
                    .tools
                    .push(diagnostic("mise", "unknown", activation.file.as_deref()));
            } else if result.tools.is_empty() {
                result.tools.push(diagnostic("mise", "unknown", None));
            }
            result.publish(dir, Phase::InstallFailed)?;
            return Err(io::Error::other("Project tool installation failed"));
        };
        let environment = AgentEnvironment(environment.as_deref());
        result.codex_home = environment.codex_home(self.cwd);
        result.publish(dir, Phase::Ready)?;
        let mut child = match self.launch(dir, &result.attempt, &environment) {
            Ok(child) => child,
            Err(err) => {
                let phase = if err.kind() == ErrorKind::TimedOut {
                    Phase::LaunchExpired
                } else {
                    Phase::LaunchFailed
                };
                result.publish(dir, phase)?;
                return Err(err);
            }
        };
        // Never orphan an Agent because delivery of its first receipt failed.
        // The exit receipt independently proves that exec succeeded.
        result.started_at = Some(clock::now_ms());
        drop(result.publish(dir, Phase::Started));
        let status = child.wait()?;
        result.exited_at = Some(clock::now_ms());
        let code = status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or_default());
        result.exit = Some(code);
        result.publish(dir, Phase::Exited)?;
        Ok(code)
    }
}

fn environment(bytes: &[u8]) -> Result<Vec<(&OsStr, &OsStr)>, ErrorKind> {
    let mut entries = Vec::new();
    let records = bytes.strip_suffix(&[0]).ok_or(ErrorKind::InvalidData)?;
    for record in records.split(|c| *c == 0) {
        let split = record
            .iter()
            .position(|c| *c == b'=')
            .ok_or(ErrorKind::InvalidData)?;
        let (key, value) = record.split_at(split);
        if !matches!(
            key,
            b"MISE_CEILING_PATHS"
                | b"MISE_TRUSTED_CONFIG_PATHS"
                | b"MISE_ACTIVATE_AGGRESSIVE"
                | b"MISE_EXEC_AUTO_INSTALL"
                | b"MISE_COLOR"
                | b"MISE_LOG_LEVEL"
        ) {
            entries.push((
                OsStr::from_bytes(key),
                OsStr::from_bytes(value.split_at(1).1),
            ));
        }
    }
    Ok(entries)
}

struct AgentEnvironment<'a>(Option<&'a [(&'a OsStr, &'a OsStr)]>);

impl AgentEnvironment<'_> {
    fn value(&self, name: &str) -> Option<Cow<'_, OsStr>> {
        if let Some(entries) = self.0 {
            if let Some(&(_, value)) = entries.iter().rev().find(|(key, _)| *key == name) {
                return Some(Cow::Borrowed(value));
            }
            if MISE_INPUTS.contains(&name) {
                return None;
            }
        }
        std::env::var_os(name).map(Cow::Owned)
    }

    fn codex_home(&self, cwd: &Path) -> Option<PathBuf> {
        if let Some(home) = self.value("CODEX_HOME").filter(|p| !p.is_empty()) {
            return Some(cwd.join(Path::new(&home)));
        }
        let home = self.value("HOME").filter(|p| !p.is_empty())?;
        Some(cwd.join(Path::new(&home)).join(".codex"))
    }

    fn apply(&self, command: &mut Command, launch: &BTreeMap<String, String>) {
        // Only the authorized Agent inherits the rest of the terminal environment.
        // For inputs mise saw, honor unsets as well as additions and replacements.
        if let Some(entries) = self.0 {
            for name in MISE_INPUTS {
                command.env_remove(name);
            }
            command.envs(entries.iter().copied());
        }
        // Authorization supplies only the private wrq wrapper directory.
        if let Some(prefix) = launch.get("PATH") {
            let mut path = OsString::from(prefix);
            if let Some(current) = self.value("PATH") {
                path.push(":");
                path.push(current);
            }
            command.env("PATH", path);
        }
        command.envs(launch.iter().filter(|(key, _)| *key != "PATH"));
    }
}

pub(crate) fn run(dir: &Path, attempt: String, deadline: i64) -> io::Result<()> {
    // The Agent shares the terminal's foreground group. A Ctrl-C for its
    // interactive UI must not kill the process recording its exit.
    let _interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let code = Project {
        cwd: &std::env::current_dir()?,
        mise: &agent_files::which(None, "mise").unwrap_or_else(|| PathBuf::from("mise")),
        deadline,
    }
    .run(dir, attempt)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::panic_in_result_fn,
    reason = "I/O errors and failed test assertions both fail the test"
)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::thread;

    const ATTEMPT: &str = "deaf42";

    struct Fixture {
        root: PathBuf,
        cwd: PathBuf,
        dir: PathBuf,
        mise: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.root));
        }
    }

    impl Fixture {
        fn new() -> io::Result<Self> {
            let suffix = getrandom::u64().map_err(|e| io::Error::other(e.to_string()))?;
            let root = std::env::temp_dir().join(format!("jidoka-preparation-{suffix}"));
            fs::create_dir(&root)?;
            let root = root.canonicalize()?;
            let fixture = Self {
                cwd: root.join("Project with spaces"),
                dir: root.join("attempt"),
                mise: root.join("mise"),
                root,
            };
            fs::create_dir(&fixture.cwd)?;
            fs::create_dir(&fixture.dir)?;
            Ok(fixture)
        }

        fn with_mise(script: &str) -> io::Result<Self> {
            let fixture = Self::new()?;
            fs::write(&fixture.mise, format!("#!/bin/sh\nset -eu\n{script}"))?;
            fs::set_permissions(&fixture.mise, fs::Permissions::from_mode(0o700))?;
            Ok(fixture)
        }

        fn configured(script: &str) -> io::Result<Self> {
            Self::with_mise(&format!(
                r#"if [ "$*" = "config ls --json" ]; then
                    printf '[{{"path":"%s/mise.toml","tools":["node"]}}]' "$PWD"
                    exit 0
                fi
                {script}"#
            ))
        }

        fn unconfigured() -> io::Result<Self> {
            Self::with_mise(
                r#"[ "$*" = "config ls --json" ]
                echo '[{"path":"/global/mise.toml","tools":["ruby"]},{"path":"../other/mise.toml","tools":["node"]}]'"#,
            )
        }

        fn run(&self, ms: i64) -> io::Result<i32> {
            Project {
                cwd: &self.cwd,
                mise: &self.mise,
                deadline: clock::now_ms() + ms,
            }
            .run(&self.dir, ATTEMPT.to_owned())
        }

        fn observe(&self, phase: Phase) -> io::Result<Report> {
            wait_for(clock::now_ms() + 2000, || {
                Ok(report(None, &self.dir, ATTEMPT)?.filter(|result| result.phase == phase))
            })
        }
    }

    #[test]
    fn hooks_finish_without_credentials_and_the_authorized_program_gets_the_environment()
    -> io::Result<()> {
        let f = Fixture::with_mise(
            r#"
            [ -z "${JIDOKA_BEARER_FILE-}" ] && [ ! -e ../attempt/launch.json ] || exit 1
            case "$1" in
            config) printf '[{"path":"%s/mise.production.toml","tools":["node"]}]' "$PWD" ;;
            install) printf 'installed' > hook ;;
            hook-env)
                [ "$*" = "hook-env --force --shell bash" ]
                printf 'export HOOKED=activated CODEX_HOME="codex home"\nprintf entered > enter\n' ;;
            ls) echo '{"node":[{"version":"24.5.0","installed":true}]}' ;;
            exec)
                [ -f hook ]
                shift 2
                export PROJECT="line one
line=two" JIDOKA_MCP_URL=shadow PATH="$PWD/tools:$PATH"
                exec "$@" ;;
            esac"#,
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let helper = scope.spawn(|| f.run(3000));
            let ready = f.observe(Phase::Ready)?;
            assert_eq!(ready.codex_home, Some(f.cwd.join("codex home")));
            assert_eq!((ready.started_at, ready.exited_at), (None, None));
            assert_eq!(fs::read_to_string(f.cwd.join("hook"))?, "installed");
            assert_eq!(fs::read_to_string(f.cwd.join("enter"))?, "entered");
            assert!(!authorized(None, &f.dir)?);
            assert!(!idle(None, &f.dir)?);
            assert!(
                matches!(ready.tools.as_slice(), [t] if t.tool == "node" && t.version == "24.5.0" && t.file.as_deref() == Some("mise.production.toml"))
            );
            let env = BTreeMap::from([
                (
                    "JIDOKA_BEARER_FILE".to_owned(),
                    "authorized file".to_owned(),
                ),
                ("JIDOKA_MCP_URL".to_owned(), "endpoint".to_owned()),
                ("PATH".to_owned(), "/private/wrq".to_owned()),
            ]);
            let argv = [
                "/bin/sh", "-ec",
                r#"[ "$HOOKED" = activated ]
                [ "$CODEX_HOME" = "codex home" ]
                printf '%s|%s|%s|%s|%s' "$1" "$PROJECT" "$JIDOKA_MCP_URL" "$JIDOKA_BEARER_FILE" "$PATH" > seen
                i=0
                until [ -f finish ] || [ "$i" -gt 150 ]; do sleep 0.01; i=$((i+1)); done"#,
                "agent", "$(touch bad); *",
            ].map(str::to_owned);
            let granted = clock::now_ms();
            authorize(None, &f.dir, ATTEMPT, &argv, &env)?;
            let started = f.observe(Phase::Started)?;
            assert!(started.started_at.is_some_and(|at| at >= granted));
            assert_eq!(started.exited_at, None);
            assert_eq!(started.duration_ms, ready.duration_ms);
            assert!(!idle(None, &f.dir)?);
            assert_eq!(f.run(1000).unwrap_err().kind(), ErrorKind::AlreadyExists);
            let finishing = clock::now_ms();
            fs::write(f.cwd.join("finish"), "")?;
            assert_eq!(helper.join().expect("helper panicked")?, 0);
            let exited = f.observe(Phase::Exited)?;
            assert_eq!(exited.started_at, started.started_at);
            assert!(exited.exited_at.is_some_and(|at| at >= finishing));
            Ok(())
        })?;
        let seen = fs::read_to_string(f.cwd.join("seen"))?;
        assert!(seen.starts_with(&format!(
            "$(touch bad); *|line one\nline=two|endpoint|authorized file|/private/wrq:{}/tools:",
            f.cwd.display()
        )));
        assert!(!f.cwd.join("bad").exists());
        assert!(!fs::read_to_string(f.dir.join("report.json"))?.contains("authorized file"));
        Ok(())
    }

    #[test]
    fn terminal_credentials_reach_only_the_authorized_agent() -> io::Result<()> {
        // Give the helper its own terminal environment without changing the test process.
        if let Some(root) = std::env::var_os("JIDOKA_TEST_TERMINAL") {
            let root = PathBuf::from(root);
            let code = Project {
                cwd: &root.join("Project with spaces"),
                mise: &root.join("mise"),
                deadline: clock::now_ms() + 2000,
            }
            .run(&root.join("attempt"), ATTEMPT.to_owned())?;
            assert_eq!(code, 0);
            return Ok(());
        }
        for configured in [false, true] {
            let f = Fixture::with_mise(&format!(
                r#"[ -z "${{ANTHROPIC_API_KEY-}}" ]
                case "$1" in
                    config) if {configured}; then
                        echo '[{{"path":"mise.toml","tools":[]}}]'
                    else
                        echo '[]'
                    fi ;;
                    ls) echo '{{}}' ;;
                    exec) shift 2; export HOME="$PWD/project"; exec "$@" ;;
                esac"#
            ))?;
            let argv = [
                "/bin/sh",
                "-ec",
                r#"printf '%s|%s|%s' "$ANTHROPIC_API_KEY" "$HOME" "$PATH" > seen"#,
            ]
            .map(str::to_owned);
            let env = BTreeMap::from([("PATH".to_owned(), "/private/wrq".to_owned())]);
            authorize(None, &f.dir, ATTEMPT, &argv, &env)?;
            let status = Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "prepare::tests::terminal_credentials_reach_only_the_authorized_agent",
                ])
                .env("JIDOKA_TEST_TERMINAL", &f.root)
                .env("ANTHROPIC_API_KEY", "terminal-only")
                .env_remove("CODEX_HOME")
                .env("HOME", &f.root)
                .env("PATH", "/usr/bin:/bin")
                .status()?;
            assert!(status.success());
            let project_home = f.cwd.join("project");
            let home = if configured { &project_home } else { &f.root };
            let seen = fs::read_to_string(f.cwd.join("seen"))?;
            assert_eq!(
                seen,
                format!(
                    "terminal-only|{}|/private/wrq:/usr/bin:/bin",
                    home.display()
                )
            );
            let exited = f.observe(Phase::Exited)?;
            assert_eq!(exited.codex_home, Some(home.join(".codex")));
            assert!(!fs::read_to_string(f.dir.join("report.json"))?.contains("terminal-only"));
        }
        Ok(())
    }

    #[test]
    fn no_project_configuration_needs_no_install_and_reconciliation_cannot_repeat_a_short_run()
    -> io::Result<()> {
        let f = Fixture::unconfigured()?;
        fs::write(f.cwd.join("mise"), "an unrelated file")?;
        thread::scope(|scope| -> io::Result<()> {
            let helper = scope.spawn(|| f.run(3000));
            assert!(f.observe(Phase::Ready)?.tools.is_empty());
            let argv = ["/bin/sh", "-c", "echo run >> runs; exit 7"].map(str::to_owned);
            authorize(None, &f.dir, ATTEMPT, &argv, &BTreeMap::new())?;
            assert_eq!(helper.join().expect("helper panicked")?, 7);
            Ok(())
        })?;
        assert!(authorized(None, &f.dir)?);
        assert_eq!(f.run(1000).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(f.observe(Phase::Exited)?.exit, Some(7));
        assert_eq!(fs::read_to_string(f.cwd.join("runs"))?, "run\n");
        assert_eq!(
            report(None, &f.dir, "another").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        Ok(())
    }

    #[test]
    fn only_a_complete_idle_reply_can_release_an_attempt() -> io::Result<()> {
        let f = Fixture::new()?;
        let answer = f.dir.join("answer");
        let query = || {
            let command = agent_files::shell(None, r#"exec /bin/cat "$1/answer""#);
            helper_idle(command, &f.dir)
        };
        fs::write(&answer, [0])?;
        assert!(!query()?);
        fs::write(&answer, [1])?;
        assert!(query()?);
        fs::write(&answer, [])?;
        assert_eq!(query().unwrap_err().kind(), ErrorKind::UnexpectedEof);
        idle(Some("agents"), &f.dir).unwrap_err();
        assert!(!f.dir.join("attempted").exists());
        Ok(())
    }

    #[test]
    fn an_invalid_attempt_directory_is_not_idle() -> io::Result<()> {
        let f = Fixture::new()?;
        let file = f.dir.join("file");
        fs::write(&file, [])?;
        assert_eq!(
            idle(None, &file).unwrap_err().kind(),
            ErrorKind::NotADirectory
        );
        Ok(())
    }

    #[test]
    fn a_delayed_terminal_cannot_open_after_the_attempt_was_released() -> io::Result<()> {
        let f = Fixture::new()?;
        assert!(idle(None, &f.dir)?);
        assert!(idle(None, &f.dir)?);
        assert_eq!(f.run(1000).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert!(!f.dir.join("report.json").exists());
        Ok(())
    }

    #[test]
    fn an_exec_surviving_the_helper_keeps_the_attempt_busy() -> io::Result<()> {
        let f = Fixture::new()?;
        let helper = begin(&f.dir)?;
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        drop(helper);
        let available = idle(None, &f.dir);
        assert!(child.wait()?.success());
        assert!(!available?);
        assert!(idle(None, &f.dir)?);
        Ok(())
    }

    #[test]
    fn failed_discovery_is_not_an_unconfigured_worktree() -> io::Result<()> {
        let f = Fixture::with_mise("echo 'private output' >&2; exit 1")?;
        f.run(1000).unwrap_err();
        let failure = f.observe(Phase::InstallFailed)?;
        assert!(matches!(failure.tools.as_slice(), [t] if t.tool == "mise" && t.file.is_none()));
        assert!(!fs::read_to_string(f.dir.join("report.json"))?.contains("private output"));
        Ok(())
    }

    #[test]
    fn failed_or_incomplete_install_cannot_use_a_substitute() -> io::Result<()> {
        for exit in [0, 1] {
            let f = Fixture::configured(&format!(
                r#"
                case "$1" in
                install) echo 'private output' >&2; exit {exit} ;;
                ls) printf '{{"already":[{{"installed":true,"version":"1"}}],"node":[{{"installed":false,"version":"24.5.0","source":{{"path":"%s/.mise/conf.d/node.toml"}}}}]}}' "$PWD" ;;
                exec) touch substitute ;;
                esac"#
            ))?;
            assert_eq!(f.run(2000).unwrap_err().kind(), ErrorKind::Other);
            let failure = f.observe(Phase::InstallFailed)?;
            assert!(
                matches!(failure.tools.as_slice(), [t] if t.tool == "node" && t.version == "24.5.0" && t.file.as_deref() == Some(".mise/conf.d/node.toml"))
            );
            assert!(!f.cwd.join("substitute").exists());
            assert!(!authorized(None, &f.dir)?);
            assert!(!fs::read_to_string(f.dir.join("report.json"))?.contains("private output"));
        }
        Ok(())
    }

    #[test]
    fn a_resolution_error_uses_the_request_not_a_backend_diagnostic() -> io::Result<()> {
        let f = Fixture::with_mise(
            r#"
            [ "$1" = config ] || exit 1
            printf '[{"path":"%s/.mise/config.toml","tools":["node"]}]' "$PWD"
        "#,
        )?;
        f.run(2000).unwrap_err();
        let failure = f.observe(Phase::InstallFailed)?;
        assert!(
            matches!(failure.tools.as_slice(), [t] if t.tool == "node" && t.file.as_deref() == Some(".mise/config.toml"))
        );
        Ok(())
    }

    #[test]
    fn an_expired_source_build_or_lost_authorization_is_not_an_install_failure() -> io::Result<()> {
        let completed = Fixture::configured(
            r#"case "$1" in
                ls) echo '{"node":[{"version":"24.5.0","installed":true}]}' ;;
                exec) shift 2; exec "$@" ;;
            esac"#,
        )?;
        for (f, phase) in [
            (Fixture::configured("sleep 30")?, Phase::Expired),
            (completed, Phase::LaunchExpired),
        ] {
            assert_eq!(f.run(500).unwrap_err().kind(), ErrorKind::TimedOut);
            let result = f.observe(phase)?;
            if phase == Phase::LaunchExpired {
                assert!(matches!(result.tools.as_slice(), [t] if t.version == "24.5.0"));
                assert!(result.duration_ms < 500);
            }
            let argv = ["/bin/sh", "-c", "touch late"].map(str::to_owned);
            authorize(None, &f.dir, ATTEMPT, &argv, &BTreeMap::new())?;
            assert_eq!(f.run(1000).unwrap_err().kind(), ErrorKind::AlreadyExists);
            assert!(!f.cwd.join("late").exists());
        }
        Ok(())
    }

    #[test]
    fn a_prior_helpers_exit_without_timestamps_still_confirms_a_run() -> io::Result<()> {
        let f = Fixture::new()?;
        fs::write(
            f.dir.join("report.json"),
            r#"{"attempt":"deaf42","phase":"exited","duration_ms":42,"tools":[],"exit":7}"#,
        )?;
        let exited = f.observe(Phase::Exited)?;
        assert_eq!(exited.exit, Some(7));
        assert_eq!((exited.started_at, exited.exited_at), (None, None));
        assert_eq!(exited.codex_home, None);
        Ok(())
    }

    #[test]
    fn oversized_mise_output_cannot_be_used_as_an_activation() -> io::Result<()> {
        let f = Fixture::new()?;
        let data = f.cwd.join("environment");
        File::create(&data)?.set_len(DATA_LIMIT as u64 + 1)?;
        let mut command = Command::new("/bin/cat");
        command.arg(data);
        let err = bounded(command, clock::now_ms() + 2000, true).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        Ok(())
    }

    #[test]
    fn an_oversized_report_cannot_replace_the_last_receipt() -> io::Result<()> {
        let f = Fixture::with_mise("exit 1")?;
        f.run(2000).unwrap_err();
        let mut receipt = f.observe(Phase::InstallFailed)?;
        receipt
            .tools
            .resize(REPORT_LIMIT / 32, diagnostic("node", "24", None));
        let err = receipt.publish(&f.dir, Phase::Ready).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert_eq!(f.observe(Phase::InstallFailed)?.tools.len(), 1);
        Ok(())
    }

    #[test]
    fn a_terminal_cannot_report_unbounded_output_or_another_projects_path() -> io::Result<()> {
        let f = Fixture::new()?;
        let path = f.dir.join("report.json");
        fs::write(&path, vec![b'x'; REPORT_LIMIT + 1])?;
        assert_eq!(
            report(None, &f.dir, ATTEMPT).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        fs::write(
            path,
            r#"{"attempt":"deaf42","phase":"install_failed","duration_ms":1,"tools":[{"tool":"node","version":"24","file":"../elsewhere/mise.toml"}]}"#,
        )?;
        assert_eq!(
            report(None, &f.dir, ATTEMPT).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        Ok(())
    }

    #[test]
    fn a_hook_warning_despite_success_prevents_launch_without_reporting_its_contents()
    -> io::Result<()> {
        for (command, hook, expected) in [
            ("install", "Postinstall", "mise:postinstall"),
            ("hook-env", "Enter", "mise:enter"),
            ("hook-env", "Cd", "mise:cd"),
            ("install", "private name", "mise:hook"),
        ] {
            let f = Fixture::with_mise(&format!(
                r#"if [ "$1" = "{command}" ]; then
                    echo "mise WARN  {hook} hook in $PWD failed: private command" >&2
                fi
                case "$1" in
                    config) echo '[{{"path":"mise.toml","tools":[]}},{{"path":"tools.toml","tools":["node"]}}]' ;;
                    ls) echo '{{"node":[{{"version":"24.5.0","installed":true,"source":{{"path":"tools.toml"}}}}]}}' ;;
                    exec) shift 2; exec "$@" ;;
                esac"#
            ))?;
            f.run(2000).unwrap_err();
            let failure = f.observe(Phase::InstallFailed)?;
            assert!(
                matches!(failure.tools.as_slice(), [t] if t.tool == expected && t.version == "unknown" && t.file.is_none())
            );
            assert!(!authorized(None, &f.dir)?);
            let receipt = fs::read_to_string(f.dir.join("report.json"))?;
            assert!(!receipt.contains("private"));
        }
        Ok(())
    }

    #[test]
    fn activation_must_succeed_before_requesting_a_bearer() -> io::Result<()> {
        for activation in ["exit 2", "printf 'private output'"] {
            let f = Fixture::configured(&format!(
                r#"
                case "$1" in
                install) exit 0 ;;
                ls) echo '{{}}' ;;
                exec) {activation} ;;
                esac"#
            ))?;
            f.run(2000).unwrap_err();
            let failure = f.observe(Phase::InstallFailed)?;
            assert!(
                matches!(failure.tools.as_slice(), [t] if t.tool == "mise" && t.file.as_deref() == Some("mise.toml"))
            );
            assert!(!authorized(None, &f.dir)?);
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_already_expired_terminal_cannot_use_an_old_permission() -> io::Result<()> {
        let f = Fixture::new()?;
        let argv = ["/bin/sh", "-c", "exit 0"].map(str::to_owned);
        authorize(None, &f.dir, ATTEMPT, &argv, &BTreeMap::new())?;
        let err = run(&f.dir, ATTEMPT.to_owned(), 0).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert_eq!(f.observe(Phase::Expired)?.exit, None);
        Ok(())
    }

    #[test]
    fn neither_foreign_authorization_nor_a_missing_program_confirms_a_start() -> io::Result<()> {
        for attempt in [ATTEMPT, "another"] {
            let f = Fixture::unconfigured()?;
            let argv = ["/missing/program".to_owned()];
            authorize(None, &f.dir, attempt, &argv, &BTreeMap::new())?;
            let err = f.run(1000).unwrap_err();
            assert_eq!(
                err.kind(),
                if attempt == ATTEMPT {
                    ErrorKind::NotFound
                } else {
                    ErrorKind::InvalidData
                }
            );
            let failed = f.observe(Phase::LaunchFailed)?;
            assert_eq!((failed.started_at, failed.exited_at), (None, None));
            assert_eq!(failed.exit, None);
        }
        Ok(())
    }
}
