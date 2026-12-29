//! How the Outpost starts each kind of Agent, from what the research found of their command lines
//! ([MCP injection](../../../docs/research/agent-mcp-additive-injection.md)): the argument list and the environment, with the Brief in a
//! file, the Outpost's MCP endpoint added to whatever the repository already configures, and no bearer in either.
//! The Factory knows every kind of Agent; the Outpost advertises only the kinds it can start here.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use jidoka_domain::agent::AgentKind;

use crate::agent_files;

/// The kinds of Agent this Outpost knows how to start.
pub const ADVERTISED: [AgentKind; 6] = AgentKind::ALL;

/// The executable name of an Agent kind on `PATH`.
#[must_use]
pub const fn binary_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Pi => "pi",
        AgentKind::Agy => "agy",
        AgentKind::OpenCode => "opencode",
        AgentKind::Freehand => "freehand",
    }
}

/// Whether `kind` can structurally enforce `read_only` Roles (no shell, no writes).
#[must_use]
pub const fn supports_read_only(kind: AgentKind) -> bool {
    !matches!(kind, AgentKind::Freehand)
}

/// CLI flags required on an Agent binary's `--help` output to enforce `read_only` Roles.
#[must_use]
pub const fn read_only_flags(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::ClaudeCode => &["--permission-mode", "--disallowedTools", "--allowedTools"],
        AgentKind::Codex => &["--sandbox", "--ask-for-approval"],
        AgentKind::Pi => &["--tools"],
        AgentKind::Agy => &["--sandbox"],
        AgentKind::OpenCode => &["--standalone", "--prompt"],
        AgentKind::Freehand => &[],
    }
}

/// Verify that `kind` can run a `read_only` Role, searching `dirs` for its binary.
///
/// # Errors
/// Describes why `kind` cannot enforce `read_only`.
pub fn verify_read_only_in(kind: AgentKind, dirs: &[PathBuf]) -> Result<(), String> {
    if !supports_read_only(kind) {
        return Err(format!(
            "{} does not support structural read_only Role enforcement",
            kind.name()
        ));
    }
    let name = binary_name(kind);
    if let Some(binary) = dirs
        .iter()
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
    {
        verify_binary_flags(kind, &binary).map_err(|missing| {
            format!(
                "{} ({}) is missing read_only CLI flag(s): {}",
                kind.name(),
                binary.display(),
                missing.join(", ")
            )
        })?;
    }
    Ok(())
}

/// Verify that `kind` can run a `read_only` Role: refuses unsupported Agent kinds fail-closed,
/// and when the binary is present on `PATH`, verifies its `--help` lists every required flag.
///
/// # Errors
/// Describes why `kind` cannot enforce `read_only`.
pub fn verify_read_only_support(kind: AgentKind) -> Result<(), String> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    verify_read_only_in(kind, &dirs)
}

pub(crate) fn verify_read_only_support_as(
    user: Option<&str>,
    kind: AgentKind,
) -> Result<(), String> {
    let Some(user) = user else {
        return verify_read_only_support(kind);
    };
    if read_only_flags(kind).is_empty() {
        return Err(format!("{} cannot enforce read_only", kind.name()));
    }
    let binary = agent_files::which(Some(user), binary_name(kind))
        .ok_or_else(|| format!("{} is not on the Agents' PATH", kind.name()))?;
    let output = agent_files::shell_with_path(Some(user), "exec \"$1\" --help")
        .map_err(|error| error.to_string())?
        .arg(&binary)
        .output()
        .map_err(|error| format!("{}: {error}", binary.display()))?;
    let help = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    check_help_flags(kind, &help).map_err(|missing| {
        format!(
            "{} is missing read_only CLI flag(s): {}",
            binary.display(),
            missing.join(", ")
        )
    })
}

/// Verify that `help_output` lists every CLI flag required to enforce `read_only` for `kind`.
///
/// # Errors
/// Returns the missing CLI flags when any required flag is absent from `help_output`.
pub fn check_help_flags(kind: AgentKind, help_output: &str) -> Result<(), Vec<&'static str>> {
    let missing: Vec<&'static str> = read_only_flags(kind)
        .iter()
        .copied()
        .filter(|flag| !help_output.contains(flag))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing)
    }
}

