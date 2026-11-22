//! How each kind of Agent is started, resumed and pointed at the Outpost's MCP endpoint, from what the research found of their
//! command lines ([MCP injection](../../../docs/research/agent-mcp-additive-injection.md), [Pi](../../../docs/research/pi-agent.md),
//! [mise](../../../docs/research/mise.md)). An Agent's state is read from its terminal and its exit, the same for all three, so nothing
//! here observes: it only builds the argument list and the environment.

use std::collections::BTreeMap;
use std::path::Path;

/// The kind of an Agent: the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Claude Code.
    ClaudeCode,
    /// Codex.
    Codex,
    /// Pi.
    Pi,
}

/// What an Agent is started with.
#[derive(Debug, Clone, Copy)]
pub struct Launch<'a> {
    /// The id of the Session, kept by the Outpost for the Worker: the same for a start and a resume of the Role's work on the issue.
    pub session: &'a str,
    /// Whether this resumes the Session rather than begins it.
    pub resume: bool,
    /// The model, in the spelling of the kind, when the Role's configuration names one.
    pub model: Option<&'a str>,
    /// The URL of the Outpost's MCP endpoint, as the Agent reaches it on its Host.
    pub mcp_url: &'a str,
    /// The command that prints the Agent's bearer header; the Agent runs it, and no bearer is in the argument list.
    pub bearer_helper: &'a Path,
    /// The file that holds the Brief.
    pub brief: &'a Path,
}

impl Kind {
    /// The name the configuration uses.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Pi => "pi",
        }
    }

    /// The kind a configuration names.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::ClaudeCode, Self::Codex, Self::Pi]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    /// The program, found by its name on the toolchain the Outpost owns (the Outpost starts it by the absolute path of its pinned binary).
    #[must_use]
    pub fn program(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
        }
    }

    /// The argument list, without the program: a start or a resume of the Session, with the Outpost's MCP endpoint added to whatever the
    /// repository already configures.
    ///
    /// # Errors
    /// [`Unsupported`] for what no command line of the kind can do yet.
    pub fn arguments(self, launch: &Launch<'_>) -> Result<Vec<String>, Unsupported> {
        let helper = launch.bearer_helper.display().to_string();
        let brief = launch.brief.display().to_string();
        let mut arguments: Vec<String> = Vec::new();
        match self {
            Self::ClaudeCode => {
                arguments.extend(
                    if launch.resume {
                        ["--resume", launch.session]
                    } else {
                        ["--session-id", launch.session]
                    }
                    .map(str::to_owned),
                );
                if let Some(model) = launch.model {
                    arguments.extend(["--model".to_owned(), model.to_owned()]);
                }
                arguments.extend([
                    "--mcp-config".to_owned(),
                    // The configuration is inline JSON: the endpoint, and the helper that prints the bearer.
                    format!(
                        r#"{{"mcpServers":{{"jidoka":{{"type":"http","url":"{}","headersHelper":"{}","alwaysLoad":true}}}}}}"#,
                        launch.mcp_url, helper
                    ),
                    // Without this the Agent stops at a permission prompt the first time it calls a tool of the endpoint.
                    "--allowedTools".to_owned(),
                    "mcp__jidoka__*".to_owned(),
                    "--append-system-prompt-file".to_owned(),
                    brief,
                ]);
            }
            Self::Codex => {
                if launch.resume {
                    return Err(Unsupported::Resume(self));
                }
                if let Some(model) = launch.model {
                    arguments.extend(["--model".to_owned(), model.to_owned()]);
                }
                arguments.extend([
                    "-c".to_owned(),
                    format!(r#"mcp_servers.jidoka.url="{}""#, launch.mcp_url),
                    "-c".to_owned(),
                    format!(r#"mcp_servers.jidoka.http_headers_helper="{helper}""#),
                    "-c".to_owned(),
                    r#"mcp_servers.jidoka.default_tools_approval_mode="approve""#.to_owned(),
                    "-c".to_owned(),
                    "check_for_update_on_startup=false".to_owned(),
                ]);
                // Codex takes the Brief as its first prompt: it is told where the file is.
                arguments.push(format!(
                    "Your Brief is in {brief}: read it first, and follow it."
                ));
            }
            Self::Pi => return Err(Unsupported::Tools(self)),
        }
        Ok(arguments)
    }

    /// The environment that stops the Agent from updating itself under a toolchain the Outpost pins; none of it is a secret.
    #[must_use]
    pub fn environment(self) -> BTreeMap<String, String> {
        let pairs: &[(&str, &str)] = match self {
            Self::ClaudeCode => &[("DISABLE_UPDATES", "1")],
            Self::Codex => &[],
            Self::Pi => &[("PI_SKIP_VERSION_CHECK", "1")],
        };
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }
}

/// What no command line of a kind can do yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// The kind has no way yet to be given the Outpost's tools: Pi takes an MCP server only from an extension file.
    Tools(Kind),
    /// The kind chooses the id of a session itself, so the Outpost's own id cannot name it to resume.
    Resume(Kind),
}
