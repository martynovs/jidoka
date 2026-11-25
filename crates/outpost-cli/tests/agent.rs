//! The command line of each kind of Agent the Outpost starts.

use std::path::Path;

use jidoka_domain::agent::AgentKind;
use jidoka_outpost_cli::agent::{ADVERTISED, Launch, command};

fn launch() -> Launch<'static> {
    Launch {
        mcp_url: "http://127.0.0.1:18111/mcp",
        bearer_helper: "/bin/jidoka-outpost header --file /run/w1.bearer",
        brief: Path::new("/run/w1.brief.md"),
        resume: false,
        session: "i1-developer-1a2b",
        extension: Path::new("/run/w1.pi.mjs"),
        directory: Path::new("/work/w1"),
    }
}

#[test]
fn claude_code_gets_the_endpoint_added_the_brief_in_a_file_and_no_bearer() {
    let (argv, env) = command(AgentKind::ClaudeCode, &launch());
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
    assert!(
        argv.contains(&"--dangerously-skip-permissions".to_owned()),
        "no prompt waits for a person"
    );
}

#[test]
fn codex_takes_its_configuration_as_overrides_and_the_brief_as_its_first_prompt() {
    let (argv, env) = command(AgentKind::Codex, &launch());
    assert_eq!(argv[0], "codex");
    assert!(argv.contains(&r#"mcp_servers.jidoka.url="http://127.0.0.1:18111/mcp""#.to_owned()));
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert!(env.is_empty());
    assert!(argv.contains(&"--dangerously-bypass-approvals-and-sandbox".to_owned()));
    assert!(
        argv.contains(&r#"projects={"/work/w1"={trust_level="trusted"}}"#.to_owned()),
        "{argv:?}"
    );
}

#[test]
fn pi_is_given_the_endpoint_by_a_file_it_loads_and_its_session_by_id() {
    let (argv, env) = command(AgentKind::Pi, &launch());
    assert_eq!(argv[0], "pi");
    let at = |flag: &str| argv.iter().position(|a| a == flag).unwrap();
    assert_eq!(argv[at("--session-id") + 1], "i1-developer-1a2b");
    assert_eq!(argv[at("-e") + 1], "/run/w1.pi.mjs");
    assert!(argv.contains(&"--approve".to_owned()));
    assert!(argv[at("--append-system-prompt") + 1].ends_with("w1.brief.md"));
    assert_eq!(env.get("PI_PROGRAM_STATUS").map(String::as_str), Some("1"));
    assert!(!argv.join(" ").contains("Bearer"));
    // A run that resumes opens the same session with another first prompt.
    let resumed = Launch {
        resume: true,
        ..launch()
    };
    let (again, _) = command(AgentKind::Pi, &resumed);
    assert_eq!(again[..again.len() - 1], argv[..argv.len() - 1]);
    assert!(again.last().unwrap().contains("Go on"));
}

#[test]
fn the_extension_registers_the_endpoint_and_runs_a_command_for_the_bearer() {
    use jidoka_outpost_cli::agent::pi_extension;
    let text = pi_extension(
        "http://127.0.0.1:18111/mcp",
        "/bin/jidoka-outpost header --file /run/b --raw",
    );
    assert!(text.contains(r#"pi.registerMcpServer("jidoka""#), "{text}");
    assert!(
        text.contains(r#"url: "http://127.0.0.1:18111/mcp""#),
        "{text}"
    );
    assert!(
        text.contains(r#"Authorization: "!/bin/jidoka-outpost header --file /run/b --raw""#),
        "{text}"
    );
    assert!(text.contains(r#"exposure: "direct""#));
}

#[test]
fn every_kind_the_outpost_advertises_has_a_command_line() {
    for kind in ADVERTISED {
        let (argv, _) = command(kind, &launch());
        assert!(!argv.is_empty(), "{kind:?}");
    }
}

#[test]
fn a_configuration_that_defines_the_jidoka_server_is_found_and_others_are_not() {
    use jidoka_outpost_cli::agent::{codex_config_files, defines_jidoka};

    let dir = std::env::temp_dir().join(format!("jidoka-codex-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let file = dir.join(name);
        std::fs::write(&file, text).unwrap();
        file
    };
    let other = write("other.toml", "[mcp_servers.repo]\ncommand = \"x\"\n");
    let jidoka = write("jidoka.toml", "[mcp_servers.jidoka]\nenabled = false\n");
    let broken = write("broken.toml", "this is [not toml");
    let none = dir.join("absent.toml");
    let files = [other, broken, none, jidoka.clone()];
    assert_eq!(defines_jidoka(&files), Some(jidoka.as_path()));
    assert_eq!(defines_jidoka(&files[..3]), None);
    assert_eq!(defines_jidoka(&[]), None);

    let cwd = dir.join("work").join("w1");
    let layers = codex_config_files(&cwd);
    assert!(layers.contains(&cwd.join(".codex").join("config.toml")));
    assert!(
        layers.contains(&dir.join(".codex").join("config.toml")),
        "a directory above is a project's too"
    );
    assert!(layers.contains(&std::path::PathBuf::from("/etc/codex/config.toml")));
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn an_agent_that_resumes_goes_on_with_the_conversation_of_its_directory() {
    let resumed = Launch {
        resume: true,
        ..launch()
    };
    let (argv, _) = command(AgentKind::ClaudeCode, &resumed);
    assert_eq!(&argv[..2], ["claude", "--continue"]);
    assert!(argv.last().unwrap().contains("Go on"), "{argv:?}");
    assert!(argv.contains(&"--append-system-prompt-file".to_owned()));

    let (argv, _) = command(AgentKind::Codex, &resumed);
    let at = argv.iter().position(|a| a == "resume").unwrap();
    assert_eq!(argv[at + 1], "--last");
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert!(argv.last().unwrap().contains("go on"), "{argv:?}");
    // Before the prompt, after the settings.
    assert_eq!(at + 3, argv.len());
    assert!(argv[..at].contains(&"check_for_update_on_startup=false".to_owned()));

    // A first run is not one that resumes, and a kind with no command line has none either way.
    let (argv, _) = command(AgentKind::ClaudeCode, &launch());
    assert!(!argv.contains(&"--continue".to_owned()));
}