/// Run `<binary> --help` and verify every `read_only` CLI flag required for `kind` is advertised.
///
/// # Errors
/// Returns the missing CLI flags (or all required flags if the binary failed to run).
pub fn verify_binary_flags(kind: AgentKind, binary: &Path) -> Result<(), Vec<&'static str>> {
    let Ok(output) = std::process::Command::new(binary).arg("--help").output() else {
        return Err(read_only_flags(kind).to_vec());
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    check_help_flags(kind, &combined)
}

/// The Agent kinds whose executable is present on `PATH`.
#[must_use]
pub fn provisioned_agents() -> Vec<AgentKind> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    provisioned_agents_in(&dirs)
}

pub(crate) fn provisioned_agents_as(user: Option<&str>) -> Vec<AgentKind> {
    if user.is_none() {
        return provisioned_agents();
    }
    ADVERTISED
        .into_iter()
        .filter(|&kind| agent_files::which(user, binary_name(kind)).is_some())
        .collect()
}

/// The Agent kinds whose executable is present in any directory of `dirs`.
#[must_use]
pub fn provisioned_agents_in(dirs: &[PathBuf]) -> Vec<AgentKind> {
    ADVERTISED
        .into_iter()
        .filter(|&kind| {
            dirs.iter()
                .any(|dir| is_executable(&dir.join(binary_name(kind))))
        })
        .collect()
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// What an Agent is started with.
#[derive(Debug, Clone, Copy)]
pub struct Launch<'a> {
    /// The URL of the Outpost's MCP endpoint, as the Agent reaches it on its Host.
    pub mcp_url: &'a str,
    /// The command that prints the Agent's bearer header; the Agent runs it, so no bearer is in the argument list.
    pub bearer_helper: &'a str,
    /// The file that holds the Agent's per-Run bearer token.
    pub bearer_file: &'a Path,
    /// The file that holds the Brief.
    pub brief: &'a Path,
    /// Whether the Worktree already holds a conversation of an Agent of this kind: it goes on from where it stands.
    pub resume: bool,
    /// The id of the Session of the issue and Role, which Pi opens or makes in the directory it runs in.
    pub session: &'a str,
    /// The file that registers the MCP endpoint with Pi for this run (`pi_extension`).
    pub extension: &'a Path,
    /// The per-Worker `FREEHAND_HOME` directory prepared for Freehand.
    pub freehand_home: &'a Path,
    /// The directory the Agent runs in: Codex and Antigravity are told it is trusted.
    pub directory: &'a Path,
    /// The address of the Outpost's receiver of OpenTelemetry, when it serves one: an Agent that can export is told to export there.
    pub telemetry: Option<&'a str>,
    /// The id of the Worker, as what the Agent exports is tagged.
    pub worker: &'a str,
    /// Optional model identifier to pass to the Agent at launch.
    pub model: Option<&'a str>,
    /// Optional reasoning or thinking effort level to pass to the Agent at launch.
    pub effort: Option<&'a str>,
    /// Optional Subscription identifier exposed to the Worker as `JIDOKA_SUBSCRIPTION`.
    pub subscription: Option<&'a str>,
    /// Whether this Role runs under driver-enforced read-only restrictions (no shell, no writes).
    pub read_only: bool,
    /// Optional read-only hooks directory injected via `GIT_CONFIG_COUNT` for AI-trailer stripping.
    pub git_hooks_dir: Option<&'a Path>,
}

/// Whose an Agent's exports are, as the variable that every exporter reads says it: none when the Outpost has no receiver.
fn tag(launch: &Launch<'_>) -> BTreeMap<String, String> {
    launch.telemetry.map_or_else(BTreeMap::new, |_| {
        BTreeMap::from([(
            "OTEL_RESOURCE_ATTRIBUTES".to_owned(),
            format!("{}={}", crate::otlp::WORKER, launch.worker),
        )])
    })
}

