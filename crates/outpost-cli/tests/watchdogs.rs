//! Tests for Outpost Run watchdogs: spin-loop breaker (3 fail / 10 pass interleaved),
//! bounded Worktree mtime check, Pi failed-thinking block stripping, startup-dialog detection,
//! and Session JSONL delta helpers.

use std::time::{Duration, SystemTime};

use jidoka_domain::run_watchdogs::ProviderFault;
use jidoka_outpost_cli::watchdogs::{
    SessionEvent, SpinLoopDetector, StartupDialog, detect_startup_dialog, find_session_file,
    format_spin_nudge, parse_session_events, read_complete_jsonl_delta, strip_pi_failed_thinking,
    worktree_active_since, worktree_recently_modified,
};
use serde_json::json;

#[test]
fn spin_loop_detector_triggers_at_3_interleaved_failures_and_10_successes() {
    let mut det = SpinLoopDetector::default();
    let args_a = json!({"b": 2, "a": 1});
    let args_a_reordered = json!({"a": 1, "b": 2});
    let args_b = json!({"cmd": "ls"});

    // Interleaved A (fail) -> B (pass) -> A (fail) -> B (pass) -> A (fail) triggers at 3!
    assert_eq!(det.observe("bash", &args_a, "err", true), None);
    assert_eq!(det.observe("bash", &args_b, "ok", false), None);
    assert_eq!(det.observe("bash", &args_a_reordered, "err", true), None);
    assert_eq!(det.observe("bash", &args_b, "ok", false), None);
    let trig = det.observe("bash", &args_a, "err", true).unwrap();
    assert_eq!(trig.tool_name, "bash");
    assert_eq!(trig.count, 3);
    assert!(trig.is_error);
    let nudge = format_spin_nudge(&trig);
    assert!(
        nudge.contains("failing `bash`") && nudge.contains("3 times"),
        "{nudge}"
    );

    // 3 identical succeeding reads do NOT trigger; 10th triggers!
    let read_args = json!({"path": "src/lib.rs", "lines": [1, 20]});
    for _ in 0..9 {
        assert_eq!(det.observe("read", &read_args, "content", false), None);
    }
    let pass_trig = det.observe("read", &read_args, "content", false).unwrap();
    assert_eq!(pass_trig.count, 10);
    assert!(!pass_trig.is_error);
    assert!(format_spin_nudge(&pass_trig).contains("identical `read`"));

    // Evicts oldest digests when distinct entries exceed the bounded cap.
    for i in 0..1030u32 {
        assert_eq!(det.observe("stat", &json!({"i": i}), "ok", false), None);
    }
}

#[test]
fn parse_tool_completions_startup_dialog_pi_thinking_and_worktree_mtime() {
    let jsonl = concat!(
        "not-json\n",
        r#"{"role":"user","text":"hi"}"#,
        "\n",
        r#"{"tool_name":"bash","arguments":{"cmd":"cargo test"},"result":"failed","is_error":true}"#,
        "\n",
        r#"{"name":"read","input":{"file":"a.rs"},"output":{"ok":true},"isError":false}"#,
        "\n",
    );
    let parsed = parse_session_events(jsonl);
    assert_eq!(parsed.len(), 2);
    assert!(matches!(
        &parsed[0],
        SessionEvent::ToolCompletion { name, is_error: true, .. } if name == "bash"
    ));
    assert!(matches!(
        &parsed[1],
        SessionEvent::ToolCompletion { name, is_error: false, .. } if name == "read"
    ));

    assert_eq!(
        detect_startup_dialog("Do you trust the files in this folder? [y/N]"),
        Some(StartupDialog::WaitingForHumanInput)
    );
    assert_eq!(detect_startup_dialog("Compiling jidoka v0.1.0"), None);

    let pi_session = concat!(
        r#"{"role":"assistant","stopReason":"error","content":[{"type":"thinking","thinking":"bad"},{"type":"text","text":"oops"}]}"#,
        "\n",
        r#"{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","thinking":"keep"},{"type":"text","text":"ok"}]}"#,
        "\n",
        "raw-line",
    );
    let stripped = strip_pi_failed_thinking(pi_session);
    let lines: Vec<&str> = stripped.lines().collect();
    assert!(!lines[0].contains("thinking"), "{}", lines[0]);
    assert!(lines[0].contains("oops"), "{}", lines[0]);
    assert!(lines[1].contains("keep"), "{}", lines[1]);
    assert_eq!(lines[2], "raw-line");
}

