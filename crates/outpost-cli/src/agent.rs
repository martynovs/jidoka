//! How the Outpost starts each kind of Agent, from what the research found of their command lines
//! ([MCP injection](../../../docs/research/agent-mcp-additive-injection.md)): the argument list and the environment, with the Brief in a
//! file, the Outpost's MCP endpoint added to whatever the repository already configures, and no bearer in either.
//! The Factory knows every kind of Agent; the Outpost advertises only the kinds it can start here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jidoka_domain::agent::AgentKind;

/// The kinds of Agent this Outpost advertises.
pub const ADVERTISED: [AgentKind; 4] = [
    AgentKind::ClaudeCode,
    AgentKind::Codex,
    AgentKind::Pi,
    AgentKind::Agy,
];

/// What an Agent is started with.
#[derive(Debug, Clone, Copy)]
pub struct Launch<'a> {
    /// The URL of the Outpost's MCP endpoint, as the Agent reaches it on its Host.
    pub mcp_url: &'a str,
    /// The command that prints the Agent's bearer header; the Agent runs it, so no bearer is in the argument list.
    pub bearer_helper: &'a str,
    /// The file that holds the Brief.
    pub brief: &'a Path,
    /// Whether the Worktree already holds a conversation of an Agent of this kind: it goes on from where it stands.
    pub resume: bool,
    /// The id of the Session of the issue and Role, which Pi opens or makes in the directory it runs in.
    pub session: &'a str,
    /// The file that registers the MCP endpoint with Pi for this run (`pi_extension`).
    pub extension: &'a Path,
    /// The directory the Agent runs in: Codex and Agy are told it is trusted.
    pub directory: &'a Path,
    /// The directory that holds the MCP configuration of an Agy run (`agy_mcp_config`), outside every Worktree.
    pub config: &'a Path,
    /// The address of the Outpost's receiver of OpenTelemetry, when it serves one: an Agent that can export is told to export there.
    pub telemetry: Option<&'a str>,
    /// The id of the Worker, as what the Agent exports is tagged.
    pub worker: &'a str,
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

/// The MCP configuration that gives an Agy run the Outpost's endpoint: Agy has no flag, no variable and no header helper for it, so the
/// bearer is in the file, which only the Outpost's user reads and which is removed when the Agent ends.
#[must_use]
pub fn agy_mcp_config(mcp_url: &str, bearer: &str) -> String {
    serde_json::json!({"mcpServers": {"jidoka": {
        "serverUrl": mcp_url,
        "headers": {"Authorization": format!("Bearer {bearer}")},
    }}})
    .to_string()
}

/// The program, its arguments and its environment for the Agent of a kind. A Session is the conversation of the directory the Agent is run
/// in, which is the Worktree of an issue and a Role: a run that resumes goes on with the latest of it, and so a Worker that replaces another
/// one continues what the other had begun.
///
#[must_use]
pub fn command(kind: AgentKind, launch: &Launch<'_>) -> (Vec<String>, BTreeMap<String, String>) {
    let (mut argv, env) = started(kind, launch);
    // The last argument is the first prompt: a run that resumes says another.
    if launch.resume {
        drop(argv.pop());
        let reread = format!(
            "Your Brief is in {}: it may have changed since you last read it, so read it again, and go on from where you stood.",
            launch.brief.display()
        );
        if kind == AgentKind::ClaudeCode {
            argv.insert(1, "--continue".to_owned());
            argv.push(
                "Go on with the work described in your Brief, from where the conversation stands."
                    .to_owned(),
            );
        } else if kind == AgentKind::Pi {
            // The session id opens the conversation of the directory when there is one, so the same arguments start and resume.
            argv.push(
                "Go on with the work described in your Brief, from where the conversation stands."
                    .to_owned(),
            );
        } else if kind == AgentKind::Agy {
            // Which conversation `--continue` would pick is not documented, so the Worktree is all an Agy run goes on from.
            argv.push(reread);
        } else {
            argv.push("resume".to_owned());
            argv.push("--last".to_owned());
            argv.push(reread);
        }
    }
    (argv, env)
}