/// What an Agent that exports from the environment is told: where, and whose it is.
fn telemetry(launch: &Launch<'_>) -> BTreeMap<String, String> {
    let mut env = tag(launch);
    if let Some(url) = launch.telemetry {
        env.insert("OTEL_EXPORTER_OTLP_ENDPOINT".to_owned(), url.to_owned());
    }
    env
}

/// What Claude Code needs to export its logs, and only its logs, as `http/json`, which is what the Outpost takes.
fn claude_telemetry(launch: &Launch<'_>) -> BTreeMap<String, String> {
    let mut env = telemetry(launch);
    if !env.is_empty() {
        env.extend(
            [
                ("CLAUDE_CODE_ENABLE_TELEMETRY", "1"),
                ("OTEL_LOGS_EXPORTER", "otlp"),
                ("OTEL_METRICS_EXPORTER", "none"),
                ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json"),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned())),
        );
    }
    env
}

/// The extension that gives a Pi run the Outpost's MCP endpoint, as research found Pi takes one for a single run and with nothing in the
/// repository: the endpoint is registered when Pi loads it, its tools are declared to the model, and the bearer is what `bearer_helper`
/// prints when Pi asks for it, so that none is in the file or the argument list. It exports nothing: Pi's Usage is posted by the
/// `@martynovs/pi-token-usage-otel` extension registered in the Pi configuration of the machine, which reads what `telemetry` sets, and a call
/// counted by both would be counted twice.
#[must_use]
pub fn pi_extension(mcp_url: &str, bearer_helper: &str) -> String {
    let text = |value: &str| serde_json::to_string(value).unwrap_or_default();
    format!(
        "export default function (pi) {{\n  pi.registerMcpServer(\"jidoka\", {{\n    url: {},\n    headers: {{ Authorization: {} }},\n    exposure: \"direct\",\n  }});\n}}\n",
        text(mcp_url),
        text(&format!("!{bearer_helper}")),
    )
}

/// The program, its arguments and its environment for the Agent of a kind. A Session is the conversation of the directory the Agent is run
/// in, which is the Worktree of an issue and a Role: a run that resumes goes on with the latest of it, and so a Worker that replaces another
/// one continues what the other had begun.
#[must_use]
pub fn command(kind: AgentKind, launch: &Launch<'_>) -> (Vec<String>, BTreeMap<String, String>) {
    let normalized = Launch {
        model: non_empty(launch.model),
        effort: non_empty(launch.effort),
        subscription: non_empty(launch.subscription),
        ..*launch
    };
    let (mut argv, mut env) = started(kind, &normalized);
    if let Some(sub) = normalized.subscription {
        env.insert("JIDOKA_SUBSCRIPTION".to_owned(), sub.to_owned());
    }
    if normalized.read_only {
        env.insert("JIDOKA_READ_ONLY".to_owned(), "1".to_owned());
    }
    if let Some(hooks_dir) = normalized.git_hooks_dir {
        env.insert("GIT_CONFIG_COUNT".to_owned(), "1".to_owned());
        env.insert("GIT_CONFIG_KEY_0".to_owned(), "core.hooksPath".to_owned());
        env.insert(
            "GIT_CONFIG_VALUE_0".to_owned(),
            hooks_dir.display().to_string(),
        );
    }
    // The last argument is the first prompt: a run that resumes says another.
    if launch.resume {
        drop(argv.pop());
        let brief_resume = format!(
            "Your Brief is in {}: it may have changed since you last read it, so read it again, and go on from where you stood.",
            launch.brief.display()
        );
        match kind {
            AgentKind::ClaudeCode => {
                argv.insert(1, "--continue".to_owned());
                argv.push(
                    "Go on with the work described in your Brief, from where the conversation stands."
                        .to_owned(),
                );
            }
            AgentKind::Pi => {
                // The session id opens the conversation of the directory when there is one, so the same arguments start and resume.
                argv.push(
                    "Go on with the work described in your Brief, from where the conversation stands."
                        .to_owned(),
                );
            }
            AgentKind::Codex => {
                argv.push("resume".to_owned());
                argv.push("--last".to_owned());
                argv.push(brief_resume);
            }
            AgentKind::Agy | AgentKind::OpenCode => {
                argv.insert(1, "--continue".to_owned());
                argv.push(brief_resume);
            }
            AgentKind::Freehand => {
                argv.insert(1, "-c".to_owned());
                argv.push(brief_resume);
            }
        }
    }
    (argv, env)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn started(kind: AgentKind, launch: &Launch<'_>) -> (Vec<String>, BTreeMap<String, String>) {
    let brief = launch.brief.display().to_string();
    match kind {
        AgentKind::ClaudeCode => started_claude(launch, brief),
        AgentKind::Codex => started_codex(launch, &brief),
        AgentKind::Pi => started_pi(launch, brief),
        AgentKind::Agy => started_agy(launch, &brief),
        AgentKind::OpenCode => started_opencode(launch, &brief),
        AgentKind::Freehand => started_freehand(launch, &brief),
    }
}

fn started_claude(launch: &Launch<'_>, brief: String) -> (Vec<String>, BTreeMap<String, String>) {
    let mut argv = vec![
        "claude".to_owned(),
        "--mcp-config".to_owned(),
        // The configuration is inline JSON: the endpoint, and the helper that prints the bearer.
        serde_json::json!({"mcpServers": {"jidoka": {
            "type": "http",
            "url": launch.mcp_url,
            "headersHelper": launch.bearer_helper,
            "alwaysLoad": true,
        }}})
        .to_string(),
    ];
    if launch.read_only {
        argv.extend([
            "--permission-mode".to_owned(),
            "dontAsk".to_owned(),
            "--disallowedTools".to_owned(),
            "Bash,Edit,Write,NotebookEdit".to_owned(),
            "--allowedTools".to_owned(),
            "Read,Glob,Grep,mcp__jidoka__*".to_owned(),
        ]);
    } else {
        // No permission prompt waits for a person: the Agent works unrestricted, on a machine and in a Worktree that are its own.
        argv.extend([
            "--dangerously-skip-permissions".to_owned(),
            "--allowedTools".to_owned(),
            "mcp__jidoka__*".to_owned(),
        ]);
    }
    argv.extend(["--append-system-prompt-file".to_owned(), brief]);
    if let Some(model) = launch.model {
        argv.push("--model".to_owned());
        argv.push(model.to_owned());
    }
    if let Some(effort) = launch.effort {
        argv.push("--effort".to_owned());
        argv.push(effort.to_owned());
    }
    argv.push("Begin the work described in your Brief.".to_owned());
    (
        argv,
        [("DISABLE_UPDATES".to_owned(), "1".to_owned())]
            .into_iter()
            .chain(claude_telemetry(launch))
            .collect(),
    )
}

fn started_codex(launch: &Launch<'_>, brief: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let setting = |key: &str, value: &str| {
        format!("{key}={}", serde_json::to_string(value).unwrap_or_default())
    };
    let mut argv = vec!["codex".to_owned()];
    if launch.read_only {
        argv.extend([
            "--sandbox".to_owned(),
            "read-only".to_owned(),
            "--ask-for-approval".to_owned(),
            "never".to_owned(),
        ]);
    } else {
        // No approval and no sandbox: the Agent works unrestricted, and its Worktree is trusted without a dialog.
        argv.push("--dangerously-bypass-approvals-and-sandbox".to_owned());
    }
    argv.extend([
        "-c".to_owned(),
        format!(
            "projects={{{}={{trust_level=\"trusted\"}}}}",
            serde_json::to_string(&launch.directory.display().to_string()).unwrap_or_default()
        ),
        "-c".to_owned(),
        setting("mcp_servers.jidoka.url", launch.mcp_url),
        "-c".to_owned(),
        setting(
            "mcp_servers.jidoka.http_headers_helper",
            launch.bearer_helper,
        ),
        "-c".to_owned(),
        "mcp_servers.jidoka.default_tools_approval_mode=\"approve\"".to_owned(),
        "-c".to_owned(),
        "check_for_update_on_startup=false".to_owned(),
    ]);
    // Codex exports its logs where its own configuration says, and only its logs: no metrics exporter is named.
    if let Some(url) = launch.telemetry {
        argv.push("-c".to_owned());
        argv.push(format!(
            "otel.exporter={{otlp-http={{endpoint={},protocol=\"json\"}}}}",
            serde_json::to_string(&format!("{url}/v1/logs")).unwrap_or_default()
        ));
    }
    if let Some(model) = launch.model {
        argv.push("-m".to_owned());
        argv.push(model.to_owned());
    }
    if let Some(effort) = launch.effort {
        argv.push("-c".to_owned());
        argv.push(setting("model_reasoning_effort", effort));
    }
    // Codex takes the Brief as its first prompt: it is told where the file is.
    argv.push(format!(
        "Your Brief is in {brief}: read it first, and follow it."
    ));
    (argv, tag(launch))
}

fn started_pi(launch: &Launch<'_>, brief: String) -> (Vec<String>, BTreeMap<String, String>) {
    let mut argv = vec!["pi".to_owned()];
    if launch.read_only {
        argv.extend(["--tools".to_owned(), "read,grep,find,ls".to_owned()]);
    } else {
        // No dialog may wait for a person: the Worktree's own files are trusted, and the Agent works unrestricted.
        argv.push("--approve".to_owned());
    }
    argv.extend([
        "--session-id".to_owned(),
        launch.session.to_owned(),
        "-e".to_owned(),
        launch.extension.display().to_string(),
        "--append-system-prompt".to_owned(),
        brief,
    ]);
    if let Some(model) = launch.model {
        argv.push("--model".to_owned());
        argv.push(model.to_owned());
    }
    if let Some(effort) = launch.effort {
        argv.push("--thinking".to_owned());
        argv.push(effort.to_owned());
    }
    argv.push("Begin the work described in your Brief.".to_owned());
    (
        argv,
        // The version check would ask the network; the program status is how the Factory's driver sees whether it works.
        [
            ("PI_SKIP_VERSION_CHECK".to_owned(), "1".to_owned()),
            ("PI_PROGRAM_STATUS".to_owned(), "1".to_owned()),
        ]
        .into_iter()
        .chain(telemetry(launch))
        .collect(),
    )
}

fn started_agy(launch: &Launch<'_>, brief: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let settings = serde_json::json!({
        "trustedWorkspaces": [launch.directory.display().to_string()],
        "artifactReviewPolicy": "always-proceed",
        "notifications": false,
        "showTips": false,
        "showFeedbackSurvey": false,
    })
    .to_string();
    let mut argv = vec!["agy".to_owned()];
    if launch.read_only {
        argv.extend(["--sandbox".to_owned(), "read-only".to_owned()]);
    } else {
        argv.push("--dangerously-skip-permissions".to_owned());
    }
    argv.extend(["--settings".to_owned(), settings]);
    if let Some(model) = launch.model {
        argv.push("--model".to_owned());
        argv.push(model.to_owned());
    }
    if let Some(effort) = launch.effort {
        argv.push("--effort".to_owned());
        argv.push(effort.to_owned());
    }
    argv.push("-i".to_owned());
    argv.push(format!(
        "Your Brief is in {brief}: read it first, and follow it."
    ));
    (argv, BTreeMap::new())
}

