use std::collections::BTreeSet;

use jidoka_outpost_store::{
    Claim, CommandId, Known, Outcome, OutpostStore, Sealed, SecretError, Secrets, Sessions,
    WorkerId,
};

fn worker(name: &str) -> WorkerId {
    WorkerId(name.to_owned())
}

fn known(id: u64, name: &str) -> Known {
    Known {
        id: CommandId(id),
        issue: "i1".to_owned(),
        role: "developer".to_owned(),
        worker: worker(name),
    }
}

fn grant(id: u64, name: &str) -> Claim {
    Claim {
        id: CommandId(id),
        worker: worker(name),
        granted: true,
    }
}

fn kinds(store: &impl OutpostStore) -> Vec<String> {
    store
        .events_after(0, 100)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

/// Run every check on a fresh store from `make`.
///
/// # Panics
/// When the store answers differently from the port's contract.
pub fn conformance<S: OutpostStore + Secrets + Sessions>(make: impl Fn() -> S) {
    commands_are_read_by_cursor_and_start_unapplied(&make());
    a_start_is_recorded_with_its_command_and_event(&make());
    a_repeated_grant_starts_nothing(&make());
    a_refusal_starts_nothing(&make());
    reconciling_stops_the_agent_and_blocks_a_late_grant(&make());
    events_are_numbered_without_a_gap(&make());
    project_installs_are_recorded_once_per_attempt(&make());
    an_ending_is_recorded_once(&make());
    what_runs_and_what_ended_is_remembered(&make());
    a_secret_is_kept_once_and_the_first_stays(&make());
    a_secret_is_sealed_again_under_the_current_key_all_together(&make());
    sessions_are_appended_resumed_and_reconstructed(&make());
}

fn commands_are_read_by_cursor_and_start_unapplied(store: &impl OutpostStore) {
    assert_eq!(store.commands_cursor().unwrap(), 0);
    store
        .record_commands(&[known(1, "w1"), known(2, "w2")], 3)
        .unwrap();
    assert_eq!(store.commands_cursor().unwrap(), 3);
    store.record_commands(&[], 5).unwrap();
    assert_eq!(store.commands_cursor().unwrap(), 5);
    store
        .record_commands(&[known(2, "w2"), known(4, "w4")], 4)
        .unwrap();
    assert_eq!(
        store.commands_cursor().unwrap(),
        5,
        "an older page does not move the cursor back"
    );
    assert!(store.record_commands(&[known(6, "w6")], u64::MAX).is_err());
    let unapplied = store.unapplied().unwrap();
    assert_eq!(
        unapplied.iter().map(|k| k.id).collect::<Vec<_>>(),
        [CommandId(1), CommandId(2), CommandId(4)],
        "an older page can add a Command, but a failed cursor update cannot"
    );
    assert_eq!(unapplied[0].issue, "i1");
    assert_eq!(unapplied[1].worker, worker("w2"));
}

fn a_start_is_recorded_with_its_command_and_event(store: &impl OutpostStore) {
    store.record_commands(&[known(1, "w1")], 1).unwrap();
    assert_eq!(
        store.receive(&grant(1, "w1"), 10).unwrap(),
        Outcome::Started
    );
    assert_eq!(store.unapplied().unwrap().len(), 0);
    assert_eq!(store.agents().unwrap(), BTreeSet::from([worker("w1")]));
    let events = store.events_after(0, 10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].seq, events[0].at), (1, 10));
    assert_eq!(events[0].kind, "worker_started");
    assert!(events[0].body.contains("\"command\":1"));
}

fn a_repeated_grant_starts_nothing(store: &impl OutpostStore) {
    store.receive(&grant(1, "w1"), 10).unwrap();
    assert_eq!(
        store.receive(&grant(1, "w1"), 11).unwrap(),
        Outcome::Duplicate
    );
    assert_eq!(kinds(store), ["worker_started"]);
}

fn a_refusal_starts_nothing(store: &impl OutpostStore) {
    let refused = Claim {
        granted: false,
        ..grant(1, "w1")
    };
    assert_eq!(store.receive(&refused, 10).unwrap(), Outcome::Refused);
    assert_eq!(store.agents().unwrap().len(), 0);
    assert_eq!(kinds(store).len(), 0);
}

fn reconciling_stops_the_agent_and_blocks_a_late_grant(store: &impl OutpostStore) {
    store.receive(&grant(1, "w1"), 10).unwrap();
    store.receive(&grant(2, "w2"), 11).unwrap();
    assert_eq!(store.superseded_cursor().unwrap(), 0);
    let stopped = store.reconcile(&[(1, worker("w1"))], 12).unwrap();
    assert_eq!(stopped, BTreeSet::from([worker("w1")]));
    assert_eq!(store.agents().unwrap(), BTreeSet::from([worker("w2")]));
    assert_eq!(store.superseded_cursor().unwrap(), 1);
    assert!(
        store
            .reconcile(&[(1, worker("w1"))], 13)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.receive(&grant(3, "w1"), 14).unwrap(),
        Outcome::Superseded
    );
    assert_eq!(store.agents().unwrap(), BTreeSet::from([worker("w2")]));
    assert_eq!(
        kinds(store),
        [
            "worker_started",
            "worker_started",
            "worker_stopped",
            "grant_dropped"
        ]
    );
}

