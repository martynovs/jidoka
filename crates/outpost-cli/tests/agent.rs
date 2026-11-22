//! The command line of each kind of Agent the Outpost starts.

use std::path::Path;

use jidoka_domain::agent::AgentKind;
use jidoka_outpost_cli::agent::{ADVERTISED, Launch, Unsupported, command};

fn launch() -> Launch<'static> {
    Launch {
        mcp_url: "http://127.0.0.1:18111/mcp",
        bearer_helper: "/bin/jidoka-outpost header --file /run/w1.bearer",
        brief: Path::new("/run/w1.brief.md"),
    }
}

#[test]
fn claude_code_gets_the_endpoint_added_the_brief_in_a_file_and_no_bearer() {
    let (argv, env) = command(AgentKind::ClaudeCode, &launch()).unwrap();
    assert_eq!(argv[0], "claude");
    let config = &argv[argv.iter().position(|a| a == "--mcp-config").unwrap() + 1];
    assert!(
        config.contains(r#""url":"http://127.0.0.1:18111/mcp""#),
        "{config}"
    );
    assert!(
        config.contains("jidoka-outpost header --file /run/w1.bearer"),
        "{config}"
    );
    assert!(
        !argv.iter().any(|a| a == "--strict-mcp-config"),
        "the repository's own servers stay"
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--allowedTools", "mcp__jidoka__*"])
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--append-system-prompt-file", "/run/w1.brief.md"])
    );
    assert!(
        !argv.join(" ").to_lowercase().contains("bearer ") && !argv.join(" ").contains("Bearer")
    );
    assert_eq!(env.get("DISABLE_UPDATES").map(String::as_str), Some("1"));
}

#[test]
fn codex_takes_its_configuration_as_overrides_and_the_brief_as_its_first_prompt() {
    let (argv, env) = command(AgentKind::Codex, &launch()).unwrap();
    assert_eq!(argv[0], "codex");
    assert!(argv.contains(&r#"mcp_servers.jidoka.url="http://127.0.0.1:18111/mcp""#.to_owned()));
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert!(env.is_empty());
}

#[test]
fn pi_is_not_advertised_and_has_no_command_line_here() {
    assert_eq!(
        command(AgentKind::Pi, &launch()),
        Err(Unsupported(AgentKind::Pi))
    );
    assert_eq!(ADVERTISED, [AgentKind::ClaudeCode, AgentKind::Codex]);
}

#[test]
fn every_kind_the_outpost_advertises_has_a_command_line() {
    for kind in ADVERTISED {
        assert!(command(kind, &launch()).is_ok(), "{kind:?}");
    }
}