fn started_opencode(launch: &Launch<'_>, brief: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let bearer_ref = format!("Bearer {{file:{}}}", launch.bearer_file.display());
    let mut config_obj = serde_json::json!({
        "mcp": {
            "jidoka": {
                "type": "remote",
                "url": launch.mcp_url,
                "enabled": true,
                "oauth": false,
                "headers": {
                    "Authorization": bearer_ref,
                }
            }
        }
    });
    if let (Some(model), Some(map)) = (launch.model, config_obj.as_object_mut()) {
        map.insert(
            "model".to_owned(),
            serde_json::Value::String(model.to_owned()),
        );
    }
    if launch.read_only
        && let Some(map) = config_obj.as_object_mut()
    {
        map.insert(
            "permission".to_owned(),
            serde_json::json!({"edit": "deny", "bash": "deny"}),
        );
    }
    let config = config_obj.to_string();
    let mut env = telemetry(launch);
    if !env.is_empty() {
        env.insert(
            "OTEL_EXPORTER_OTLP_PROTOCOL".to_owned(),
            "http/json".to_owned(),
        );
    }
    env.insert("OPENCODE_CONFIG_CONTENT".to_owned(), config);
    let mut argv = vec!["opencode".to_owned(), "--standalone".to_owned()];
    if !launch.read_only {
        argv.push("--auto".to_owned());
    }
    argv.extend([
        "--prompt".to_owned(),
        format!("Your Brief is in {brief}: read it first, and follow it."),
    ]);
    (argv, env)
}

