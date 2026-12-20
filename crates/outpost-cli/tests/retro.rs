//! Integration tests for Outpost Session collection and refusal-friction mining.

use jidoka_outpost_cli::retro::{mine_sessions_from_store, parse_session_steps, render_friction};
use jidoka_outpost_cli::watchdogs::find_session_file;
use jidoka_outpost_store::{Sessions as _, WorkerId};
use jidoka_outpost_store_sqlite::Sqlite;

#[test]
fn mines_refusal_friction_from_claude_pi_and_codex_envelopes() {
    let store = Sqlite::memory().unwrap();
    // Claude Code envelope (`message`) with `tool_use_id` resolution + unrelated `bash` recovery tool call.
    let claude_session = [
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"tu1","name":"done"}]}}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu1","content":"done refused: missing required wrq job `gate` for pushed branch head tree `abc123`"}]}}"#,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"tu2","name":"bash"}]}}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu2","content":"ok"}]}}"#,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"tu3","name":"done"}]}}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu3","is_error":false,"content":"recorded as Event 5"}]}}"#,
    ]
    .join("\n");

    // Codex envelope (`payload` with `function_call` / `function_call_output` + `call_id`),
    // plus array/object/missing content shapes for `extract_text`.
    let codex_session = [
        r#"{"payload":{"type":"function_call","call_id":"c1","name":"ask"}}"#,
        r#"{"payload":{"type":"function_call_output","call_id":"c1","is_error":true,"output":[{"type":"text","text":"question is required"}]}}"#,
        r#"{"role":"assistant","tool_calls":[{"id":"c2","name":"ask"}]}"#,
        r#"{"payload":{"type":"function_call_output","call_id":"c2","is_error":false,"output":{"ok":true}}}"#,
        r#"{"payload":{"type":"function_call_output","call_id":"c2","is_error":false}}"#,
    ]
    .join("\n");

    let steps = parse_session_steps(&claude_session);
    assert_ne!(steps, []);

    store
        .append_session_chunk(
            &WorkerId("w1".to_owned()),
            "p#1",
            "developer",
            "/wt/.claude/projects/p/s.jsonl",
            claude_session.len() as u64,
            &claude_session,
            100,
        )
        .unwrap();
    store
        .append_session_chunk(
            &WorkerId("w2".to_owned()),
            "p#2",
            "developer",
            "/wt/.codex/sessions/2026/01/01/s.jsonl",
            codex_session.len() as u64,
            &codex_session,
            101,
        )
        .unwrap();

    let patterns = mine_sessions_from_store(&store).unwrap();
    assert_eq!(patterns.len(), 2);
    assert_eq!(patterns[0].pattern, "done:evidence_mismatch");
    assert_eq!(patterns[0].occurrences, 1);
    assert_eq!(patterns[0].total_recovery_turns, 2);
    assert_eq!(patterns[0].total_recovery_tool_calls, 2);
    assert_eq!(patterns[1].pattern, "mcp:ask:invalid_args");
    assert_eq!(patterns[1].total_recovery_turns, 1);

    let text = render_friction(&patterns, false);
    assert!(text.contains("done:evidence_mismatch"));
    assert!(text.contains("recovery_turns=2"));

    let json_text = render_friction(&patterns, true);
    assert!(json_text.contains("\"pattern\": \"done:evidence_mismatch\""));
    assert!(json_text.contains("\"total_recovery_turns\": 2"));
}

#[test]
fn find_session_file_discovers_nested_codex_and_claude_sessions() {
    let dir = std::env::temp_dir().join(format!("jidoka-nested-session-{}", std::process::id()));
    let nested = dir.join(".codex/sessions/2026/12/20");
    std::fs::create_dir_all(&nested).unwrap();
    let file = nested.join("rollout.jsonl");
    std::fs::write(&file, "{}\n").unwrap();
    assert_eq!(find_session_file(&dir), Some(file));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn outpost_retro_cli_subcommand_runs_read_only_over_sqlite() {
    use clap::Parser as _;
    use jidoka_outpost_cli::app::{Cli, run_to};
    use jidoka_testkit::FakeDriver;
    use std::sync::Arc;

    let db = std::env::temp_dir().join(format!("jidoka-outpost-retro-{}.db", std::process::id()));
    let store = Sqlite::open(&db).unwrap();
    drop(store);

    let mut out = Vec::new();
    let cli = Cli::parse_from(["jidoka-outpost", "retro", "--db", db.to_str().unwrap()]);
    run_to(cli, &mut out, std::future::pending(), |_| {
        Arc::new(FakeDriver::default())
    })
    .await
    .unwrap();
    assert!(
        String::from_utf8(out)
            .unwrap()
            .contains("No refusal friction")
    );
    drop(std::fs::remove_file(&db));
}