fn events_are_numbered_without_a_gap(store: &impl OutpostStore) {
    assert_eq!(store.record_event("disk_full", "{}", 1).unwrap(), 1);
    assert_eq!(store.record_event("working", "{}", 2).unwrap(), 2);
    assert_eq!(store.record_event("exited", "{}", 3).unwrap(), 3);
    let page = store.events_after(1, 1).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].seq, 2);
    assert_eq!(store.events_after(3, 10).unwrap(), vec![]);
}

fn project_installs_are_recorded_once_per_attempt(store: &impl OutpostStore) {
    let install = r#"{"kind":"provisioned","worker":"w1","host":"h1","agent":"","revision":1,
        "attempt":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "worktree":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "tool":"python","version":"3.13","file":"mise.toml","outcome":"installed","duration_ms":42}"#;
    let record = |body: &str, at| store.record_event("provisioned", body, at).unwrap();
    assert_eq!(record(install, 10), 1);
    assert_eq!(record(&install.replace("python", "ruby"), 11), 2);
    assert_eq!(record(&install.replace("3.13", "3.12"), 12), 3);
    assert_eq!(record(&install.replace("mise.toml", ".mise.toml"), 13), 4);

    let held = store.events_after(0, 10).unwrap();
    assert_eq!(record(&install.replace(":42", ":56"), 14), 1);
    assert_eq!(store.events_after(0, 10).unwrap(), held);
    assert_eq!(store.events_after(4, 10).unwrap().len(), 0);
    assert_eq!(record(&install.replace("aaaa", "bbbb"), 15), 5);

    let agent = r#"{"kind":"provisioned","host":"h1","agent":"codex","revision":1,
        "tool":"codex","version":"1.0.0","outcome":"installed","duration_ms":42}"#;
    assert_eq!(record(agent, 16), 6);
    assert_eq!(record(agent, 17), 7);
    assert_eq!(store.record_event("other", install, 18).unwrap(), 8);
}

/// Reopen the same initially empty store after the Factory has taken the failed install.
///
/// # Panics
/// When replaying the attempt after a restart records another Event.
pub fn project_install_after_restart<S: OutpostStore>(open: impl Fn() -> S) {
    let failure = r#"{"kind":"provisioned","worker":"w1","host":"h1","agent":"","revision":1,
        "attempt":"cccccccccccccccccccccccccccccccc",
        "worktree":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "tool":"mise","version":"","outcome":"install_failed","duration_ms":42}"#;
    let store = open();
    store.record_event("provisioned", failure, 10).unwrap();
    let held = store.events_after(0, 1).unwrap()[0].seq;
    drop(store);

    let reopened = open();
    let replay = failure.replace("\"tool\"", "\"file\":null,\"tool\"");
    assert_eq!(
        reopened.record_event("provisioned", &replay, 11).unwrap(),
        held
    );
    assert_eq!(reopened.events_after(held, 10).unwrap().len(), 0);
    assert_eq!(
        reopened.record_event("working", "{}", 12).unwrap(),
        held + 1
    );
}

fn an_ending_is_recorded_once(store: &impl OutpostStore) {
    assert_eq!(store.seen().unwrap(), BTreeSet::new());
    store.reconcile(&[(1, worker("w9"))], 1).unwrap();
    assert_eq!(store.seen().unwrap(), BTreeSet::from([worker("w9")]));

    let body = r#"{"worker":"w1","status":2}"#;
    assert!(store.record_exit("t1", &worker("w1"), body, 5).unwrap());
    assert!(
        !store.record_exit("t1", &worker("w1"), body, 6).unwrap(),
        "the same ending is not recorded again"
    );
    assert!(
        store.record_exit("t2", &worker("w1"), body, 7).unwrap(),
        "another terminal's ending is"
    );
    let events = store.events_after(0, 10).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "worker_exited");
    assert_eq!(events[0].at, 5);
}

fn what_runs_and_what_ended_is_remembered(store: &impl OutpostStore) {
    store
        .record_commands(&[known(1, "w1"), known(2, "w2")], 2)
        .unwrap();
    store.receive(&grant(1, "w1"), 1).unwrap();
    store.receive(&grant(2, "w2"), 2).unwrap();
    let running = store.running().unwrap();
    assert_eq!(
        running.iter().map(|k| k.worker.clone()).collect::<Vec<_>>(),
        [worker("w1"), worker("w2")]
    );
    assert_eq!(
        running[0].issue, "i1",
        "an Agent is opened again with its issue and Role"
    );
    assert_eq!(running[0].role, "developer");
    assert_eq!(store.exited().unwrap(), BTreeSet::new());

    assert!(store.record_exit("t1", &worker("w1"), "{}", 3).unwrap());
    assert!(
        store.record_exit("t1", &worker("w2"), "{}", 4).unwrap(),
        "an address given again to another Worker is another ending"
    );
    assert_eq!(
        store.exited().unwrap(),
        BTreeSet::from([worker("w1"), worker("w2")])
    );
    assert_eq!(
        store.running().unwrap(),
        vec![],
        "an Agent that ended is not running"
    );
    let before = kinds(store);
    assert_eq!(
        store.reconcile(&[(1, worker("w1"))], 5).unwrap(),
        BTreeSet::new(),
        "a supersession after the ending stops nothing"
    );
    assert_eq!(kinds(store), before, "and records no stop");
}