#[test]
fn pi_repair_preserves_crlf_and_an_unterminated_final_turn() {
    let failed = r#"{"role":"assistant","stopReason":"aborted","content":[{"type":"thinking"}]}"#;
    let repaired = strip_pi_failed_thinking(&format!("{failed}\r\n{failed}"));
    let (first, last) = repaired.split_once("\r\n").unwrap();
    assert_eq!(first, last);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(last).unwrap(),
        json!({"role":"assistant","stopReason":"aborted","content":[]})
    );
}

#[test]
fn worktree_mtime_and_jsonl_delta_helpers() {
    // Bounded worktree mtime check skips .git and detects recent modifications.
    let dir = std::env::temp_dir().join(format!("jidoka-mtime-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/file.rs"), "fn main() {}").unwrap();
    let now = SystemTime::now();
    assert!(worktree_recently_modified(
        &dir,
        now,
        Duration::from_secs(60),
        4,
        100
    ));
    assert!(!worktree_recently_modified(
        &dir,
        now,
        Duration::from_secs(0),
        4,
        100
    ));
    assert!(!worktree_recently_modified(
        &dir,
        now,
        Duration::from_secs(60),
        4,
        0
    ));
    // Future mtime (concurrent write / clock skew) counts as recently modified.
    assert!(worktree_recently_modified(
        &dir,
        SystemTime::UNIX_EPOCH,
        Duration::from_secs(60),
        4,
        100
    ));
    // Entry cap stops traversal after visiting max_entries.
    assert!(!worktree_recently_modified(
        &dir,
        now + Duration::from_secs(3600),
        Duration::from_secs(1),
        4,
        1
    ));
    assert!(!worktree_recently_modified(
        &dir.join("missing-dir"),
        now,
        Duration::from_secs(60),
        4,
        100
    ));
    // Launch grace window: within 5s of started_at does not mark Worktree active; past 5s does.
    assert!(!worktree_active_since(&dir, now, now));
    assert!(!worktree_active_since(
        &dir,
        now + Duration::from_secs(10),
        now
    ));
    assert!(worktree_active_since(
        &dir,
        now - Duration::from_secs(15),
        now
    ));
    // Partial JSONL line retention, truncation reset, find_session_file, and provider error parsing.
    let pi_dir = dir.join(".pi/sessions");
    std::fs::create_dir_all(&pi_dir).unwrap();
    let sess = pi_dir.join("run.jsonl");
    std::fs::write(
        &sess,
        "{\"tool_name\":\"ls\",\"result\":\"ok\"}\n{\"http_status\":503}\n{\"partial",
    )
    .unwrap();
    assert_eq!(find_session_file(&dir).as_deref(), Some(sess.as_path()));
    let mut offset = 0u64;
    let delta1 = read_complete_jsonl_delta(&sess, &mut offset).unwrap();
    let ev1 = parse_session_events(&delta1);
    assert!(ev1.contains(&SessionEvent::ProviderFault(ProviderFault::Outage)));
    assert_eq!(read_complete_jsonl_delta(&sess, &mut offset), None);
    // Truncating shorter than offset resets offset to 0.
    std::fs::write(&sess, "{\"status\":400}\n").unwrap();
    let delta2 = read_complete_jsonl_delta(&sess, &mut offset).unwrap();
    assert_eq!(
        parse_session_events(&delta2),
        vec![SessionEvent::ProviderFault(ProviderFault::Refusal)]
    );
    // Trailing newline is preserved by strip_pi_failed_thinking.
    assert!(strip_pi_failed_thinking("raw\n").ends_with('\n'));
    drop(std::fs::remove_dir_all(&dir));
}