fn started(kind: AgentKind, launch: &Launch<'_>) -> (Vec<String>, BTreeMap<String, String>) {
    let brief = launch.brief.display().to_string();
    match kind {
        AgentKind::ClaudeCode => (
            vec![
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
                // No permission prompt waits for a person: the Agent works unrestricted, on a machine and in a Worktree that are its own.
                "--dangerously-skip-permissions".to_owned(),
                "--allowedTools".to_owned(),
                "mcp__jidoka__*".to_owned(),
                "--append-system-prompt-file".to_owned(),
                brief,
                "Begin the work described in your Brief.".to_owned(),
            ],
            [("DISABLE_UPDATES".to_owned(), "1".to_owned())]
                .into_iter()
                .chain(claude_telemetry(launch))
                .collect(),
        ),
        AgentKind::Codex => {
            let setting = |key: &str, value: &str| {
                format!("{key}={}", serde_json::to_string(value).unwrap_or_default())
            };
            let mut argv = vec![
                "codex".to_owned(),
                // No approval and no sandbox: the Agent works unrestricted, and its Worktree is trusted without a dialog.
                "--dangerously-bypass-approvals-and-sandbox".to_owned(),
                "-c".to_owned(),
                format!(
                    "projects={{{}={{trust_level=\"trusted\"}}}}",
                    serde_json::to_string(&launch.directory.display().to_string())
                        .unwrap_or_default()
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
            ];
            // Codex exports its logs where its own configuration says, and only its logs: no metrics exporter is named.
            if let Some(url) = launch.telemetry {
                argv.push("-c".to_owned());
                argv.push(format!(
                    "otel.exporter={{otlp-http={{endpoint={},protocol=\"json\"}}}}",
                    serde_json::to_string(&format!("{url}/v1/logs")).unwrap_or_default()
                ));
            }
            // Codex takes the Brief as its first prompt: it is told where the file is.
            argv.push(format!(
                "Your Brief is in {brief}: read it first, and follow it."
            ));
            (argv, tag(launch))
        }
        AgentKind::Agy => {
            let config = launch.config.display().to_string();
            (
                vec![
                    "agy".to_owned(),
                    // No permission prompt waits for a person: the Agent works unrestricted, on a machine and in a Worktree that are its own.
                    "--dangerously-skip-permissions".to_owned(),
                    // The directory whose `.agents/mcp_config.json` gives the Agent the Outpost's endpoint.
                    "--add-dir".to_owned(),
                    config.clone(),
                    "--settings".to_owned(),
                    serde_json::json!({"trustedWorkspaces": [launch.directory, config]})
                        .to_string(),
                    // Interactive, so that the session goes on after the first turn; Agy takes the Brief as its first prompt.
                    "-i".to_owned(),
                    format!("Your Brief is in {brief}: read it first, and follow it."),
                ],
                BTreeMap::new(),
            )
        }
        AgentKind::Pi => (
            vec![
                "pi".to_owned(),
                // No dialog may wait for a person: the Worktree's own files are trusted, and the Agent works unrestricted.
                "--approve".to_owned(),
                "--session-id".to_owned(),
                launch.session.to_owned(),
                "-e".to_owned(),
                launch.extension.display().to_string(),
                "--append-system-prompt".to_owned(),
                brief,
                "Begin the work described in your Brief.".to_owned(),
            ],
            // The version check would ask the network; the program status is how the Factory's driver sees whether it works.
            [
                ("PI_SKIP_VERSION_CHECK".to_owned(), "1".to_owned()),
                ("PI_PROGRAM_STATUS".to_owned(), "1".to_owned()),
            ]
            .into_iter()
            .chain(telemetry(launch))
            .collect(),
        ),
    }
}

/// The files whose `mcp_servers` Codex merges with the `-c` settings of a run started in `cwd`: the `.codex/config.toml` of the directory and
/// of each directory above it (a trusted project's), the user's (`CODEX_HOME`, else `~/.codex`) and the system's, and its managed one.
#[must_use]
pub fn codex_config_files(cwd: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = cwd
        .ancestors()
        .map(|dir| dir.join(".codex").join("config.toml"))
        .collect();
    let user = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")));
    files.extend(user.map(|dir| dir.join("config.toml")));
    files.push(PathBuf::from("/etc/codex/config.toml"));
    files.push(PathBuf::from("/etc/codex/managed_config.toml"));
    files
}

/// The first of `files` that defines the `jidoka` MCP server. Codex merges the tables of a server of one name key by key, so the Agent of a
/// run that sets `jidoka` itself would get a repository's `command`, `enabled = false` or bearer variable as well: such a run is not started.
/// A file that is not there, cannot be read or is not TOML defines nothing: Codex would not load it either.
#[must_use]
pub fn defines_jidoka(files: &[PathBuf]) -> Option<&Path> {
    files
        .iter()
        .find(|file| {
            std::fs::read_to_string(file)
                .ok()
                .and_then(|text| text.parse::<toml::Table>().ok())
                .and_then(|table| {
                    table
                        .get("mcp_servers")?
                        .as_table()?
                        .get("jidoka")
                        .map(|_| ())
                })
                .is_some()
        })
        .map(PathBuf::as_path)
}

/// The files whose `mcpServers` Agy may merge with those of the directory it is added: the `.agents/mcp_config.json` of `cwd` and of each
/// directory above it, and the user's (`~/.gemini/config`).
#[must_use]
pub fn agy_config_files(cwd: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = cwd
        .ancestors()
        .map(|dir| dir.join(".agents").join("mcp_config.json"))
        .collect();
    files.extend(std::env::var_os("HOME").map(|home| {
        PathBuf::from(home)
            .join(".gemini")
            .join("config")
            .join("mcp_config.json")
    }));
    files
}

/// The first of `files` that defines the `jidoka` MCP server: Agy documents no rule for configurations of one server name, so such a run is
/// not started. A file that is not there, cannot be read or is not JSON defines nothing.
#[must_use]
pub fn agy_defines_jidoka(files: &[PathBuf]) -> Option<&Path> {
    files
        .iter()
        .find(|file| {
            std::fs::read_to_string(file)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .is_some_and(|json| {
                    json.get("mcpServers")
                        .and_then(|servers| servers.get("jidoka"))
                        .is_some()
                })
        })
        .map(PathBuf::as_path)
}