fn started_freehand(launch: &Launch<'_>, brief: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let mut argv = vec!["freehand".to_owned()];
    if let Some(model) = launch.model {
        argv.push("--model".to_owned());
        argv.push(model.to_owned());
    }
    if let Some(effort) = launch.effort {
        argv.push("--effort".to_owned());
        argv.push(effort.to_owned());
    }
    argv.push("-p".to_owned());
    argv.push(format!(
        "Your Brief is in {brief}: read it first, and follow it."
    ));
    (
        argv,
        BTreeMap::from([(
            "FREEHAND_HOME".to_owned(),
            launch.freehand_home.display().to_string(),
        )]),
    )
}

/// The files whose `mcp_servers` Codex merges with the `-c` settings of a run started in `cwd`: the `.codex/config.toml` of the directory and
/// of each directory above it (a trusted project's), the user's (`CODEX_HOME`, else `~/.codex`) and the system's, and its managed one.
#[must_use]
pub fn codex_config_files(cwd: &Path) -> Vec<PathBuf> {
    codex_config_files_as(None, cwd)
}

pub(crate) fn codex_config_files_as(user: Option<&str>, cwd: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = cwd
        .ancestors()
        .map(|dir| dir.join(".codex").join("config.toml"))
        .collect();
    let user_home = if user.is_some() {
        agent_files::home(user).ok().map(|home| home.join(".codex"))
    } else {
        std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))
    };
    files.extend(user_home.map(|dir| dir.join("config.toml")));
    files.push(PathBuf::from("/etc/codex/config.toml"));
    files.push(PathBuf::from("/etc/codex/managed_config.toml"));
    files
}

