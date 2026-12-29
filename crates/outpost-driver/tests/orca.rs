//! Unit tests for the Orca terminal driver against an in-memory `orca` CLI stand-in, plus an ignored live smoke test.

#![expect(
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jidoka_outpost_driver::orca::{Cli, CliError, Orca, Output};
use jidoka_outpost_driver::{Change, Driver, Error, Exit, Input, Key, Open, TerminalId};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeState {
    reachable: bool,
    version: String,
    next_handle: u64,
    registered_paths: Vec<String>,
    require_registration: bool,
    terminals: BTreeMap<String, FakeTerminal>,
    calls: Vec<Vec<String>>,
    foreign_terminal: Option<(String, String)>,
    force_error: Option<String>,
    force_json: Option<Value>,
    force_create_error: Option<String>,
    force_create_rejection: Option<Value>,
    replace_created_reply: Option<Result<Output, CliError>>,
    lose_send_reply: bool,
}

struct FakeTerminal {
    title: String,
    cwd: String,
    command: String,
    screen: Vec<String>,
    sent: Vec<Vec<String>>,
    live: bool,
}

#[derive(Clone)]
struct FakeOrca(Arc<Mutex<FakeState>>);

impl FakeOrca {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(FakeState {
            reachable: true,
            version: "1.4.312".to_owned(),
            next_handle: 1,
            ..FakeState::default()
        })))
    }
}

fn ok_json(value: &Value) -> Output {
    Output {
        success: true,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

fn fail(message: &str) -> Output {
    Output {
        success: false,
        stdout: String::new(),
        stderr: message.to_owned(),
    }
}

fn flag<'a>(args: &'a [&str], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1])
}

fn fake_list(state: &FakeState) -> Output {
    let mut rows: Vec<Value> = state
        .terminals
        .iter()
        .map(|(handle, term)| {
            json!({
                "handle": handle,
                "title": term.title,
                "worktreePath": term.cwd,
                "verdict": if term.live { "live" } else { "exited" },
            })
        })
        .collect();
    if let Some((handle, title)) = &state.foreign_terminal {
        rows.push(json!({
            "handle": handle,
            "title": title,
            "worktreePath": "/user/project",
            "verdict": "live",
        }));
    }
    ok_json(&json!({ "ok": true, "result": { "terminals": rows } }))
}

fn required_flag<'a>(arguments: &'a [&str], name: &str) -> Result<&'a str, CliError> {
    flag(arguments, name).ok_or_else(|| CliError::Response(format!("missing {name}")))
}

fn fake_create(state: &mut FakeState, arguments: &[&str]) -> Result<Output, CliError> {
    let worktree = required_flag(arguments, "--worktree")?;
    let cwd = worktree
        .strip_prefix("path:")
        .ok_or_else(|| CliError::Response("invalid Worktree selector".to_owned()))?
        .to_owned();
    if state.require_registration && !state.registered_paths.contains(&cwd) {
        return Ok(Output {
            success: false,
            ..ok_json(&json!({"ok": false, "error": {
                "code": "worktree_not_found", "message": "path is not registered in Orca",
            }}))
        });
    }
    let title = required_flag(arguments, "--title")?.to_owned();
    let command = required_flag(arguments, "--command")?.to_owned();
    let handle = format!("term_{}", state.next_handle);
    state.next_handle += 1;
    state.terminals.insert(
        handle.clone(),
        FakeTerminal {
            title,
            cwd,
            command,
            screen: vec!["line 1".to_owned(), "line 2".to_owned()],
            sent: Vec::new(),
            live: true,
        },
    );
    state.replace_created_reply.take().unwrap_or_else(|| {
        Ok(ok_json(
            &json!({ "ok": true, "result": { "terminal": { "handle": handle } } }),
        ))
    })
}

