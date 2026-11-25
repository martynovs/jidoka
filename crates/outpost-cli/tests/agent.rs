//! The command line of each kind of Agent the Outpost starts.

use std::path::Path;

use jidoka_domain::agent::AgentKind;
use jidoka_outpost_cli::agent::{ADVERTISED, Launch, Unsupported, command};

fn launch() -> Launch<'static> {
    Launch {
        mcp_url: "http://127.0.0.1:18111/mcp",
        bearer_helper: "/bin/jidoka-outpost header --file /run/w1.bearer",
        brief: Path::new("/run/w1.brief.md"),
        resume: false,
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
    let (argv, _) = command(AgentKind::ClaudeCode, &resumed).unwrap();
    assert_eq!(&argv[..2], ["claude", "--continue"]);
    assert!(argv.last().unwrap().contains("Go on"), "{argv:?}");
    assert!(argv.contains(&"--append-system-prompt-file".to_owned()));

    let (argv, _) = command(AgentKind::Codex, &resumed).unwrap();
    let at = argv.iter().position(|a| a == "resume").unwrap();
    assert_eq!(argv[at + 1], "--last");
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert!(argv.last().unwrap().contains("go on"), "{argv:?}");
    // Before the prompt, after the settings.
    assert_eq!(at + 3, argv.len());
    assert!(argv[..at].contains(&"check_for_update_on_startup=false".to_owned()));

    // A first run is not one that resumes, and a kind with no command line has none either way.
    let (argv, _) = command(AgentKind::ClaudeCode, &launch()).unwrap();
    assert!(!argv.contains(&"--continue".to_owned()));
    assert_eq!(
        command(AgentKind::Pi, &resumed),
        Err(Unsupported(AgentKind::Pi))
    );
}
