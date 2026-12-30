//! The kinds of Agent the Factory knows ([Glossary](../../../mdbook/glossary.md#agent)): the program an Agent is. The Factory supports all of them in its
//! rules; which of them an Outpost can run is what that Outpost advertises.

/// The kind of an Agent: its program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentKind {
    /// Claude Code.
    ClaudeCode,
    /// Codex.
    Codex,
    /// Pi.
    Pi,
    /// Antigravity CLI (`agy`).
    Agy,
    /// `OpenCode` (`opencode`).
    OpenCode,
    /// Freehand (`freehand`).
    Freehand,
}

impl AgentKind {
    /// Every kind.
    pub const ALL: [Self; 6] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Pi,
        Self::Agy,
        Self::OpenCode,
        Self::Freehand,
    ];

    /// The name the configuration and the link use.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::Agy => "agy",
            Self::OpenCode => "opencode",
            Self::Freehand => "freehand",
        }
    }

    /// The mise tool approved for this kind's binary.
    #[must_use]
    pub const fn mise_tool(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::Agy => "antigravity-cli",
            Self::OpenCode => "opencode",
            Self::Freehand => "pipx:freehand-ai",
        }
    }

    /// The kind a name stands for.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// Agent releases use three decimal components. A shorter mise version is a prefix.
#[must_use]
pub fn exact_version(version: &str) -> bool {
    let mut parts = version.split('.');
    (0..3).all(|_| {
        parts.next().is_some_and(|part| {
            (part == "0" || !part.starts_with('0'))
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u32>().is_ok()
        })
    }) && parts.next().is_none()
}

/// The kind of Agent the Workers of a Role are, until a Project configures it: Claude Code for every Role.
#[must_use]
pub fn default_kind(_role: &str) -> AgentKind {
    AgentKind::ClaudeCode
}

/// The Role of a Project's Coordinator.
pub const COORDINATOR: &str = "coordinator";

/// The MCP tools the Agent of a Role is granted: the Coordinator's are its own, and every other Role's are the common ones.
#[must_use]
pub fn tools_of(coordinator: bool) -> &'static [&'static str] {
    if coordinator {
        &["requests", "answer", "decide", "escalate", "notice"]
    } else {
        &["done", "ask", "inbox", "push", "sync"]
    }
}