impl Cli for FakeOrca {
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError> {
        let mut state = self
            .0
            .lock()
            .map_err(|why| CliError::Response(why.to_string()))?;
        state
            .calls
            .push(arguments.iter().map(|arg| (*arg).to_owned()).collect());
        if let Some(error) = state.force_error.take() {
            return Ok(fail(&error));
        }
        if let Some(value) = state.force_json.take() {
            return Ok(ok_json(&value));
        }
        match arguments {
            ["--version"] => Ok(Output {
                success: true,
                stdout: format!("{}\n", state.version),
                stderr: String::new(),
            }),
            ["status", "--json"] => Ok(ok_json(&json!({
                "ok": true,
                "result": {
                    "runtime": {
                        "reachable": state.reachable,
                        "appVersion": state.version,
                    }
                }
            }))),
            ["repo", "add", "--path", path, "--kind", "folder", "--json"] => {
                state.registered_paths.push((*path).to_owned());
                Ok(ok_json(&json!({"ok": true, "result": {"path": path}})))
            }
            ["repo", "add", "--path", path, "--kind", "git", "--json"] => {
                state.registered_paths.push(format!("git:{path}"));
                Ok(ok_json(&json!({"ok": true, "result": {"path": path}})))
            }
            [
                "repo",
                "set",
                "--repo",
                selector,
                "--external-worktree-visibility",
                "show",
                "--json",
            ] => {
                state.registered_paths.push(format!("show:{selector}"));
                Ok(ok_json(&json!({"ok": true, "result": {"repo": selector}})))
            }
            ["terminal", "list", "--limit", "500", "--json"] => Ok(fake_list(&state)),
            ["terminal", "create", ..] => {
                if let Some(error) = state.force_create_error.take() {
                    return Ok(fail(&error));
                }
                if let Some(value) = state.force_create_rejection.take() {
                    return Ok(Output {
                        success: false,
                        ..ok_json(&value)
                    });
                }
                fake_create(&mut state, arguments)
            }
            ["terminal", "send", ..] => {
                let handle = required_flag(arguments, "--terminal")?;
                let Some(term) = state.terminals.get_mut(handle) else {
                    return Ok(fail("terminal_not_found"));
                };
                term.sent
                    .push(arguments.iter().map(|arg| (*arg).to_owned()).collect());
                if std::mem::take(&mut state.lose_send_reply) {
                    return Err(CliError::Response("lost send reply".to_owned()));
                }
                Ok(ok_json(&json!({"ok": true, "result": {}})))
            }
            ["terminal", "read", ..] => {
                let handle = required_flag(arguments, "--terminal")?;
                let Some(term) = state.terminals.get(handle) else {
                    return Ok(fail("terminal_not_found"));
                };
                Ok(ok_json(&json!({
                    "ok": true,
                    "result": { "terminal": { "handle": handle, "tail": term.screen } }
                })))
            }
            ["terminal", "close", ..] => {
                let handle = required_flag(arguments, "--terminal")?;
                if state.terminals.remove(handle).is_none() {
                    return Ok(fail("terminal_not_found"));
                }
                Ok(ok_json(&json!({"ok": true, "result": {}})))
            }
            _ => Err(CliError::Response(format!(
                "unexpected orca call: {arguments:?}"
            ))),
        }
    }
}

fn sample_open(name: &str, worker: &str) -> Open {
    let mut env = BTreeMap::new();
    env.insert("FOO".to_owned(), "bar baz".to_owned());
    let mut labels = BTreeMap::new();
    labels.insert("worker".to_owned(), worker.to_owned());
    labels.insert("command".to_owned(), "7".to_owned());
    Open {
        name: name.to_owned(),
        argv: vec![
            "claude".to_owned(),
            "--prompt".to_owned(),
            "it's ready".to_owned(),
        ],
        cwd: PathBuf::from("/work/wt 1"),
        env,
        labels,
    }
}

#[test]
fn probe_checks_runtime_reachability_and_version_fallback() {
    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);
    let probe = driver.probe().unwrap();
    assert_eq!(probe.driver, "orca");
    assert_eq!(probe.version, "1.4.312");

    // Empty appVersion falls back to --version.
    fake.0.lock().unwrap().version = String::new();
    let fallback = driver.probe().unwrap();
    assert_eq!(fallback.driver, "orca");

    // Unreachable runtime fails probe without launching GUI.
    fake.0.lock().unwrap().reachable = false;
    assert!(matches!(driver.probe(), Err(Error::Driver(_))));
}