fn a_secret_is_kept_once_and_the_first_stays(store: &impl Secrets) {
    let sealed = |key: &str| Sealed {
        key: key.to_owned(),
        wrapped: vec![1, 2, 3],
        nonce: vec![4; 12],
        ciphertext: vec![5, 6],
        last_four: "WXYZ".to_owned(),
    };
    assert_eq!(store.secret("outpost/node_key").unwrap(), None);
    assert!(
        store
            .keep_secret("outpost/node_key", &sealed("k1"))
            .unwrap()
    );
    assert!(
        !store
            .keep_secret("outpost/node_key", &sealed("k2"))
            .unwrap()
    );
    assert_eq!(
        store.secret("outpost/node_key").unwrap(),
        Some(sealed("k1")),
        "the first stays"
    );
    assert_eq!(store.secret("another").unwrap(), None);
}

fn a_secret_is_sealed_again_under_the_current_key_all_together(store: &impl Secrets) {
    let sealed = |key: &str| Sealed {
        key: key.to_owned(),
        wrapped: vec![1, 2, 3],
        nonce: vec![4; 12],
        ciphertext: vec![5, 6],
        last_four: "WXYZ".to_owned(),
    };
    store
        .keep_secret("outpost/node_key", &sealed("k1"))
        .unwrap();
    store.keep_secret("another", &sealed("k2")).unwrap();
    let wrap_again = |name: &str, old: &Sealed| {
        Ok(Sealed {
            key: "k2".to_owned(),
            wrapped: name.as_bytes().to_vec(),
            ..old.clone()
        })
    };
    assert_eq!(store.rewrap_secrets("k2", &wrap_again).unwrap(), 1);
    let rotated = store.secret("outpost/node_key").unwrap().unwrap();
    assert_eq!(rotated.key, "k2");
    assert_eq!(rotated.wrapped, b"outpost/node_key");
    assert_eq!(rotated.ciphertext, vec![5, 6]);
    assert_eq!(
        store.secret("another").unwrap(),
        Some(sealed("k2")),
        "what is under the current key is left"
    );
    assert_eq!(store.rewrap_secrets("k2", &wrap_again).unwrap(), 0);

    // A secret that cannot be sealed again stops the rotation and changes none.
    store.keep_secret("first", &sealed("k1")).unwrap();
    store.keep_secret("second", &sealed("k1")).unwrap();
    let failing = |name: &str, old: &Sealed| {
        if name == "second" {
            Err(SecretError::Unsealed)
        } else {
            wrap_again(name, old)
        }
    };
    store.rewrap_secrets("k2", &failing).unwrap_err();
    assert_eq!(
        store.secret("first").unwrap(),
        Some(sealed("k1")),
        "first was sealed again before second failed, and is as it was"
    );
}

fn sessions_are_appended_resumed_and_reconstructed(store: &impl Sessions) {
    let w = worker("w1");
    assert_eq!(store.session_offset(&w, "/wt/s.jsonl").unwrap(), 0);
    assert_eq!(store.list_sessions().unwrap(), []);
    assert_eq!(store.session_content(&w).unwrap(), "");

    let line1 = "{\"type\":\"assistant\"}\n";
    let line2 = "{\"type\":\"tool_result\",\"is_error\":true}\n";
    store
        .append_session_chunk(
            &w,
            "p#1",
            "developer",
            "/wt/s.jsonl",
            line1.len() as u64,
            line1,
            10,
        )
        .unwrap();
    assert_eq!(
        store.session_offset(&w, "/wt/s.jsonl").unwrap(),
        line1.len() as u64
    );
    assert_eq!(store.session_offset(&w, "/wt/other.jsonl").unwrap(), 0);

    store
        .append_session_chunk(
            &w,
            "p#1",
            "developer",
            "/wt/s.jsonl",
            (line1.len() + line2.len()) as u64,
            line2,
            20,
        )
        .unwrap();
    let list = store.list_sessions().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].worker, w);
    assert_eq!(list[0].issue, "p#1");
    assert_eq!(list[0].role, "developer");
    assert_eq!(list[0].byte_offset, (line1.len() + line2.len()) as u64);
    assert_eq!(
        store.session_content(&w).unwrap(),
        format!("{line1}{line2}")
    );
}
