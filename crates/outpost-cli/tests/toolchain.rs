//! The Toolchain: what it renders, what it installs and pins, and the Project's tools it installs in a Worktree, against a mise that is a
//! script.

#[path = "support/mise.rs"]
mod mise;

use std::collections::BTreeMap;

use jidoka_domain::agent::AgentKind;
use jidoka_outpost_cli::toolchain::{Pin, render};

use mise::Fake;

const PASSED: [&str; 11] = [
    "PATH",
    "HOME",
    "LANG",
    "TMPDIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// The names of the variables the one run of mise had.
fn environment(run: &str) -> Vec<String> {
    run.lines()
        .skip(1)
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_owned()))
        .collect()
}

/// Whether the run had a variable that neither the Outpost passes on nor mise is told, nor the shell makes.
fn has_other_than_given(run: &str, given: &[&str]) -> Vec<String> {
    environment(run)
        .into_iter()
        .filter(|name| {
            !PASSED.contains(&name.as_str())
                && !given.contains(&name.as_str())
                && !["PWD", "SHLVL", "_", "OLDPWD"].contains(&name.as_str())
        })
        .collect()
}

#[test]
fn the_configuration_holds_a_tool_for_each_kind_mise_installs_and_the_pins_and_reads_no_repository()
{
    let latest = render(&BTreeMap::new());
    assert!(
        latest.starts_with("[settings]\nlockfile = true\n\n[tools]\n"),
        "{latest}"
    );
    assert!(
        latest.contains("\"aqua:anthropics/claude-code\" = \"latest\"\n"),
        "{latest}"
    );
    assert!(
        latest.contains("\"aqua:google-antigravity/antigravity-cli\" = \"latest\"\n"),
        "{latest}"
    );
    assert_eq!(
        latest.matches(" = ").count(),
        6,
        "five tools and the lock: {latest}"
    );
    assert!(!latest.to_lowercase().contains("freehand"), "{latest}");

    let pinned = render(&BTreeMap::from([(
        AgentKind::Codex,
        "1.2.3\" \\ x".to_owned(),
    )]));
    assert!(
        pinned.contains("\"aqua:openai/codex\" = \"1.2.3\\\" \\\\ x\"\n"),
        "{pinned}"
    );
}

#[test]
fn a_pin_is_a_kind_that_mise_installs_and_a_version() {
    let pin: Pin = "codex=1.2.3".parse().unwrap();
    assert_eq!(
        (pin.kind, pin.version.as_str()),
        (AgentKind::Codex, "1.2.3")
    );
    for bad in ["codex", "codex=", "freehand=1", "gemini=1"] {
        assert!(bad.parse::<Pin>().is_err(), "{bad}");
    }
}

#[test]
fn provisioning_installs_in_a_directory_of_its_own_with_nothing_of_the_outposts_environment_and_pins_every_binary_by_path()
 {
    let fake = Fake::new("provision");
    let mut toolchain = fake.toolchain();
    toolchain.pins.insert(AgentKind::Pi, "0.9.0".to_owned());
    let done = toolchain.provision();

    assert_eq!(done.faults, Vec::<String>::new());
    assert_eq!(done.tools, ["node@22.1.0"]);
    let kinds: Vec<AgentKind> = done.pinned.keys().copied().collect();
    assert_eq!(
        kinds,
        [
            AgentKind::ClaudeCode,
            AgentKind::Codex,
            AgentKind::Pi,
            AgentKind::Agy,
            AgentKind::OpenCode
        ]
    );
    for (kind, path) in &done.pinned {
        assert_eq!(path, &fake.binary(*kind));
        assert!(path.is_absolute());
    }
    let config = std::fs::read_to_string(fake.toolchain_dir().join("config.toml")).unwrap();
    assert_eq!(config, render(&toolchain.pins));
    assert!(
        config.contains("\"aqua:earendil-works/pi\" = \"0.9.0\""),
        "{config}"
    );

    let runs = fake.runs();
    let install = runs.iter().find(|run| run.contains(":: install")).unwrap();
    let dir = fake.toolchain_dir().display().to_string();
    assert!(install.starts_with(&format!("{dir} ::")), "{install}");
    for given in [
        "MISE_GLOBAL_CONFIG_FILE",
        "MISE_DATA_DIR",
        "MISE_CACHE_DIR",
        "MISE_STATE_DIR",
        "MISE_CONFIG_DIR",
        "MISE_SYSTEM_DIR",
        "MISE_CEILING_PATHS",
    ] {
        let line = install
            .lines()
            .find(|line| line.starts_with(&format!("{given}=")))
            .unwrap();
        assert!(line.contains(&dir), "{line}");
    }
    assert_eq!(
        has_other_than_given(
            install,
            &[
                "MISE_GLOBAL_CONFIG_FILE",
                "MISE_DATA_DIR",
                "MISE_CACHE_DIR",
                "MISE_STATE_DIR",
                "MISE_CONFIG_DIR",
                "MISE_SYSTEM_DIR",
                "MISE_CEILING_PATHS"
            ]
        ),
        Vec::<String>::new(),
        "only what the Outpost passes on is in the environment of mise"
    );

    // The same Toolchain again changes nothing in the configuration it holds.
    let again = toolchain.provision();
    assert_eq!(again.pinned, done.pinned);
}

#[test]
fn a_binary_without_a_flag_a_read_only_role_needs_is_a_fault_naming_the_kind_and_the_flag_and_is_not_pinned()
 {
    let fake = Fake::new("flag");
    fake.agent(AgentKind::Codex, Some("--sandbox"));
    let done = fake.toolchain().provision();
    assert_eq!(done.faults.len(), 1, "{:?}", done.faults);
    assert!(done.faults[0].starts_with("codex ("), "{:?}", done.faults);
    assert!(
        done.faults[0].ends_with("is missing read_only CLI flag(s): --sandbox"),
        "{:?}",
        done.faults
    );
    assert!(!done.pinned.contains_key(&AgentKind::Codex));
    assert_eq!(done.pinned.len(), 4);
}