#[test]
fn open_is_idempotent_uses_short_human_title_quotes_shell_and_auto_registers() {
    let fake = FakeOrca::new();
    fake.0.lock().unwrap().require_registration = true;
    fake.0.lock().unwrap().foreign_terminal =
        Some(("term_user".to_owned(), "my personal shell".to_owned()));
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);

    // Empty argv is refused.
    let mut bad = sample_open("n1", "dev-jidoka-2");
    bad.argv.clear();
    assert!(matches!(driver.open(&bad), Err(Error::Driver(_))));

    let open = sample_open("dev-jidoka-2-a1b2", "dev-jidoka-2");
    let id = driver.open(&open).unwrap();
    assert_eq!(id, TerminalId("term_1".to_owned()));

    // Verify human-readable title, auto-registration, and POSIX single-quoting.
    {
        let state = fake.0.lock().unwrap();
        assert_eq!(state.registered_paths, ["/work/wt 1"]);
        let term = &state.terminals["term_1"];
        assert_eq!(term.title, "dev-jidoka-2");
        assert_eq!(
            term.command,
            "cd '/work/wt 1' && exec env 'FOO=bar baz' 'claude' '--prompt' 'it'\\''s ready'"
        );
    }

    // Re-opening the same name returns the existing handle without creating a second terminal.
    let again = driver.open(&open).unwrap();
    assert_eq!(again, id);
    assert_eq!(fake.0.lock().unwrap().terminals.len(), 1);

    // Foreign user terminal is excluded from list().
    let listed = driver.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].name, "dev-jidoka-2-a1b2");
    assert_eq!(
        listed[0].labels.get("worker").map(String::as_str),
        Some("dev-jidoka-2")
    );
}

#[test]
fn shell_command_executes_under_posix_sh() {
    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);
    let mut env = BTreeMap::new();
    env.insert("JIDOKA_TEST_VAL".to_owned(), "hello world".to_owned());
    let open = Open {
        name: "shell-check".to_owned(),
        argv: vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "printf '%s|%s' \"$JIDOKA_TEST_VAL\" \"$1\"".to_owned(),
            "_".to_owned(),
            "it's ok".to_owned(),
        ],
        cwd: std::env::temp_dir(),
        env,
        labels: BTreeMap::new(),
    };
    let id = driver.open(&open).unwrap();
    let cmd = fake.0.lock().unwrap().terminals[&id.0].command.clone();
    let out = std::process::Command::new("sh")
        .args(["-c", &cmd])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello world|it's ok");
}

