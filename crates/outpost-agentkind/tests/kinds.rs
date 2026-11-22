//! The command line of each kind of Agent.

use std::path::Path;

use jidoka_outpost_agentkind::{Kind, Launch, Unsupported};

fn launch(resume: bool, model: Option<&'static str>) -> Launch<'static> {
    Launch {
        session: "0b1c2d3e",
        resume,
        model,
        mcp_url: "http://127.0.0.1:18111/mcp",
        bearer_helper: Path::new("/run/jidoka/w1/helper"),
        brief: Path::new("/run/jidoka/w1/brief.md"),
    }
}

#[test]
fn names_round_trip() {
    for kind in [Kind::ClaudeCode, Kind::Codex, Kind::Pi] {
        assert_eq!(Kind::from_name(kind.name()), Some(kind));
        assert_ne!(kind.program(), "");
    }
    assert_eq!(Kind::from_name("gemini"), None);
    assert_eq!(Kind::ClaudeCode.program(), "claude");
}

#[test]
fn claude_code_starts_and_resumes_a_session_with_the_endpoint_added() {
    let start = Kind::ClaudeCode.arguments(&launch(false, None)).unwrap();
    assert_eq!(&start[..2], ["--session-id", "0b1c2d3e"]);
    let resume = Kind::ClaudeCode
        .arguments(&launch(true, Some("opus")))
        .unwrap();
    assert_eq!(&resume[..4], ["--resume", "0b1c2d3e", "--model", "opus"]);
    let config = &resume[resume.iter().position(|a| a == "--mcp-config").unwrap() + 1];
    assert!(
        config.contains(r#""url":"http://127.0.0.1:18111/mcp""#),
        "{config}"
    );
    assert!(
        config.contains(r#""headersHelper":"/run/jidoka/w1/helper""#),
        "{config}"
    );
    assert!(
        !resume.iter().any(|a| a == "--strict-mcp-config"),
        "the repository's own servers stay"
    );
    assert!(
        resume
            .windows(2)
            .any(|pair| pair == ["--allowedTools", "mcp__jidoka__*"]),
        "or the Agent waits at a permission prompt"
    );
    assert!(resume.ends_with(&[
        "--append-system-prompt-file".to_owned(),
        "/run/jidoka/w1/brief.md".to_owned()
    ]));
}

#[test]
fn codex_takes_its_configuration_as_overrides_and_the_brief_as_its_first_prompt() {
    let start = Kind::Codex.arguments(&launch(false, Some("gpt"))).unwrap();
    assert_eq!(&start[..2], ["--model", "gpt"]);
    assert!(start.contains(&r#"mcp_servers.jidoka.url="http://127.0.0.1:18111/mcp""#.to_owned()));
    assert!(
        start.contains(
            &r#"mcp_servers.jidoka.http_headers_helper="/run/jidoka/w1/helper""#.to_owned()
        )
    );
    assert!(start.contains(&"check_for_update_on_startup=false".to_owned()));
    assert!(
        start.last().unwrap().contains("/run/jidoka/w1/brief.md"),
        "the Brief is the first prompt"
    );
}

#[test]
fn what_a_kind_cannot_do_yet_is_refused_not_left_out() {
    // Codex chooses the id of a new session itself, so the Outpost's id names nothing to resume.
    assert_eq!(
        Kind::Codex.arguments(&launch(true, None)),
        Err(Unsupported::Resume(Kind::Codex))
    );
    // Pi takes an MCP server only from an extension file: without one it would run with no tools.
    for resume in [false, true] {
        assert_eq!(
            Kind::Pi.arguments(&launch(resume, None)),
            Err(Unsupported::Tools(Kind::Pi))
        );
    }
}

#[test]
fn no_bearer_is_in_any_argument_list_and_no_secret_in_the_environment() {
    for kind in [Kind::ClaudeCode, Kind::Codex] {
        let all = kind.arguments(&launch(false, None)).unwrap().join(" ");
        assert!(!all.to_lowercase().contains("bearer"), "{kind:?}: {all}");
    }
    assert_eq!(
        Kind::ClaudeCode
            .environment()
            .get("DISABLE_UPDATES")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        Kind::Pi
            .environment()
            .get("PI_SKIP_VERSION_CHECK")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(Kind::Codex.environment().len(), 0);
}