#[test]
fn a_kind_with_no_binary_or_that_cannot_run_is_a_fault_and_is_not_pinned() {
    let fake = Fake::new("binary");
    std::fs::remove_file(fake.binary(AgentKind::Pi)).unwrap();
    let done = fake.toolchain().provision();
    assert_eq!(done.faults.len(), 1, "{:?}", done.faults);
    assert!(
        done.faults[0].starts_with("pi: mise has no `pi`"),
        "{:?}",
        done.faults
    );
    assert!(!done.pinned.contains_key(&AgentKind::Pi));
}

#[test]
fn a_file_that_is_not_executable_is_a_fault_and_is_not_pinned() {
    use std::os::unix::fs::PermissionsExt as _;

    let fake = Fake::new("not-executable");
    std::fs::set_permissions(
        fake.binary(AgentKind::Agy),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let done = fake.toolchain().provision();
    assert_eq!(done.faults.len(), 1, "{:?}", done.faults);
    assert!(done.faults[0].starts_with("agy: `"), "{:?}", done.faults);
    assert!(
        done.faults[0].ends_with("` is not an executable file"),
        "{:?}",
        done.faults
    );
    assert!(!done.pinned.contains_key(&AgentKind::Agy));
}

#[test]
fn an_install_that_fails_is_a_fault_naming_the_tool_and_the_file_and_the_binaries_that_are_there_are_pinned_all_the_same()
 {
    let fake = Fake::new("install");
    fake.fail(
        "agents",
        "mise ERROR Failed to install aqua:openai/codex@1.2.3: boom\nmise ERROR (config.toml)\n",
    );
    let done = fake.toolchain().provision();
    assert_eq!(done.faults.len(), 1, "{:?}", done.faults);
    assert!(
        done.faults[0]
            .starts_with("mise could not install aqua:openai/codex@1.2.3 from config.toml: "),
        "{:?}",
        done.faults
    );
    assert_eq!(done.pinned.len(), 5);
}

#[test]
fn a_configuration_that_cannot_be_written_is_a_fault() {
    let fake = Fake::new("write");
    let mut toolchain = fake.toolchain();
    std::fs::write(fake.root.join("file"), "x").unwrap();
    toolchain.dir = fake.root.join("file");
    let done = toolchain.provision();
    assert!(done.faults[0].contains("config.toml"), "{:?}", done.faults);
}

#[test]
fn the_tools_of_a_worktree_are_installed_where_it_is_with_the_repository_trusted_and_none_of_the_toolchains_configuration()
 {
    let fake = Fake::new("project");
    let worktree = fake.root.join("tree");
    std::fs::create_dir_all(&worktree).unwrap();
    let installed = fake.toolchain().install_project(&worktree).unwrap();
    assert_eq!(installed.tools, ["node@22.1.0"]);
    assert!(installed.duration_ms >= 0);

    let runs = fake.runs();
    let install = runs.iter().find(|run| run.contains(":: install")).unwrap();
    assert!(
        install.starts_with(&format!("{} ::", worktree.display())),
        "{install}"
    );
    let trusted = format!("MISE_TRUSTED_CONFIG_PATHS={}", worktree.display());
    assert!(install.lines().any(|line| line == trusted), "{install}");
    assert_eq!(
        has_other_than_given(install, &["MISE_TRUSTED_CONFIG_PATHS"]),
        Vec::<String>::new(),
        "none of the Outpost's secrets, and no Toolchain configuration: the repository's is honored in full"
    );
    assert!(!install.contains("MISE_GLOBAL_CONFIG_FILE"), "{install}");
}

#[test]
fn tools_of_a_worktree_that_cannot_be_installed_are_a_failure_naming_the_tool_and_the_file() {
    let fake = Fake::new("project-fail");
    let worktree = fake.root.join("tree");
    std::fs::create_dir_all(&worktree).unwrap();
    fake.fail(
        "project",
        &format!(
            "mise ERROR Failed to install node@22.1.0: download failed\nmise ERROR in '{}/mise.toml'\n",
            worktree.display()
        ),
    );
    let fault = fake.toolchain().install_project(&worktree).unwrap_err();
    assert!(
        fault.starts_with("mise could not install node@22.1.0 from mise.toml: "),
        "{fault}"
    );
    assert!(fault.chars().count() < 400, "{fault}");

    // A mise that says nothing of a tool or a file is still a failure that names where it was.
    fake.fail("project", "boom");
    let fault = fake.toolchain().install_project(&worktree).unwrap_err();
    assert_eq!(
        fault,
        format!(
            "mise could not install its tools from {}: boom",
            worktree.display()
        )
    );

    fake.mend("project");
    fake.toolchain().install_project(&worktree).unwrap();
}

#[test]
fn the_install_as_another_user_is_the_failure_of_that_user_and_a_mise_that_is_not_there_is_a_failure()
 {
    let fake = Fake::new("user");
    let worktree = fake.root.join("tree");
    std::fs::create_dir_all(&worktree).unwrap();
    let mut toolchain = fake.toolchain();
    toolchain.agent_user = Some("jidoka-no-such-user".to_owned());
    toolchain.install_project(&worktree).unwrap_err();
    let done = toolchain.provision();
    assert!(!done.faults.is_empty(), "no binary can be run as that user");
    assert!(done.pinned.is_empty(), "{:?}", done.pinned);

    toolchain.agent_user = None;
    toolchain.mise = fake.root.join("no-mise");
    toolchain.install_project(&worktree).unwrap_err();
}