/// The first of `files` that defines the `jidoka` MCP server. Codex merges the tables of a server of one name key by key, so the Agent of a
/// run that sets `jidoka` itself would get a repository's `command`, `enabled = false` or bearer variable as well: such a run is not started.
/// A file that is not there, cannot be read or is not TOML defines nothing: Codex would not load it either.
#[must_use]
pub fn defines_jidoka(files: &[PathBuf]) -> Option<&Path> {
    defines_jidoka_as(None, files)
}

const AGENT_CONFIG_LIMIT: usize = 1024 * 1024;

pub(crate) fn defines_jidoka_as<'a>(user: Option<&str>, files: &'a [PathBuf]) -> Option<&'a Path> {
    files
        .iter()
        .find(
            |file| match agent_files::read(user, file, AGENT_CONFIG_LIMIT) {
                Ok(bytes) => std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|text| text.parse::<toml::Table>().ok())
                    .and_then(|table| {
                        table
                            .get("mcp_servers")?
                            .as_table()?
                            .get("jidoka")
                            .map(|_| ())
                    })
                    .is_some(),
                // The Agent can load more than we inspect; do not assume there is no conflict.
                Err(err) => err.kind() == ErrorKind::InvalidData,
            },
        )
        .map(PathBuf::as_path)
}

/// Returns the Worktree's `.agents/mcp_config.json` path if it already defines an MCP server named `jidoka`.
#[must_use]
pub fn defines_agy_jidoka(worktree: &Path) -> Option<PathBuf> {
    defines_agy_jidoka_as(None, worktree)
}