#[test]
fn persisted_state_restores_labels_across_restart_and_ignores_other_owners() {
    let dir = std::env::temp_dir().join(format!(
        "jidoka-orca-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let state_file = dir.join("orca-terminals.json");
    let fake = FakeOrca::new();
    let open = sample_open("triage-jidoka-1-beef", "triage-jidoka-1");

    let first = Orca::with(Box::new(fake.clone()), "owner-a", Some(state_file.clone()));
    let id = first.open(&open).unwrap();

    // Fresh driver instance with the same owner restores name and all labels.
    let restarted = Orca::with(Box::new(fake.clone()), "owner-a", Some(state_file.clone()))
        .with_agent_user("does-not-exist");
    let listed = restarted.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert_eq!(
        listed[0].labels.get("worker").map(String::as_str),
        Some("triage-jidoka-1")
    );
    assert_eq!(
        listed[0].labels.get("command").map(String::as_str),
        Some("7")
    );

    // A driver for another owner ignores owner-a's persisted state.
    let other = Orca::with(Box::new(fake), "owner-b", Some(state_file));
    assert_eq!(other.list().unwrap().len(), 0);

    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn replacement_waits_until_the_exited_handle_is_acknowledged() {
    let dir = std::env::temp_dir().join(format!("jidoka-orca-replace-{}", std::process::id()));
    let state_file = dir.join("orca-terminals.json");
    let refused_write = state_file.with_extension("json.tmp");
    let fake = FakeOrca::new();
    let open = sample_open("n1", "w1");
    let driver = Orca::with(Box::new(fake.clone()), "o1", Some(state_file.clone()));
    let first = driver.open(&open).unwrap();
    fake.0
        .lock()
        .unwrap()
        .terminals
        .get_mut(&first.0)
        .unwrap()
        .live = false;
    let exit = driver.observe(0).unwrap().remove(0);
    assert_eq!(exit.terminal, first);
    assert!(matches!(driver.open(&open), Err(Error::OpenNotStarted(_))));

    std::fs::create_dir(&refused_write).unwrap();
    assert!(matches!(
        driver.acknowledge_exit(&first),
        Err(Error::Driver(_))
    ));
    assert_eq!(driver.observe(0).unwrap(), [exit]);
    assert!(matches!(driver.open(&open), Err(Error::OpenNotStarted(_))));
    assert_eq!(fake.0.lock().unwrap().terminals.len(), 1);

    std::fs::remove_dir(&refused_write).unwrap();
    driver.acknowledge_exit(&first).unwrap();
    let replacement = driver.open(&open).unwrap();
    assert_ne!(replacement, first);

    let restarted = Orca::with(Box::new(fake), "o1", Some(state_file));
    let ids: Vec<_> = restarted
        .list()
        .unwrap()
        .into_iter()
        .map(|term| term.id)
        .collect();
    assert_eq!(ids, [replacement]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn send_read_observe_and_close_cover_all_operations_and_missing_terminals() {
    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);
    let id = driver.open(&sample_open("n1", "w1")).unwrap();

    // All four Input variants.
    driver.send(&id, &Input::Text("hello".to_owned())).unwrap();
    driver.send(&id, &Input::Key(Key::Enter)).unwrap();
    driver.send(&id, &Input::Key(Key::Escape)).unwrap();
    driver.send(&id, &Input::Key(Key::Interrupt)).unwrap();
    assert_eq!(fake.0.lock().unwrap().terminals["term_1"].sent.len(), 4);

    // Rendered screen read.
    assert_eq!(driver.read(&id, 50).unwrap(), "line 1\nline 2");

    // Missing terminal maps to Error::NoTerminal.
    let missing = TerminalId("term_999".to_owned());
    assert!(matches!(
        driver.send(&missing, &Input::Key(Key::Enter)),
        Err(Error::NoTerminal(_))
    ));
    assert!(matches!(
        driver.read(&missing, 10),
        Err(Error::NoTerminal(_))
    ));

    // Disappeared handle emits Change::Exited monotonically.
    assert_eq!(driver.observe(0).unwrap().len(), 0);
    fake.0.lock().unwrap().terminals.remove("term_1");
    let obs = driver.observe(0).unwrap();
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].seq, 1);
    assert_eq!(obs[0].terminal, id);
    assert_eq!(obs[0].change, Change::Exited(Exit::Code(0)));
    assert_eq!(driver.observe(1).unwrap().len(), 0);

    driver.close(&id).unwrap();
    driver.acknowledge_exit(&id).unwrap();

    let id2 = driver.open(&sample_open("n2", "w2")).unwrap();
    driver.close(&id2).unwrap();
    assert_eq!(driver.list().unwrap().first().unwrap().id, id2);
    assert_eq!(
        driver.observe(1).unwrap().first().unwrap().change,
        Change::Exited(Exit::Code(0))
    );
    driver.acknowledge_exit(&id2).unwrap();
    assert_eq!(
        driver.list().unwrap(),
        Vec::<jidoka_outpost_driver::Terminal>::new()
    );
}

#[test]
fn default_program_and_error_paths_are_covered() {
    assert!(!Orca::default_program().as_os_str().is_empty());
    assert_eq!(
        Orca::default_program_with(Some("/custom/orca")),
        PathBuf::from("/custom/orca")
    );
    assert!(
        !Orca::default_program_with(Some("  "))
            .as_os_str()
            .is_empty()
    );

    // Orca::new with a nonexistent binary fails probe as Error::Driver.
    let real = Orca::new("/nonexistent-jidoka-orca-bin", "o1", None);
    assert!(matches!(real.probe(), Err(Error::Driver(_))));
    assert!(matches!(
        real.open(&sample_open("n1", "w1")),
        Err(Error::OpenNotStarted(_))
    ));

    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);

    // JSON response with ok: false becomes Error::Driver.
    fake.0.lock().unwrap().force_json = Some(json!({"ok": false, "error": "boom"}));
    assert!(matches!(driver.probe(), Err(Error::Driver(_))));

    // Non-unregistered error on open surfaces directly without calling repo add.
    fake.0.lock().unwrap().force_create_error = Some("disk full".to_owned());
    assert!(matches!(
        driver.open(&sample_open("n1", "w1")),
        Err(Error::Driver(_))
    ));
    assert_eq!(fake.0.lock().unwrap().registered_paths.len(), 0);

    for rejection in [
        json!({"ok": false, "error": "invalid_argument"}),
        json!({"ok": false, "error": {"code": "invalid_argument", "message": "request refused"}}),
        json!({"ok": false, "error": {
            "code": "runtime_timeout", "message": "not sent", "data": {"requestSent": false},
        }}),
        json!({"ok": false, "error": {
            "code": "runtime_error", "message": "no space", "data": {"effectsApplied": false},
        }}),
    ] {
        fake.0.lock().unwrap().force_create_rejection = Some(rejection);
        assert!(matches!(
            driver.open(&sample_open("n1", "w1")),
            Err(Error::Driver(_))
        ));
    }
    assert!(fake.0.lock().unwrap().terminals.is_empty());

    let id = driver.open(&sample_open("n1", "w1")).unwrap();
    // Non-missing driver error on send/read stays Error::Driver (not NoTerminal).
    fake.0.lock().unwrap().force_error = Some("permission denied".to_owned());
    assert!(matches!(
        driver.send(&id, &Input::Key(Key::Enter)),
        Err(Error::Driver(_))
    ));
    fake.0.lock().unwrap().force_error = Some("permission denied".to_owned());
    assert!(matches!(driver.read(&id, 10), Err(Error::Driver(_))));
}

#[test]
#[cfg(unix)]
fn create_can_be_retried_after_the_cli_could_not_spawn() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!("jidoka-orca-retry-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let program = dir.join("orca");
    let parked = dir.join("orca.parked");
    fs::write(
        &program,
        r#"#!/bin/sh
case "$2" in
    list)
        if [ ! -e "$0.parked" ]; then
            mv "$0" "$0.parked" || exit 1
        fi
        printf '%s\n' '{"ok":true,"result":{"terminals":[]}}'
        ;;
    create)
        printf '%s\n' '{"ok":true,"result":{"terminal":{"handle":"term_1"}}}'
        ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let driver = Orca::new(program.as_path(), "o1", None);
    let open = sample_open("n1", "w1");

    // The preflight listing succeeded, but the executable vanished before spawn of `terminal create`.
    let failed = driver.open(&open);
    assert!(!program.exists());
    fs::copy(parked, program).unwrap();
    let retried = driver.open(&open);
    fs::remove_dir_all(dir).unwrap();

    let error = failed.unwrap_err();
    assert!(matches!(error, Error::OpenNotStarted(_)), "{error}");
    assert_eq!(retried.unwrap(), TerminalId("term_1".to_owned()));
}

