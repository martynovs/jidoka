//! How each kind of Agent is started, resumed and pointed at the Outpost's MCP endpoint, from what the research found of their
//! command lines ([MCP injection](../../../docs/research/agent-mcp-additive-injection.md), [Pi](../../../docs/research/pi-agent.md),
//! [mise](../../../docs/research/mise.md)). An Agent's state is read from its terminal and its exit, the same for all three, so nothing
//! here observes: it only builds the argument list and the environment.

mod command_line;

pub use command_line::*;