pub(crate) fn defines_agy_jidoka_as(user: Option<&str>, worktree: &Path) -> Option<PathBuf> {
    let file = worktree.join(".agents").join("mcp_config.json");
    let bytes = match agent_files::read(user, &file, AGENT_CONFIG_LIMIT) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::InvalidData => return Some(file),
        Err(_) => return None,
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("mcpServers")?
        .as_object()?
        .get("jidoka")
        .map(|_| file)
}

fn git_common_dir(user: Option<&str>, worktree: &Path) -> io::Result<Option<PathBuf>> {
    let dot_git = worktree.join(".git");
    let bytes = match agent_files::read(user, &dot_git, AGENT_CONFIG_LIMIT) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::InvalidInput => return Ok(Some(dot_git)),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let text =
        std::str::from_utf8(&bytes).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    let raw = text
        .trim()
        .strip_prefix("gitdir:")
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "invalid Worktree gitdir"))?;
    let git_dir = worktree.join(raw.trim());
    match agent_files::read(user, &git_dir.join("commondir"), AGENT_CONFIG_LIMIT) {
        Ok(bytes) => {
            let text = std::str::from_utf8(&bytes)
                .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
            Ok(Some(git_dir.join(text.trim())))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Some(git_dir)),
        Err(err) => Err(err),
    }
}

fn ensure_git_excluded(user: Option<&str>, worktree: &Path, pattern: &str) -> io::Result<()> {
    let Some(common_dir) = git_common_dir(user, worktree)? else {
        return Ok(());
    };
    let info = common_dir.join("info");
    let exclude = info.join("exclude");
    let mut updated = match agent_files::read(user, &exclude, AGENT_CONFIG_LIMIT) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(err),
    };
    if updated
        .split(|&byte| byte == b'\n')
        .any(|line| line.trim_ascii() == pattern.as_bytes())
    {
        return Ok(());
    }
    if !updated.is_empty() && !updated.ends_with(b"\n") {
        updated.push(b'\n');
    }
    updated.extend_from_slice(pattern.as_bytes());
    updated.push(b'\n');
    agent_files::create_dir_all(user, &info)?;
    agent_files::write(user, &exclude, &updated, false)
}

fn check_plugin_paths(user: Option<&str>, paths: &[&Path], require_dirs: bool) -> io::Result<()> {
    let status = agent_files::shell(
        user,
        r#"
        check_dirs=$1
        shift
        for path do
            if [ -L "$path" ]; then exit 3; fi
            if [ "$check_dirs" = yes ] && [ ! -d "$path" ]; then exit 4; fi
        done
        "#,
    )
    .arg(if require_dirs { "yes" } else { "no" })
    .args(paths)
    .status()?;
    if status.code() == Some(3) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "refusing to follow symlink in Antigravity plugin path",
        ));
    }
    agent_files::checked(status, "checking Antigravity plugin path")
}

/// Verify that `dir` (`.agents/plugins/jidoka`) and its `.agents/plugins` and `.agents` ancestors are not symlinks.
#[must_use]
pub fn is_safe_agy_plugin_dir(dir: &Path) -> bool {
    is_safe_agy_plugin_dir_as(None, dir)
}

pub(crate) fn is_safe_agy_plugin_dir_as(user: Option<&str>, dir: &Path) -> bool {
    let Some(plugins) = dir.parent() else {
        return false;
    };
    let Some(agents) = plugins.parent() else {
        return false;
    };
    check_plugin_paths(user, &[agents, plugins, dir], true).is_ok()
}

/// Prepare a per-Worker Antigravity plugin inside the Worktree at `.agents/plugins/jidoka/` (git-excluded via `.git/info/exclude`).
///
/// Antigravity rejects plugin paths that escape the Worktree root, so the plugin must live under `.agents/plugins/` inside the Worktree.
///
/// # Errors
/// Returns an I/O error if any ancestor or target file is a symlink or if any plugin or exclusion file cannot be written.
pub fn prepare_agy_plugin(
    worktree: &Path,
    mcp_url: &str,
    bearer: &str,
    tools: &[String],
) -> io::Result<()> {
    prepare_agy_plugin_as(None, worktree, mcp_url, bearer, tools)
}

