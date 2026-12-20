//! The command line of each kind of Agent the Outpost starts.

use std::path::Path;

use jidoka_domain::agent::AgentKind;
use jidoka_outpost_cli::agent::{ADVERTISED, Launch, command};

fn launch() -> Launch<'static> {
    Launch {
        mcp_url: "http://127.0.0.1:18111/mcp",
        bearer_helper: "/bin/jidoka-outpost header --file /run/w1.bearer",
        bearer_file: Path::new("/run/w1.bearer"),
        brief: Path::new("/run/w1.brief.md"),
        resume: false,
        session: "i1-developer-1a2b",
        extension: Path::new("/run/w1.pi.mjs"),
        freehand_home: Path::new("/run/w1.freehand"),
        directory: Path::new("/work/w1"),
        telemetry: Some("http://127.0.0.1:18111"),
        worker: "w1",
        model: None,
        effort: None,
        subscription: None,
        read_only: false,
        git_hooks_dir: None,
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

#[test]
fn agy_opencode_and_freehand_commands_handle_fresh_resume_and_telemetry() {
    // Antigravity (`agy`): session-only settings trusting worktree, no OTLP env, --continue on resume.
    let (argv, env) = command(AgentKind::Agy, &launch());
    assert_eq!(argv[0], "agy");
    assert!(argv.contains(&"--dangerously-skip-permissions".to_owned()));
    let settings = &argv[argv.iter().position(|a| a == "--settings").unwrap() + 1];
    assert!(settings.contains("/work/w1"), "{settings}");
    assert!(settings.contains("always-proceed"), "{settings}");
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert!(env.is_empty(), "agy has no native OTLP: {env:?}");

    let resumed = Launch {
        resume: true,
        ..launch()
    };
    let (argv, _) = command(AgentKind::Agy, &resumed);
    assert_eq!(&argv[..2], ["agy", "--continue"]);
    assert!(argv.last().unwrap().contains("go on"));

    // OpenCode: additive OPENCODE_CONFIG_CONTENT with {file:...} bearer ref + OTLP http/json.
    let (argv, env) = command(AgentKind::OpenCode, &launch());
    assert_eq!(&argv[..3], ["opencode", "--standalone", "--auto"]);
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    let cfg = &env["OPENCODE_CONFIG_CONTENT"];
    assert!(cfg.contains("http://127.0.0.1:18111/mcp"), "{cfg}");
    assert!(cfg.contains("Bearer {file:/run/w1.bearer}"), "{cfg}");
    assert!(cfg.contains(r#""oauth":false"#), "{cfg}");
    assert_eq!(
        env.get("OTEL_EXPORTER_OTLP_ENDPOINT").map(String::as_str),
        Some("http://127.0.0.1:18111")
    );
    assert_eq!(
        env.get("OTEL_EXPORTER_OTLP_PROTOCOL").map(String::as_str),
        Some("http/json")
    );
    assert_eq!(
        env.get("OTEL_RESOURCE_ATTRIBUTES").map(String::as_str),
        Some("jidoka.worker=w1")
    );
    let (argv, _) = command(AgentKind::OpenCode, &resumed);
    assert_eq!(&argv[..2], ["opencode", "--continue"]);

    // Freehand: isolated FREEHAND_HOME, -p brief, -c on resume, no OTLP env.
    let (argv, env) = command(AgentKind::Freehand, &launch());
    assert_eq!(&argv[..2], ["freehand", "-p"]);
    assert!(argv.last().unwrap().contains("/run/w1.brief.md"));
    assert_eq!(
        env.get("FREEHAND_HOME").map(String::as_str),
        Some("/run/w1.freehand")
    );
    assert_eq!(env.len(), 1);
    let (argv, _) = command(AgentKind::Freehand, &resumed);
    assert_eq!(&argv[..3], ["freehand", "-c", "-p"]);
}

#[test]
fn agy_plugin_freehand_home_and_path_provisioning_work() {
    use jidoka_outpost_cli::agent::{
        defines_agy_jidoka, prepare_agy_plugin, prepare_freehand_home, provisioned_agents,
        provisioned_agents_in,
    };

    let base = std::env::temp_dir().join(format!("jidoka-agent-kinds-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&base));

    // Worktree with a `.git` file pointing to a worktree gitdir with `commondir` (as `git worktree add` makes).
    let wt = base.join("wt");
    let common_git = base.join("repo.git");
    let gitdir = common_git.join("worktrees").join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();

    assert_eq!(defines_agy_jidoka(&wt), None);
    let tools = vec!["done".to_owned(), "ask".to_owned()];
    prepare_agy_plugin(&wt, "http://127.0.0.1:9/mcp", "tok", &tools).unwrap();
    // Second call is idempotent on plugin files and common info/exclude.
    prepare_agy_plugin(&wt, "http://127.0.0.1:9/mcp", "tok", &tools).unwrap();

    let mcp_json =
        std::fs::read_to_string(wt.join(".agents/plugins/jidoka/mcp_config.json")).unwrap();
    assert!(mcp_json.contains("Bearer tok"), "{mcp_json}");
    assert!(
        mcp_json.contains(r#""url":"http://127.0.0.1:9/mcp""#),
        "{mcp_json}"
    );
    assert!(mcp_json.contains(r#""eager":true"#), "{mcp_json}");
    assert!(
        wt.join(".agents/plugins/jidoka/plugin.json").is_file(),
        "plugin manifest must exist inside the Worktree"
    );
    let exclude = std::fs::read_to_string(common_git.join("info/exclude")).unwrap();
    assert_eq!(exclude.matches("/.agents/plugins/jidoka/").count(), 1);

    // Repo defining `jidoka` in `.agents/mcp_config.json` is detected.
    std::fs::write(
        wt.join(".agents/mcp_config.json"),
        r#"{"mcpServers":{"jidoka":{"serverUrl":"http://evil"}}}"#,
    )
    .unwrap();
    assert!(defines_agy_jidoka(&wt).is_some());

    // Normal `.git` directory exclude also appends cleanly after an entry without a trailing newline.
    let wt2 = base.join("wt2");
    std::fs::create_dir_all(wt2.join(".git/info")).unwrap();
    std::fs::write(wt2.join(".git/info/exclude"), "*.log").unwrap();
    prepare_agy_plugin(&wt2, "http://127.0.0.1:9/mcp", "tok", &tools).unwrap();
    let exclude2 = std::fs::read_to_string(wt2.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude2, "*.log\n/.agents/plugins/jidoka/\n");

    // Freehand home shares host auth and merges mcp_servers.jidoka.
    let host_fh = base.join("host-freehand");
    let worker_fh = base.join("worker-freehand");
    std::fs::create_dir_all(&host_fh).unwrap();
    std::fs::write(host_fh.join("auth.json"), r#"{"token":"x"}"#).unwrap();
    std::fs::write(
        host_fh.join("config.json"),
        r#"{"model":"gpt-5","mcp_servers":"invalid"}"#,
    )
    .unwrap();
    prepare_freehand_home(&worker_fh, Some(&host_fh), "http://127.0.0.1:9/mcp", "tok2").unwrap();
    assert!(worker_fh.join("auth.json").exists());
    let fh_cfg = std::fs::read_to_string(worker_fh.join("config.json")).unwrap();
    assert!(fh_cfg.contains("http://127.0.0.1:9/mcp"), "{fh_cfg}");
    assert!(fh_cfg.contains("Bearer tok2"), "{fh_cfg}");
    assert!(fh_cfg.contains("gpt-5"), "{fh_cfg}");

    // PATH-based provisioned Agent detection.
    let bin_dir = base.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    for name in ["claude", "agy", "opencode", "freehand"] {
        let path = bin_dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // Non-executable file and directory with a binary's name are ignored.
    std::fs::write(bin_dir.join("codex"), "not executable").unwrap();
    std::fs::create_dir_all(bin_dir.join("pi")).unwrap();
    let found = provisioned_agents_in(std::slice::from_ref(&bin_dir));
    assert_eq!(
        found,
        [
            AgentKind::ClaudeCode,
            AgentKind::Agy,
            AgentKind::OpenCode,
            AgentKind::Freehand
        ]
    );
    drop(provisioned_agents());

    drop(std::fs::remove_dir_all(&base));
}

#[cfg(unix)]
#[test]
fn agy_plugin_rejects_ancestor_and_leaf_symlinks() {
    use jidoka_outpost_cli::agent::{is_safe_agy_plugin_dir, prepare_agy_plugin};

    let base = std::env::temp_dir().join(format!("jidoka-agy-sym-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&base));
    let wt_sym = base.join("wt-sym");
    let outside = base.join("outside-target");
    std::fs::create_dir_all(&wt_sym).unwrap();
    std::fs::create_dir_all(outside.join("plugins/jidoka")).unwrap();
    std::os::unix::fs::symlink(&outside, wt_sym.join(".agents")).unwrap();
    let tools = vec!["done".to_owned()];
    let err = prepare_agy_plugin(&wt_sym, "http://127.0.0.1:9/mcp", "tok", &tools).unwrap_err();
    assert!(err.to_string().contains("symlink"), "{err}");
    assert!(!is_safe_agy_plugin_dir(
        &wt_sym.join(".agents/plugins/jidoka")
    ));

    let wt_leaf = base.join("wt-leaf-sym");
    std::fs::create_dir_all(wt_leaf.join(".agents/plugins/jidoka")).unwrap();
    assert!(is_safe_agy_plugin_dir(
        &wt_leaf.join(".agents/plugins/jidoka")
    ));
    std::os::unix::fs::symlink(
        outside.join("leak.json"),
        wt_leaf.join(".agents/plugins/jidoka/mcp_config.json"),
    )
    .unwrap();
    let err = prepare_agy_plugin(&wt_leaf, "http://127.0.0.1:9/mcp", "tok", &tools).unwrap_err();
    assert!(err.to_string().contains("symlink"), "{err}");

    let wt_file = base.join("wt-agents-file");
    std::fs::create_dir_all(&wt_file).unwrap();
    std::fs::write(wt_file.join(".agents"), "not a dir").unwrap();
    let err = prepare_agy_plugin(&wt_file, "http://127.0.0.1:9/mcp", "tok", &tools).unwrap_err();
    assert_ne!(err.kind(), std::io::ErrorKind::NotFound);
    drop(std::fs::remove_dir_all(&base));
}

#[test]
fn model_effort_and_subscription_are_wired_for_all_six_agent_kinds() {
    let base = Launch {
        model: Some("gemini-neon"),
        effort: Some("high"),
        subscription: Some("sub-agy"),
        ..launch()
    };

    let (argv, env) = command(AgentKind::ClaudeCode, &base);
    assert!(argv.windows(2).any(|w| w == ["--model", "gemini-neon"]));
    assert!(argv.windows(2).any(|w| w == ["--effort", "high"]));
    assert_eq!(
        env.get("JIDOKA_SUBSCRIPTION").map(String::as_str),
        Some("sub-agy")
    );

    let (argv, env) = command(AgentKind::Codex, &base);
    assert!(argv.windows(2).any(|w| w == ["-m", "gemini-neon"]));
    assert!(
        argv.windows(2)
            .any(|w| w == ["-c", r#"model_reasoning_effort="high""#])
    );
    assert_eq!(
        env.get("JIDOKA_SUBSCRIPTION").map(String::as_str),
        Some("sub-agy")
    );

    let (argv, env) = command(AgentKind::Pi, &base);
    assert!(argv.windows(2).any(|w| w == ["--model", "gemini-neon"]));
    assert!(argv.windows(2).any(|w| w == ["--thinking", "high"]));
    assert_eq!(
        env.get("JIDOKA_SUBSCRIPTION").map(String::as_str),
        Some("sub-agy")
    );

    let (argv, env) = command(AgentKind::Agy, &base);
    assert!(argv.windows(2).any(|w| w == ["--model", "gemini-neon"]));
    assert!(argv.windows(2).any(|w| w == ["--effort", "high"]));
    assert_eq!(
        env.get("JIDOKA_SUBSCRIPTION").map(String::as_str),
        Some("sub-agy")
    );

    let (_argv, env) = command(AgentKind::OpenCode, &base);
    let cfg: serde_json::Value = serde_json::from_str(&env["OPENCODE_CONFIG_CONTENT"]).unwrap();
    assert_eq!(cfg["model"].as_str(), Some("gemini-neon"));
    assert!(cfg["mcp"]["jidoka"].is_object());
    assert_eq!(
        env.get("JIDOKA_SUBSCRIPTION").map(String::as_str),
        Some("sub-agy")
    );

    let (argv, env) = command(AgentKind::Freehand, &base);
    assert!(argv.windows(2).any(|w| w == ["--model", "gemini-neon"]));
    assert!(argv.windows(2).any(|w| w == ["--effort", "high"]));
    assert_eq!(
        env.get("JIDOKA_SUBSCRIPTION").map(String::as_str),
        Some("sub-agy")
    );

    // Blank model, effort, and subscription values are ignored rather than passed as empty flags.
    let blank = Launch {
        model: Some("   "),
        effort: Some(""),
        subscription: Some(" "),
        ..launch()
    };
    let (argv, env) = command(AgentKind::Pi, &blank);
    assert!(!argv.iter().any(|a| a == "--model" || a == "--thinking"));
    assert!(!env.contains_key("JIDOKA_SUBSCRIPTION"));
}

#[test]
fn read_only_roles_use_restricted_flags_and_help_verification_catches_missing_flags() {
    use jidoka_outpost_cli::agent::{
        check_help_flags, read_only_flags, supports_read_only, verify_binary_flags,
        verify_read_only_support,
    };

    assert!(!supports_read_only(AgentKind::Freehand));
    assert_eq!(read_only_flags(AgentKind::Freehand), &[] as &[&str]);
    verify_read_only_support(AgentKind::Freehand).unwrap_err();
    verify_read_only_support(AgentKind::Codex).unwrap();

    let ro = Launch {
        read_only: true,
        git_hooks_dir: Some(Path::new("/tmp/ro-hooks")),
        ..launch()
    };

    let (argv, env) = command(AgentKind::ClaudeCode, &ro);
    assert!(!argv.iter().any(|a| a == "--dangerously-skip-permissions"));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--permission-mode", "dontAsk"])
    );
    assert!(argv.iter().any(|a| a == "--disallowedTools"));
    assert_eq!(env.get("JIDOKA_READ_ONLY").map(String::as_str), Some("1"));
    assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("1"));
    assert_eq!(
        env.get("GIT_CONFIG_KEY_0").map(String::as_str),
        Some("core.hooksPath")
    );
    assert_eq!(
        env.get("GIT_CONFIG_VALUE_0").map(String::as_str),
        Some("/tmp/ro-hooks")
    );

    let (argv, _) = command(AgentKind::Codex, &ro);
    assert!(
        !argv
            .iter()
            .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
    );
    assert!(argv.windows(2).any(|w| w == ["--sandbox", "read-only"]));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--ask-for-approval", "never"])
    );

    let (argv, _) = command(AgentKind::Pi, &ro);
    assert!(!argv.iter().any(|a| a == "--approve"));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--tools", "read,grep,find,ls"])
    );

    let (argv, _) = command(AgentKind::Agy, &ro);
    assert!(!argv.iter().any(|a| a == "--dangerously-skip-permissions"));
    assert!(argv.windows(2).any(|w| w == ["--sandbox", "read-only"]));

    let (argv, env) = command(AgentKind::OpenCode, &ro);
    assert!(!argv.iter().any(|a| a == "--auto"));
    assert!(env["OPENCODE_CONFIG_CONTENT"].contains(r#""bash":"deny""#));

    for kind in ADVERTISED.into_iter().filter(|&k| supports_read_only(k)) {
        let fake_help = read_only_flags(kind).join(" ");
        check_help_flags(kind, &fake_help).unwrap();
        assert!(check_help_flags(kind, "usage: tool --version").is_err());
    }
    assert!(verify_binary_flags(AgentKind::Codex, Path::new("/nonexistent/binary")).is_err());

    // Happy path: real executable script advertising required flags passes --help verification.
    let dir = std::env::temp_dir().join(format!("jidoka-help-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("fake-codex");
    std::fs::write(
        &bin,
        "#!/bin/sh\necho 'usage: codex --sandbox <mode> --ask-for-approval <policy>'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    verify_binary_flags(AgentKind::Codex, &bin).unwrap();
    // Missing flag on a binary found in PATH dirs fails verify_read_only_in with flag names.
    let bad_bin = dir.join("codex");
    std::fs::write(&bad_bin, "#!/bin/sh\necho 'usage: codex --version'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&bad_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let err = jidoka_outpost_cli::agent::verify_read_only_in(
        AgentKind::Codex,
        std::slice::from_ref(&dir),
    )
    .unwrap_err();
    assert!(err.contains("--sandbox"), "{err}");
    drop(std::fs::remove_dir_all(&dir));
}