#[test]
fn unreadable_or_lost_create_reply_is_unconfirmed_even_if_the_terminal_is_not_listed() {
    let successful = |stdout: &str| Output {
        success: true,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    };
    let failed = |stdout: &str| Output {
        success: false,
        ..successful(stdout)
    };
    for (reply, register_first) in [
        (Ok(successful("")), false),
        (Ok(successful(r#"{"ok":true,"result":"#)), true),
        (Ok(successful("worktree_not_found: not registered")), false),
        (Ok(successful(r#"{"ok":true,"result":{}}"#)), false),
        (Ok(successful(r#"{"ok":false}"#)), false),
        (
            Ok(failed(
                r#"{"ok":false,"error":{"code":"invalid_argument"}}"#,
            )),
            false,
        ),
        (Ok(failed(r#"{"ok":false,"error":" "}"#)), false),
        (Ok(successful(r#"{"result":{"handle":"invented"}}"#)), false),
        (
            Ok(failed(
                r#"{"ok":false,"error":{"code":"runtime_timeout","message":"no reply"}}"#,
            )),
            false,
        ),
        (
            Ok(failed(
                r#"{"ok":false,"error":{"code":"runtime_unavailable","message":"connection closed"}}"#,
            )),
            false,
        ),
        (Ok(failed("")), false),
        (
            Err(CliError::Response("could not read the response".to_owned())),
            false,
        ),
    ] {
        let fake = FakeOrca::new();
        {
            let mut state = fake.0.lock().unwrap();
            state.require_registration = register_first;
            state.replace_created_reply = Some(reply);
        }
        let driver = Orca::with(Box::new(fake.clone()), "o1", None);

        let error = driver.open(&sample_open("n1", "w1")).unwrap_err();
        assert!(matches!(error, Error::UnconfirmedOpen(_)), "{error}");
        assert_eq!(
            driver.list().unwrap(),
            Vec::<jidoka_outpost_driver::Terminal>::new()
        );
        let state = fake.0.lock().unwrap();
        assert_eq!(state.registered_paths.len(), usize::from(register_first));
        assert_eq!(state.terminals.len(), 1);
    }
}

fn preparation() -> Open {
    let mut open = sample_open("n1", "w1");
    open.labels
        .insert("preparation".to_owned(), "first".to_owned());
    open.cwd = std::env::temp_dir();
    open.argv = vec![
        "/usr/bin/printf".to_owned(),
        "%s".to_owned(),
        "it's ready".to_owned(),
    ];
    open
}

fn run_startup(command: &str, input: &str) -> std::process::Output {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let mut child = Command::new("/bin/sh")
        .args(["-c", command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the terminal command");
    child
        .stdin
        .take()
        .expect("piped terminal input")
        .write_all(input.as_bytes())
        .expect("send the attempt identifier");
    child.wait_with_output().expect("wait for terminal output")
}

#[test]
fn lost_or_unpersisted_handles_cannot_start_preparation_or_be_adopted_by_title() {
    let dir = std::env::temp_dir().join(format!("jidoka-orca-gate-{}", std::process::id()));
    let file = dir.join("orca-terminals.json");
    let refused_write = file.with_extension("json.tmp");
    let fake = FakeOrca::new();
    let restart = || Orca::with(Box::new(fake.clone()), "o1", Some(file.clone()));
    let open = preparation();
    let volatile = Orca::with(Box::new(fake.clone()), "o1", None);
    assert!(matches!(
        volatile.open(&open),
        Err(Error::OpenNotStarted(_))
    ));

    fake.0.lock().unwrap().replace_created_reply = Some(Err(CliError::Response("lost".to_owned())));
    assert!(matches!(
        restart().open(&open),
        Err(Error::UnconfirmedOpen(_))
    ));
    std::fs::create_dir_all(&refused_write).unwrap();
    assert!(matches!(
        restart().open(&open),
        Err(Error::UnconfirmedOpen(_))
    ));
    std::fs::remove_dir(refused_write).unwrap();

    let id = restart().open(&open).unwrap();
    assert_eq!(id.0, "term_3");
    assert_eq!(restart().list().unwrap()[0].id, id);
    let command = {
        let state = fake.0.lock().unwrap();
        for untracked in ["term_1", "term_2"] {
            let term = &state.terminals[untracked];
            assert_eq!(term.title, "w1");
            assert_eq!(term.sent.len(), 0);
            assert_eq!(run_startup(&term.command, "").stdout.len(), 0);
        }
        let tracked = &state.terminals[&id.0];
        assert_eq!(tracked.sent.len(), 1);
        assert!(
            tracked.sent[0]
                .windows(2)
                .any(|args| args == ["--text", "first"])
        );
        tracked.command.clone()
    };
    assert_eq!(run_startup(&command, "second\n").stdout.len(), 0);
    let activated = run_startup(&command, "first\n");
    assert!(activated.status.success());
    assert_eq!(activated.stdout, b"it's ready");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_lost_activation_reply_reuses_the_saved_handle_without_resending() {
    let dir = std::env::temp_dir().join(format!("jidoka-orca-activation-{}", std::process::id()));
    let fake = FakeOrca::new();
    let restart = || {
        Orca::with(
            Box::new(fake.clone()),
            "o1",
            Some(dir.join("orca-terminals.json")),
        )
    };
    fake.0.lock().unwrap().lose_send_reply = true;
    let mut open = preparation();
    assert!(matches!(
        restart().open(&open),
        Err(Error::UnconfirmedOpen(_))
    ));
    let driver = restart();
    let id = driver.open(&open).unwrap();
    assert_eq!(id.0, "term_1");
    assert_eq!(fake.0.lock().unwrap().terminals[&id.0].sent.len(), 1);
    open.labels
        .insert("preparation".to_owned(), "second".to_owned());
    assert!(matches!(driver.open(&open), Err(Error::OpenNotStarted(_))));

    fake.0
        .lock()
        .unwrap()
        .terminals
        .get_mut(&id.0)
        .unwrap()
        .live = false;
    assert!(matches!(
        driver.list().unwrap()[0].state,
        jidoka_outpost_driver::State::Exited(_)
    ));
    fake.0.lock().unwrap().force_error = Some("terminal_exited".to_owned());
    driver.close(&id).unwrap();
    driver.acknowledge_exit(&id).unwrap();
    assert_eq!(driver.observe(0).unwrap().len(), 0);
    assert_eq!(restart().list().unwrap().len(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tracked_terminal_omitted_from_list_is_probed_directly_and_never_respawned() {
    use jidoka_outpost_driver::State;

    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);
    let id = driver.open(&sample_open("coord-1", "coordinator")).unwrap();

    // Simulate `terminal list` truncating/omitting the tracked handle: `list` probes it directly via `terminal read`.
    fake.0.lock().unwrap().force_json = Some(json!({"ok": true, "result": {"terminals": []}}));
    let listed = driver.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert!(matches!(listed[0].state, State::Running));

    // Re-opening while omitted from `list` reuses the existing handle instead of creating a duplicate.
    fake.0.lock().unwrap().force_json = Some(json!({"ok": true, "result": {"terminals": []}}));
    let reopened = driver.open(&sample_open("coord-1", "coordinator")).unwrap();
    assert_eq!(reopened, id);
    assert_eq!(fake.0.lock().unwrap().terminals.len(), 1);

    fake.0.lock().unwrap().force_json = Some(json!({"ok": true, "result": {"terminals": []}}));
    assert_eq!(
        driver.observe(0).unwrap(),
        Vec::<jidoka_outpost_driver::Observation>::new()
    );

    // A direct probe can confirm exit even after the terminal disappears. Keep it
    // listed until acknowledgement; propagate a transient failure without forgetting it.
    let exited_driver = Orca::with(
        Box::new(StubCli {
            responses: std::sync::Mutex::new(std::collections::VecDeque::from([
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                ok_json(&json!({"ok": true, "result": {"terminal": {"handle": "term_ex"}}})),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                ok_json(&json!({"ok": true, "result": {"status": "exited"}})),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                fail("runtime_timeout"),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                fail("terminal_handle_stale"),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                fail("terminal_handle_stale"),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
                ok_json(&json!({"ok": true, "result": {"terminals": []}})),
            ])),
        }),
        "o1",
        None,
    );
    let ex_id = exited_driver
        .open(&sample_open("coord-ex", "coordinator"))
        .unwrap();
    assert_eq!(ex_id.0, "term_ex");
    let ex_list = exited_driver.list().unwrap();
    assert_eq!(ex_list.len(), 1);
    assert!(matches!(ex_list[0].state, State::Exited(_)));
    assert!(matches!(exited_driver.list(), Err(Error::Driver(_))));
    assert_eq!(exited_driver.list().unwrap(), ex_list);
    let observations = exited_driver.observe(0).unwrap();
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].terminal, ex_id);
    assert_eq!(observations[0].change, Change::Exited(Exit::Code(0)));
    assert_eq!(exited_driver.list().unwrap(), ex_list);
    assert_eq!(
        exited_driver.observe(observations[0].seq).unwrap(),
        Vec::<jidoka_outpost_driver::Observation>::new()
    );
    exited_driver.acknowledge_exit(&ex_id).unwrap();
    exited_driver.acknowledge_exit(&ex_id).unwrap();
    assert_eq!(
        exited_driver.list().unwrap(),
        Vec::<jidoka_outpost_driver::Terminal>::new()
    );
}

#[test]
fn git_worktree_registers_parent_repo_instead_of_top_level_folder() {
    let base = std::env::temp_dir().join(format!("jidoka-orca-wt-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&base));
    let repo_root = base.join("repos").join("jidoka");
    let wt_abs = base.join("worktrees").join("wt-abs");
    let wt_rel = base.join("worktrees").join("wt-rel");
    let wt_bad = base.join("worktrees").join("wt-bad");
    let wt_sub = base.join("worktrees").join("wt-sub");
    let wt_bare = base.join("worktrees").join("wt-bare");
    std::fs::create_dir_all(repo_root.join(".git").join("worktrees").join("wt-abs")).unwrap();
    std::fs::create_dir_all(&wt_abs).unwrap();
    std::fs::create_dir_all(&wt_rel).unwrap();
    std::fs::create_dir_all(&wt_bad).unwrap();
    std::fs::create_dir_all(&wt_sub).unwrap();
    std::fs::create_dir_all(&wt_bare).unwrap();

    // Absolute gitdir pointing to `<repo>/.git/worktrees/wt-abs`.
    std::fs::write(
        wt_abs.join(".git"),
        format!(
            "gitdir: {}\n",
            repo_root
                .join(".git")
                .join("worktrees")
                .join("wt-abs")
                .display()
        ),
    )
    .unwrap();
    // Relative gitdir pointing to `../../repos/jidoka/.git/worktrees/wt-rel`.
    std::fs::write(
        wt_rel.join(".git"),
        "gitdir: ../../repos/jidoka/.git/worktrees/wt-rel\n",
    )
    .unwrap();
    // Malformed, submodule, and bare-repo .git files fall back to folder registration.
    std::fs::write(wt_bad.join(".git"), "not-a-gitdir\n").unwrap();
    std::fs::write(
        wt_sub.join(".git"),
        "gitdir: ../../repos/jidoka/.git/modules/sub\n",
    )
    .unwrap();
    std::fs::write(
        wt_bare.join(".git"),
        format!(
            "gitdir: {}\n",
            base.join("repos")
                .join("bare.git")
                .join("worktrees")
                .join("wt-bare")
                .display()
        ),
    )
    .unwrap();

    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);
    for (name, cwd) in [
        ("n-abs", &wt_abs),
        ("n-rel", &wt_rel),
        ("n-bad", &wt_bad),
        ("n-sub", &wt_sub),
        ("n-bare", &wt_bare),
    ] {
        fake.0.lock().unwrap().force_create_error = Some("worktree not registered".to_owned());
        let mut open = sample_open(name, name);
        open.cwd = cwd.clone();
        let _ = driver.open(&open).unwrap();
    }

    let registered = fake.0.lock().unwrap().registered_paths.clone();
    let expected_repo = std::fs::canonicalize(&repo_root)
        .unwrap_or(repo_root)
        .display()
        .to_string();
    assert_eq!(
        registered
            .iter()
            .filter(|entry| *entry == &format!("git:{expected_repo}"))
            .count(),
        2,
        "expected both absolute and relative git worktrees to resolve to canonical repo, got: {registered:?}"
    );
    assert_eq!(
        registered
            .iter()
            .filter(|entry| *entry == &format!("show:path:{expected_repo}"))
            .count(),
        2,
        "expected external-worktree-visibility=show for both worktrees, got: {registered:?}"
    );
    for fallback in [&wt_bad, &wt_sub, &wt_bare] {
        assert!(
            registered
                .iter()
                .any(|entry| entry == &fallback.display().to_string()),
            "expected {fallback:?} to fall back to folder registration, got: {registered:?}"
        );
    }
    assert!(
        !registered
            .iter()
            .any(|entry| entry == &wt_abs.display().to_string()),
        "git worktree must not be registered as top-level folder: {registered:?}"
    );
    drop(std::fs::remove_dir_all(&base));
}

struct StubCli {
    responses: std::sync::Mutex<std::collections::VecDeque<Output>>,
}

impl Cli for StubCli {
    fn call(&self, _arguments: &[&str]) -> Result<Output, CliError> {
        self.responses
            .lock()
            .map_err(|why| CliError::Response(why.to_string()))?
            .pop_front()
            .ok_or_else(|| CliError::Response("no stubbed response left".to_owned()))
    }
}

#[test]
fn closing_without_the_runtime_does_not_confirm_the_terminal_is_gone() {
    let fake = FakeOrca::new();
    let driver = Orca::with(Box::new(fake.clone()), "o1", None);
    let id = driver.open(&sample_open("n", "w")).unwrap();
    fake.0.lock().unwrap().force_error = Some("runtime socket not found".to_owned());

    assert!(matches!(driver.close(&id), Err(Error::Driver(_))));
    assert_eq!(driver.observe(0).unwrap(), Vec::new());
}

#[test]
#[ignore = "needs a running local Orca runtime"]
fn live_orca_probe_and_list() {
    let driver = Orca::new(Orca::default_program(), "jidoka-live-test", None);
    let probe = driver.probe().unwrap();
    assert_eq!(probe.driver, "orca");
    let _ = driver.list().unwrap();
}

#[test]
#[ignore = "requires an Orca runtime for JIDOKA_TEST_AGENT_USER and JIDOKA_TEST_AGENT_WORKTREE"]
fn live_orca_adopts_a_terminal_running_as_the_agents_user() {
    let (Ok(user), Some(cwd)) = (
        std::env::var("JIDOKA_TEST_AGENT_USER"),
        std::env::var_os("JIDOKA_TEST_AGENT_WORKTREE"),
    ) else {
        eprintln!(
            "set JIDOKA_TEST_AGENT_USER and JIDOKA_TEST_AGENT_WORKTREE to exercise cross-user Orca adoption"
        );
        return;
    };
    let owner = format!("jidoka-test-agent-{}", std::process::id());
    let state_path = std::env::temp_dir().join(format!("{owner}.json"));
    let driver = || {
        Orca::new(
            Orca::default_program_with(None),
            &owner,
            Some(state_path.clone()),
        )
        .with_agent_user(&user)
    };
    let first = driver();
    first.probe().unwrap();
    let open = Open {
        name: owner.clone(),
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'jidoka account: %s\\n' \"$(id -un)\"; read -r line".into(),
        ],
        cwd: cwd.into(),
        env: BTreeMap::new(),
        labels: BTreeMap::new(),
    };
    let terminal = first.open(&open).unwrap();
    let restarted = driver();
    let adopted = restarted.open(&open);
    let observed = restarted.observe(0);
    let account = format!("jidoka account: {user}");
    let launched_as_user = (0..100).any(|_| {
        restarted
            .read(&terminal, 10)
            .is_ok_and(|screen| screen.contains(&account))
    });
    let closed = restarted.close(&terminal);
    std::fs::remove_file(state_path).unwrap();
    closed.unwrap();
    assert_eq!(adopted.unwrap(), terminal);
    assert_eq!(observed.unwrap(), Vec::new());
    assert!(launched_as_user, "the terminal did not run as {user}");
}