pub(crate) fn prepare_agy_plugin_as(
    user: Option<&str>,
    worktree: &Path,
    mcp_url: &str,
    bearer: &str,
    tools: &[String],
) -> io::Result<()> {
    let agents_dir = worktree.join(".agents");
    let plugins_root = agents_dir.join("plugins");
    let plugin_dir = plugins_root.join("jidoka");
    let manifest_path = plugin_dir.join("plugin.json");
    let mcp_path = plugin_dir.join("mcp_config.json");
    check_plugin_paths(
        user,
        &[
            &agents_dir,
            &plugins_root,
            &plugin_dir,
            &manifest_path,
            &mcp_path,
        ],
        false,
    )?;
    ensure_git_excluded(user, worktree, "/.agents/plugins/jidoka/")?;
    agent_files::create_dir_all(user, &plugin_dir)?;
    let manifest = serde_json::json!({
        "name": "jidoka",
        "version": "0.1.0",
        "description": "Jidoka Outpost MCP",
    });
    agent_files::write(user, &manifest_path, manifest.to_string().as_bytes(), false)?;
    let eager_tools: serde_json::Map<String, serde_json::Value> = tools
        .iter()
        .map(|tool| (tool.clone(), serde_json::json!({ "eager": true })))
        .collect();
    let mcp = serde_json::json!({
        "mcpServers": {
            "jidoka": {
                "url": mcp_url,
                "headers": { "Authorization": format!("Bearer {bearer}") },
                "tools": eager_tools,
            }
        }
    });
    agent_files::write(user, &mcp_path, mcp.to_string().as_bytes(), false)
}

/// Prepare a per-Worker `FREEHAND_HOME` directory sharing host auth files and injecting `mcp_servers.jidoka` into `config.json`.
///
/// # Errors
/// Returns an I/O error if the directory or config file cannot be written.
pub fn prepare_freehand_home(
    home_dir: &Path,
    host_home: Option<&Path>,
    mcp_url: &str,
    bearer: &str,
) -> io::Result<()> {
    prepare_freehand_home_as(None, home_dir, host_home, mcp_url, bearer)
}

pub(crate) fn prepare_freehand_home_as(
    user: Option<&str>,
    home_dir: &Path,
    host_home: Option<&Path>,
    mcp_url: &str,
    bearer: &str,
) -> io::Result<()> {
    agent_files::create_dir_all(user, home_dir)?;
    let mut config = serde_json::Map::new();
    if let Some(host) = host_home {
        let status = agent_files::shell(
            user,
            r#"
            set -e
            for shared in auth.json models.json; do
                source=$1/$shared
                dest=$2/$shared
                if [ -e "$source" ] && [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
                    /bin/ln -s "$source" "$dest"
                fi
            done
            "#,
        )
        .arg(std::path::absolute(host)?)
        .arg(std::path::absolute(home_dir)?)
        .status()?;
        agent_files::checked(status, "sharing Freehand files")?;
        match agent_files::read(user, &host.join("config.json"), AGENT_CONFIG_LIMIT) {
            Ok(bytes) => {
                if let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(&bytes) {
                    config = map;
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => (),
            Err(err) => return Err(err),
        }
    }
    let servers = config
        .entry("mcp_servers")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !servers.is_object() {
        *servers = serde_json::Value::Object(serde_json::Map::new());
    }
    if let Some(map) = servers.as_object_mut() {
        map.insert(
            "jidoka".to_owned(),
            serde_json::json!({
                "url": mcp_url,
                "headers": { "Authorization": format!("Bearer {bearer}") },
            }),
        );
    }
    let text = serde_json::Value::Object(config).to_string();
    agent_files::write(user, &home_dir.join("config.json"), text.as_bytes(), false)
}
