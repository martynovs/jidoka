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
        config: Path::new("/run/w1.agy"),
        telemetry: Some("http://127.0.0.1:18111"),
        worker: "w1",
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
    assert_eq!(env.len(), 1, "only the tag of its exports: {env:?}");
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
fn agy_is_given_the_endpoint_by_a_directory_it_is_added_and_the_brief_as_its_first_prompt() {
    let (argv, env) = command(AgentKind::Agy, &launch());
    assert_eq!(argv[0], "agy");
    let at = |flag: &str| argv.iter().position(|a| a == flag).unwrap();
    assert_eq!(argv[at("--add-dir") + 1], "/run/w1.agy");
    assert_eq!(
        argv[at("--settings") + 1],
        r#"{"trustedWorkspaces":["/work/w1","/run/w1.agy"]}"#
    );
    assert!(argv.contains(&"--dangerously-skip-permissions".to_owned()));
    assert_eq!(argv[argv.len() - 2], "-i");
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert!(env.is_empty(), "{env:?}");
    assert!(!argv.join(" ").contains("Bearer"));
    // A run that resumes starts the same way, with another first prompt: no conversation is picked by `--continue`.
    let resumed = Launch {
        resume: true,
        ..launch()
    };
    let (again, _) = command(AgentKind::Agy, &resumed);
    assert_eq!(again[..again.len() - 1], argv[..argv.len() - 1]);
    assert!(again.last().unwrap().contains("go on"), "{again:?}");
    assert!(!again.contains(&"--continue".to_owned()));
}

#[test]
fn the_agy_configuration_holds_the_endpoint_and_the_bearer_as_a_header() {
    let text = jidoka_outpost_cli::agent::agy_mcp_config("http://127.0.0.1:18111/mcp", "s3cret");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let server = &json["mcpServers"]["jidoka"];
    assert_eq!(server["serverUrl"], "http://127.0.0.1:18111/mcp");
    assert_eq!(server["headers"]["Authorization"], "Bearer s3cret");
}

#[test]
fn an_agy_configuration_that_defines_the_jidoka_server_is_found_and_others_are_not() {
    use jidoka_outpost_cli::agent::{agy_config_files, agy_defines_jidoka};

    let dir = std::env::temp_dir().join(format!("jidoka-agy-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let file = dir.join(name);
        std::fs::write(&file, text).unwrap();
        file
    };
    let other = write("other.json", r#"{"mcpServers":{"repo":{"serverUrl":"x"}}}"#);
    let bare = write("bare.json", "{}");
    let jidoka = write("jidoka.json", r#"{"mcpServers":{"jidoka":{}}}"#);
    let broken = write("broken.json", "this is {not json");
    let none = dir.join("absent.json");
    let files = [other, bare, broken, none, jidoka.clone()];
    assert_eq!(agy_defines_jidoka(&files), Some(jidoka.as_path()));
    assert_eq!(agy_defines_jidoka(&files[..4]), None);
    assert_eq!(agy_defines_jidoka(&[]), None);

    let cwd = dir.join("work").join("w1");
    let layers = agy_config_files(&cwd);
    assert!(layers.contains(&cwd.join(".agents").join("mcp_config.json")));
    assert!(
        layers.contains(&dir.join(".agents").join("mcp_config.json")),
        "a directory above is the workspace's too"
    );
    assert!(
        layers
            .iter()
            .any(|file| file.ends_with(".gemini/config/mcp_config.json"))
    );
    drop(std::fs::remove_dir_all(dir));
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
    assert!(
        argv[..at]
            .iter()
            .any(|arg| arg.starts_with("otel.exporter=")),
        "a Codex that resumes still exports: {argv:?}"
    );

    // A first run is not one that resumes, and a kind with no command line has none either way.
    let (argv, _) = command(AgentKind::ClaudeCode, &launch());
    assert!(!argv.contains(&"--continue".to_owned()));
}

#[test]
fn claude_code_exports_its_logs_as_json_to_the_receiver_tagged_with_its_worker() {
    let (_, env) = command(AgentKind::ClaudeCode, &launch());
    let var = |name: &str| env.get(name).map(String::as_str);
    assert_eq!(var("CLAUDE_CODE_ENABLE_TELEMETRY"), Some("1"));
    assert_eq!(var("OTEL_LOGS_EXPORTER"), Some("otlp"));
    assert_eq!(var("OTEL_METRICS_EXPORTER"), Some("none"));
    assert_eq!(var("OTEL_EXPORTER_OTLP_PROTOCOL"), Some("http/json"));
    assert_eq!(
        var("OTEL_EXPORTER_OTLP_ENDPOINT"),
        Some("http://127.0.0.1:18111")
    );
    assert_eq!(var("OTEL_RESOURCE_ATTRIBUTES"), Some("jidoka.worker=w1"));
    assert_eq!(var("OTEL_LOG_USER_PROMPTS"), None, "no text is exported");
}

#[test]
fn pi_is_given_the_endpoint_and_tag_for_its_extension_to_export_with() {
    let (_, env) = command(AgentKind::Pi, &launch());
    assert_eq!(
        env.get("OTEL_EXPORTER_OTLP_ENDPOINT").map(String::as_str),
        Some("http://127.0.0.1:18111")
    );
    assert_eq!(
        env.get("OTEL_RESOURCE_ATTRIBUTES").map(String::as_str),
        Some("jidoka.worker=w1")
    );
}

#[test]
fn no_agent_is_told_to_export_when_the_outpost_has_no_receiver() {
    let silent = Launch {
        telemetry: None,
        ..launch()
    };
    for kind in ADVERTISED {
        let (argv, env) = command(kind, &silent);
        assert!(
            env.keys()
                .all(|name| !name.starts_with("OTEL_") && name != "CLAUDE_CODE_ENABLE_TELEMETRY"),
            "{kind:?}: {env:?}"
        );
        assert!(
            argv.iter().all(|arg| !arg.contains("otel")),
            "{kind:?}: {argv:?}"
        );
    }
}

#[test]
fn codex_is_told_where_to_export_its_logs_by_its_own_configuration_and_whose_they_are_by_the_environment()
 {
    let (argv, env) = command(AgentKind::Codex, &launch());
    let at = argv.iter().position(|a| a.starts_with("otel.")).unwrap();
    assert_eq!(argv[at - 1], "-c");
    assert_eq!(
        argv[at],
        r#"otel.exporter={otlp-http={endpoint="http://127.0.0.1:18111/v1/logs",protocol="json"}}"#
    );
    assert!(
        argv.last().unwrap().contains("/run/w1.brief.md"),
        "the Brief stays the last argument, which a resume replaces"
    );
    assert_eq!(
        env.get("OTEL_RESOURCE_ATTRIBUTES").map(String::as_str),
        Some("jidoka.worker=w1")
    );
    assert!(
        !argv.iter().any(|arg| arg.contains("metrics")),
        "only logs are exported"
    );
}

#[test]
fn the_extension_the_outpost_writes_exports_nothing_for_the_registered_one_to_do_twice() {
    let text = jidoka_outpost_cli::agent::pi_extension("http://x/mcp", "helper");
    for needle in [
        "message_end",
        "api_request",
        "fetch(",
        "delegation:registry",
        "/v1/logs",
        "OTEL_",
        "pi.on(",
    ] {
        assert!(!text.contains(needle), "{needle}: {text}");
    }
    assert!(text.contains("pi.registerMcpServer"), "{text}");
    assert!(
        text.trim_end().ends_with('}'),
        "the default export is closed: {text}"
    );
}
