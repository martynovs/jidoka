//! How the Outpost starts each kind of Agent, from what the research found of their command lines
//! ([MCP injection](../../../docs/research/agent-mcp-additive-injection.md)): the argument list and the environment, with the Brief in a
//! file, the Outpost's MCP endpoint added to whatever the repository already configures, and no bearer in either.
//! The Factory knows every kind of Agent; the Outpost advertises only the kinds it can start here.

use std::collections::BTreeMap;
use std::path::Path;

use jidoka_domain::agent::AgentKind;

/// The kinds of Agent this Outpost advertises: Pi is not among them until it can be given the MCP endpoint.
pub const ADVERTISED: [AgentKind; 2] = [AgentKind::ClaudeCode, AgentKind::Codex];

/// What an Agent is started with.
#[derive(Debug, Clone, Copy)]
pub struct Launch<'a> {
    /// The URL of the Outpost's MCP endpoint, as the Agent reaches it on its Host.
    pub mcp_url: &'a str,
    /// The command that prints the Agent's bearer header; the Agent runs it, so no bearer is in the argument list.
    pub bearer_helper: &'a str,
    /// The file that holds the Brief.
    pub brief: &'a Path,
}

/// The kind has no command line here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub AgentKind);

/// The program, its arguments and its environment for the Agent of a kind.
///
/// # Errors
/// [`Unsupported`] for a kind this Outpost does not advertise.
pub fn command(
    kind: AgentKind,
    launch: &Launch<'_>,
) -> Result<(Vec<String>, BTreeMap<String, String>), Unsupported> {
    let brief = launch.brief.display().to_string();
    match kind {
        AgentKind::ClaudeCode => Ok((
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
                // Without this the Agent stops at a permission prompt the first time it calls a tool of the endpoint.
                "--allowedTools".to_owned(),
                "mcp__jidoka__*".to_owned(),
                "--append-system-prompt-file".to_owned(),
                brief,
                "Begin the work described in your Brief.".to_owned(),
            ],
            BTreeMap::from([("DISABLE_UPDATES".to_owned(), "1".to_owned())]),
        )),
        AgentKind::Codex => {
            let setting = |key: &str, value: &str| {
                format!("{key}={}", serde_json::to_string(value).unwrap_or_default())
            };
            Ok((
                vec![
                    "codex".to_owned(),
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
                    // Codex takes the Brief as its first prompt: it is told where the file is.
                    format!("Your Brief is in {brief}: read it first, and follow it."),
                ],
                BTreeMap::new(),
            ))
        }
        AgentKind::Pi => Err(Unsupported(kind)),
    }
}
