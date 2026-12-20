use jidoka_domain::agent::AgentKind;
use jidoka_domain::intent::{IntentKind, VisibleId};
use jidoka_domain::pipeline::{
    Course, Next, Outcome, Pipeline, State as CourseState, Step, StepName,
};
use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};
use jidoka_factory_store::{
    AccessRefusal, Bound, Consent, Directory, Fleet, ForgeIntent, ForgeRow, HostRow, Intents,
    ManagerRequest, Managers, Pendings, People, ProjectRow, Quotas, Registry, RoleCandidate,
    Sealed, SecretError, Settings, SignIns,
};
use jidoka_factory_store::{
    Advance, CommandId, CourseRow, Error, Event, FailureId, FailureRefusal, Failures, Inbox, Issue,
    Key, Kind, MessageId, MessageRefusal, Messages, Refusal, Replier, Resolution, RoleSetting,
    Sender, Standing, State, Store, Subject, Thing, WorkerId,
};

fn key(issue: &str) -> Key {
    Key {
        issue: issue.to_owned(),
        role: "developer".to_owned(),
    }
}

fn worker(name: &str) -> WorkerId {
    WorkerId(name.to_owned())
}

fn event(seq: u64) -> Event {
    Event {
        seq,
        at: 1_000 + i64::try_from(seq).unwrap_or(0),
        kind: "working".to_owned(),
        body: "{}".to_owned(),
    }
}

fn kinds(store: &impl Store) -> Vec<String> {
    store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

/// Run every check on a fresh store from `make`.
///
/// # Panics
/// When the store answers differently from the port's contract.
pub fn conformance<
    S: Store
        + Messages
        + Failures
        + People
        + SignIns
        + Pendings
        + Registry
        + Fleet
        + Managers
        + Quotas
        + Intents
        + jidoka_factory_store::Findings
        + jidoka_factory_store::Usage
        + jidoka_factory_store::Updates,
>(
    make: impl Fn() -> S,
) {
    findings_and_review_heads_persist(&make());
    usage_records_and_placed_workers_persist(&make());
    updates_and_outpost_versions_persist(&make());
    placing_records_the_command_and_its_event(&make());
    a_refused_step_writes_nothing(&make());
    superseding_voids_and_refuses_the_old_claims(&make());
    command_ids_are_unique_across_records(&make());
    claims_are_granted_again_and_unknown_ones_are_none(&make());
    commands_and_supersessions_are_read_by_cursor(&make());
    an_outposts_events_are_held_without_a_gap(&make());
    outposts_are_held_apart(&make());
    a_worker_belongs_to_one_issue_and_role(&make());
    an_issue_is_registered_once_with_its_first_worker(&make());
    what_was_written_is_what_is_read_back(&make());
    roles_of_one_issue_are_kept_apart(&make());
    what_an_outpost_can_run_is_what_it_last_said(&make());
    a_layer_says_of_a_role_what_it_was_last_told(&make());
    a_layer_holds_pipelines_by_name(&make());
    the_projects_are_kept_with_their_sealed_tokens_and_a_key_is_rotated_all_together(&make());
    the_forges_to_sign_in_with_are_kept_with_their_sealed_secrets(&make());
    what_the_factory_is_set_to_do_is_the_default_until_it_is_set(&make());
    the_limits_of_a_role_are_told_with_it_or_alone(&make());
    a_secret_is_kept_once_and_the_first_stays(&make());
    the_hosts_of_an_outpost_are_what_it_last_said_and_the_workers_are_bound_to_them(&make());
    a_command_is_read_by_the_outpost_of_its_worker_and_by_any_when_the_worker_is_bound_to_none(
        &make(),
    );
    a_manager_is_authorized_by_an_owner_who_approves_and_the_token_is_taken_once_and_runs_out(
        &make(),
    );
    an_issue_is_found_by_the_id_the_factory_gave_it(&make());
    a_course_is_advanced_with_its_next_worker_and_the_place_looked_at(&make());
    the_end_of_a_course_closes_the_workers_of_its_issue(&make());
    reads_by_cursor_come_in_order_a_page_at_a_time(&make());
    messages_are_delivered_to_an_inbox_and_read_in_order(&make());
    a_failure_is_one_record_whose_alerts_hide_when_it_is_resolved(&make());
    hosts_of_one_name_on_two_outposts_are_two_failures(&make());
    a_project_reads_the_failures_it_was_told_of(&make());
    the_directory_is_kept_whole(&make());
    a_course_that_reaches_an_optional_step_asks_and_the_decision_moves_the_course_with_the_reply(
        &make(),
    );
    what_was_heard_of_the_current_workers_only_moves_forward(&make());
    a_change_is_recorded_as_an_event_of_its_kind(&make());
    an_outposts_last_call_only_moves_forward(&make());
    a_passkey_is_registered_with_its_record_and_the_record_goes_with_it(&make());
    what_a_first_request_kept_is_taken_once_before_it_ends(&make());
    sign_ins_are_made_used_ended_and_end_with_the_passkeys(&make());
    the_rules_hold_on_a_directory_that_was_kept_and_a_refused_change_keeps_nothing(&make());
    the_first_reply_closes_a_message_and_an_escalation_goes_with_its_request(&make());
    quotas_and_capabilities_are_persisted_and_role_models_round_trip(&make());
    forge_intents_and_input_messages_are_persisted(&make());
}

fn placing_records_the_command_and_its_event(store: &impl Store) {
    let command = store.place(&key("i1"), worker("w1"), 10).unwrap();
    assert_eq!(command, CommandId(1));
    let stored = store.commands_after(0, 10).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, command);
    assert_eq!(stored[0].key, key("i1"));
    assert_eq!(stored[0].worker, worker("w1"));
    let events = store.events(0, 10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].seq, events[0].at), (1, 10));
    assert_eq!(events[0].kind, "worker_placed");
    assert!(events[0].body.contains("\"worker\":\"w1\""));
}

fn a_refused_step_writes_nothing(store: &impl Store) {
    store.place(&key("i1"), worker("w1"), 10).unwrap();
    let refused = store.place(&key("i1"), worker("w2"), 11);
    assert!(matches!(refused, Err(Error::Refused(Refusal::HasCurrent))));
    let refused = store.supersede(&key("i1"), worker("w1"), 12);
    assert!(matches!(refused, Err(Error::Refused(Refusal::IsCurrent))));
    let refused = store.supersede(&key("nothing"), worker("w9"), 13);
    assert!(matches!(refused, Err(Error::Refused(Refusal::NoCurrent))));
    assert_eq!(kinds(store), ["worker_placed"], "no Event for a refusal");
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 1);
}

fn superseding_voids_and_refuses_the_old_claims(store: &impl Store) {
    let first = store.place(&key("i1"), worker("w1"), 10).unwrap();
    let second = store.supersede(&key("i1"), worker("w2"), 11).unwrap();
    assert_eq!(second, CommandId(2));
    let old = store.claim(first, 12).unwrap().unwrap().claim;
    assert!(!old.granted, "the voided Command is refused");
    let answer = store.claim(second, 13).unwrap().unwrap();
    assert_eq!(answer.command.key, key("i1"));
    assert_eq!(answer.command.id, second);
    let new = answer.claim;
    assert!(new.granted);
    assert_eq!(new.worker, worker("w2"));
    assert_eq!(
        kinds(store),
        [
            "worker_placed",
            "worker_superseded",
            "claim_refused",
            "claim_granted"
        ]
    );
    assert_eq!(
        store.superseded_after(0, 10).unwrap(),
        vec![(1, worker("w1"))]
    );
    let again = store.supersede(&key("i1"), worker("w1"), 14);
    assert!(matches!(again, Err(Error::Refused(Refusal::WasSuperseded))));
}

fn command_ids_are_unique_across_records(store: &impl Store) {
    let one = store.place(&key("i1"), worker("w1"), 10).unwrap();
    let two = store.place(&key("i2"), worker("w2"), 11).unwrap();
    assert_eq!((one, two), (CommandId(1), CommandId(2)));
    let claim = store.claim(two, 12).unwrap().unwrap().claim;
    assert!(
        claim.granted,
        "the claim is decided in the Command's own record"
    );
}

fn claims_are_granted_again_and_unknown_ones_are_none(store: &impl Store) {
    let command = store.place(&key("i1"), worker("w1"), 10).unwrap();
    let first = store.claim(command, 11).unwrap().unwrap().claim;
    let second = store.claim(command, 12).unwrap().unwrap().claim;
    assert!(first.granted && second.granted);
    assert_eq!(first, second);
    assert_eq!(store.claim(CommandId(99), 13).unwrap(), None);
}

fn commands_and_supersessions_are_read_by_cursor(store: &impl Store) {
    for (number, issue) in ["i1", "i2", "i3"].into_iter().enumerate() {
        store
            .place(
                &key(issue),
                worker(&format!("w{}", number + 10)),
                i64::try_from(number).unwrap(),
            )
            .unwrap();
    }
    store.supersede(&key("i2"), worker("w2"), 5).unwrap();
    let page = store.commands_after(1, 2).unwrap();
    assert_eq!(
        page.iter().map(|stored| stored.id).collect::<Vec<_>>(),
        [CommandId(2), CommandId(3)]
    );
    let rest = store.commands_after(3, 10).unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].id, CommandId(4));
    assert_eq!(store.commands_after(4, 10).unwrap().len(), 0);
    assert_eq!(store.superseded_after(1, 10).unwrap().len(), 0);
}

fn an_outposts_events_are_held_without_a_gap(store: &impl Store) {
    assert_eq!(store.held("o1").unwrap(), 0);
    assert_eq!(
        store.accept_events("o1", &[event(2), event(3)]).unwrap(),
        0,
        "a gap before it"
    );
    assert_eq!(store.accept_events("o1", &[event(1), event(2)]).unwrap(), 2);
    assert_eq!(
        store.accept_events("o1", &[event(1), event(2)]).unwrap(),
        2,
        "a repeat"
    );
    assert_eq!(
        store
            .accept_events("o1", &[event(2), event(3), event(4)])
            .unwrap(),
        4,
        "an overlap keeps only what is new"
    );
    assert_eq!(store.accept_events("o1", &[]).unwrap(), 4);
    assert_eq!(store.held("o1").unwrap(), 4);
    let kept = store.outpost_events("o1", 1, 10).unwrap();
    assert_eq!(
        kept.iter().map(|event| event.seq).collect::<Vec<_>>(),
        [2, 3, 4]
    );
    assert!(matches!(
        store.accept_events("o1", &[event(5), event(7)]),
        Err(Error::Malformed(_))
    ));
    assert!(matches!(
        store.accept_events("o1", &[event(0)]),
        Err(Error::Malformed(_))
    ));
    assert_eq!(
        store.held("o1").unwrap(),
        4,
        "a malformed batch keeps nothing"
    );
}

fn outposts_are_held_apart(store: &impl Store) {
    store.accept_events("o1", &[event(1)]).unwrap();
    assert_eq!(store.held("o2").unwrap(), 0);
    assert_eq!(store.accept_events("o2", &[event(1), event(2)]).unwrap(), 2);
    assert_eq!(store.held("o1").unwrap(), 1);
    assert_eq!(store.outpost_events("o3", 0, 10).unwrap().len(), 0);
}

fn a_worker_belongs_to_one_issue_and_role(store: &impl Store) {
    store.place(&key("i1"), worker("w1"), 1).unwrap();
    let elsewhere = store.place(&key("i2"), worker("w1"), 2);
    assert!(matches!(
        elsewhere,
        Err(Error::Refused(Refusal::UsedElsewhere))
    ));
    store.supersede(&key("i1"), worker("w2"), 3).unwrap();
    let after = store.place(&key("i2"), worker("w1"), 4);
    assert!(
        matches!(after, Err(Error::Refused(Refusal::UsedElsewhere))),
        "whatever became of it in the first record"
    );
    store.place(&key("i2"), worker("w3"), 5).unwrap();
    let swapped = store.supersede(&key("i2"), worker("w2"), 6);
    assert!(matches!(
        swapped,
        Err(Error::Refused(Refusal::UsedElsewhere))
    ));
    assert_eq!(
        kinds(store),
        ["worker_placed", "worker_superseded", "worker_placed"],
        "a refusal writes nothing"
    );
}

fn an_issue_is_registered_once_with_its_first_worker(store: &impl Store) {
    let issue = Issue {
        project: "widgets".to_owned(),
        number: 7,
        title: "a title".to_owned(),
    };
    let first = store
        .adopt_issue(&issue, "triage", worker("triage-widgets-7"), 10)
        .unwrap();
    assert_eq!(first, Some(CommandId(1)));
    let stored = store.commands_after(0, 10).unwrap();
    assert_eq!(
        stored[0].key,
        Key {
            issue: "widgets#7".to_owned(),
            role: "triage".to_owned()
        }
    );
    assert_eq!(stored[0].worker, worker("triage-widgets-7"));
    assert_eq!(
        kinds(store),
        ["issue_registered", "worker_placed"],
        "both in one transaction"
    );

    assert_eq!(
        store
            .adopt_issue(&issue, "triage", worker("another"), 11)
            .unwrap(),
        None,
        "an issue is registered once"
    );
    assert_eq!(kinds(store).len(), 2, "and nothing is written for it again");

    let other = Issue {
        number: 8,
        ..issue.clone()
    };
    assert_eq!(
        store
            .adopt_issue(&other, "triage", worker("triage-widgets-8"), 12)
            .unwrap(),
        Some(CommandId(2))
    );
    let reused = Issue { number: 9, ..issue };
    assert!(matches!(
        store.adopt_issue(&reused, "triage", worker("triage-widgets-8"), 13),
        Err(Error::Refused(Refusal::UsedElsewhere))
    ));
    let events = kinds(store).len();
    assert_eq!(
        events, 4,
        "a refusal writes nothing, the issue's registration included"
    );
    assert_eq!(
        store
            .adopt_issue(
                &Issue {
                    number: 9,
                    project: "widgets".to_owned(),
                    title: "x".to_owned()
                },
                "triage",
                worker("triage-widgets-9"),
                14
            )
            .unwrap(),
        Some(CommandId(3)),
        "the refused issue can be registered again: it was undone"
    );
}

fn what_was_written_is_what_is_read_back(store: &impl Store) {
    // A Worker is not placed under another Role either.
    store.place(&key("i1"), worker("w1"), 1).unwrap();
    let other_role = Key {
        issue: "i1".to_owned(),
        role: "reviewer".to_owned(),
    };
    assert!(matches!(
        store.place(&other_role, worker("w1"), 2),
        Err(Error::Refused(Refusal::UsedElsewhere))
    ));

    // An Outpost's Events keep their kind and body apart.
    let event = Event {
        seq: 1,
        at: 7,
        kind: "the_kind".to_owned(),
        body: "{\"the\":\"body\"}".to_owned(),
    };
    store
        .accept_events("o1", std::slice::from_ref(&event))
        .unwrap();
    assert_eq!(store.outpost_events("o1", 0, 10).unwrap(), vec![event]);

    // A refused claim says where the Command stands.
    store.supersede(&key("i1"), worker("w2"), 3).unwrap();
    let refused = store.claim(CommandId(1), 4).unwrap().unwrap();
    assert!(!refused.claim.granted);
    assert_eq!(refused.standing, jidoka_factory_store::Status::Voided);

    // A registered issue keeps its title in the Event.
    let issue = Issue {
        project: "p".to_owned(),
        number: 3,
        title: "kept title".to_owned(),
    };
    store
        .adopt_issue(&issue, "triage", worker("triage-p-3"), 5)
        .unwrap();
    let registered = store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "issue_registered")
        .unwrap();
    assert!(
        registered.body.contains("kept title"),
        "{}",
        registered.body
    );

    // The largest number is not a number to add one to.
    let extreme = |seq| Event {
        seq,
        at: 1,
        kind: "k".to_owned(),
        body: "{}".to_owned(),
    };
    assert!(matches!(
        store.accept_events("o2", &[extreme(u64::MAX), extreme(0)]),
        Err(Error::Malformed(_))
    ));
    assert_eq!(
        store.held("o2").unwrap(),
        0,
        "and the store is still there to ask"
    );
}

fn roles_of_one_issue_are_kept_apart(store: &impl Store) {
    let role = |name: &str| Key {
        issue: "i1".to_owned(),
        role: name.to_owned(),
    };
    store.place(&role("developer"), worker("dev1"), 1).unwrap();
    store.place(&role("reviewer"), worker("rev1"), 2).unwrap();
    // Replacing the developer is not replacing the reviewer: each Role has its own current Worker.
    store
        .supersede(&role("developer"), worker("dev2"), 3)
        .unwrap();
    store
        .supersede(&role("reviewer"), worker("rev2"), 4)
        .unwrap();
    let superseded: Vec<WorkerId> = store
        .superseded_after(0, 10)
        .unwrap()
        .into_iter()
        .map(|(_, worker)| worker)
        .collect();
    assert_eq!(superseded, [worker("dev1"), worker("rev1")]);
    assert!(matches!(
        store.supersede(&role("reviewer"), worker("rev1"), 5),
        Err(Error::Refused(Refusal::WasSuperseded))
    ));
}

fn reads_by_cursor_come_in_order_a_page_at_a_time(store: &impl Store) {
    for number in 1..=5 {
        let key = key(&format!("i{number}"));
        store.place(&key, worker(&format!("a{number}")), 1).unwrap();
        store
            .supersede(&key, worker(&format!("b{number}")), 2)
            .unwrap();
    }
    let mut after = 0;
    let mut seen = Vec::new();
    loop {
        let page = store.superseded_after(after, 2).unwrap();
        let Some(last) = page.last() else { break };
        assert!(page.len() <= 2, "a page is at most the limit");
        after = last.0;
        seen.extend(page.into_iter().map(|(_, worker)| worker.0));
    }
    assert_eq!(seen, ["a1", "a2", "a3", "a4", "a5"], "in order, none twice");

    let mut after = 0;
    let mut seqs = Vec::new();
    loop {
        let page = store.events(after, 3).unwrap();
        let Some(last) = page.last() else { break };
        assert!(page.len() <= 3);
        after = last.seq;
        seqs.extend(page.into_iter().map(|event| event.seq));
    }
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert!(seqs.len() >= 10);

    let batch: Vec<Event> = (1..=5).map(event).collect();
    store.accept_events("o1", &batch).unwrap();
    let mut after = 0;
    let mut seqs = Vec::new();
    loop {
        let page = store.outpost_events("o1", after, 2).unwrap();
        let Some(last) = page.last() else { break };
        assert!(page.len() <= 2);
        after = last.seq;
        seqs.extend(page.into_iter().map(|event| event.seq));
    }
    assert_eq!(seqs, [1, 2, 3, 4, 5]);
}

fn a_course_is_advanced_with_its_next_worker_and_the_place_looked_at(store: &impl Store) {
    assert_eq!(store.course("i1").unwrap(), None);
    assert_eq!(store.worker_standing(&worker("w1")).unwrap(), None);
    assert_eq!(store.driven("o1").unwrap(), 0);
    let triage = Key {
        issue: "i1".to_owned(),
        role: "triage".to_owned(),
    };
    store.place(&triage, worker("w1"), 1).unwrap();
    assert_eq!(
        store.worker_standing(&worker("w1")).unwrap(),
        Some((triage.clone(), true))
    );

    let step = |state: CourseState, next: Option<(&str, &str)>| Advance {
        issue: "i1".to_owned(),
        course: row(state),
        next: next.map(|(role, name)| (role.to_owned(), worker(name))),
        close: false,
        decision: None,
    };
    store
        .advance(
            "o1",
            3,
            Some(&step(at("write"), Some(("planner", "w2")))),
            10,
        )
        .unwrap();
    assert_eq!(
        store.course("i1").unwrap().unwrap(),
        row(at("write")),
        "where it stands, its visits and the Pipeline it follows, as they were written"
    );
    assert_eq!(store.driven("o1").unwrap(), 3);
    let planner = Key {
        issue: "i1".to_owned(),
        role: "planner".to_owned(),
    };
    assert_eq!(
        store.worker_standing(&worker("w2")).unwrap(),
        Some((planner.clone(), true))
    );

    // A later visit of the Role replaces its Worker, as a supersession does.
    store
        .advance(
            "o1",
            4,
            Some(&step(at("review"), Some(("planner", "w3")))),
            11,
        )
        .unwrap();
    assert_eq!(
        store.worker_standing(&worker("w2")).unwrap(),
        Some((planner.clone(), false))
    );
    assert_eq!(
        store.worker_standing(&worker("w3")).unwrap(),
        Some((planner, true))
    );
    assert_eq!(store.course("i1").unwrap().unwrap().state, at("review"));
    assert_eq!(
        kinds(store),
        [
            "worker_placed",
            "course_advanced",
            "worker_placed",
            "course_advanced",
            "worker_superseded"
        ]
    );

    // Looking at Events that changed nothing only moves the place, and never back.
    store.advance("o1", 9, None, 12).unwrap();
    assert_eq!(store.driven("o1").unwrap(), 9);
    store.advance("o1", 5, None, 13).unwrap();
    assert_eq!(store.driven("o1").unwrap(), 9);
    assert_eq!(store.driven("o2").unwrap(), 0, "each Outpost has its own");

    // A refused step writes nothing: not the Course, not the Events, not the place.
    let refused = store.advance(
        "o1",
        20,
        Some(&step(at("polish"), Some(("planner", "w1")))),
        14,
    );
    assert!(matches!(
        refused,
        Err(Error::Refused(Refusal::UsedElsewhere))
    ));
    assert_eq!(store.course("i1").unwrap().unwrap().state, at("review"));
    assert_eq!(store.driven("o1").unwrap(), 9);
    assert_eq!(kinds(store).len(), 5);
}

fn the_end_of_a_course_closes_the_workers_of_its_issue(store: &impl Store) {
    let step = |state: CourseState, next: Option<(&str, &str)>, close: bool| Advance {
        issue: "i1".to_owned(),
        course: row(state),
        next: next.map(|(role, name)| (role.to_owned(), worker(name))),
        close,
        decision: None,
    };
    store
        .advance(
            "o1",
            1,
            Some(&step(at("write"), Some(("ui_reviewer", "w1")), false)),
            10,
        )
        .unwrap();
    store.place(&key("i1b"), worker("w9"), 11).unwrap();
    store
        .place(
            &Key {
                issue: "i1".to_owned(),
                role: "developer".to_owned(),
            },
            worker("w2"),
            12,
        )
        .unwrap();
    let before = kinds(store).len();
    let active_before = store.active_courses().unwrap();
    assert_eq!(active_before.len(), 1);
    assert_eq!(active_before[0].0, "i1");
    let over = step(CourseState::Completed, None, true);
    store.advance("o1", 2, Some(&over), 13).unwrap();
    assert_eq!(store.active_courses().unwrap().len(), 0);
    for (name, current) in [("w1", false), ("w2", false), ("w9", true)] {
        assert_eq!(
            store.worker_standing(&worker(name)).unwrap().map(|s| s.1),
            Some(current),
            "{name}"
        );
    }
    assert_eq!(
        kinds(store)[before..],
        ["course_advanced", "worker_closed", "worker_closed"],
        "the Role's Workers in order, and no other issue's"
    );
    let mut closed: Vec<String> = store
        .superseded_after(0, 10)
        .unwrap()
        .into_iter()
        .map(|(_, worker)| worker.0)
        .collect();
    closed.sort();
    assert_eq!(
        closed,
        ["w1", "w2"],
        "the Outpost learns of both when it reconciles"
    );
    // Closing again closes nothing.
    store.advance("o1", 3, Some(&over), 14).unwrap();
    assert_eq!(kinds(store).len(), before + 4);
}

fn what_an_outpost_can_run_is_what_it_last_said(store: &impl Store) {
    assert_eq!(store.kinds("o1").unwrap(), Vec::<String>::new());
    store
        .set_kinds(
            "o1",
            &[
                "codex".to_owned(),
                "claude-code".to_owned(),
                "codex".to_owned(),
            ],
        )
        .unwrap();
    assert_eq!(store.kinds("o1").unwrap(), ["claude-code", "codex"]);
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    assert_eq!(
        store.kinds("o1").unwrap(),
        ["claude-code"],
        "what it says now replaces what it said"
    );
    assert_eq!(
        store.kinds("o2").unwrap(),
        Vec::<String>::new(),
        "each Outpost has its own"
    );
    store.set_kinds("o1", &[]).unwrap();
    assert_eq!(store.kinds("o1").unwrap(), Vec::<String>::new());
}

fn an_issue_is_found_by_the_id_the_factory_gave_it(store: &impl Store) {
    assert_eq!(store.issue("p#3").unwrap(), None);
    let issue = Issue {
        project: "p".to_owned(),
        number: 3,
        title: "a title".to_owned(),
    };
    store
        .adopt_issue(&issue, "triage", worker("triage-p-3"), 1)
        .unwrap();
    assert_eq!(store.issue("p#3").unwrap(), Some(issue));
    assert_eq!(store.issue("p#4").unwrap(), None);
    assert_eq!(store.issue("not an id").unwrap(), None);
    assert_eq!(store.issue("p#x").unwrap(), None);
}

fn a_layer_says_of_a_role_what_it_was_last_told(store: &impl Store) {
    assert_eq!(store.role_setting("global", "developer").unwrap(), None);
    let told = RoleSetting {
        section: Some("Build it.".to_owned()),
        kind: None,
        ..Default::default()
    };
    store
        .set_role_setting("global", "developer", &told)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "developer").unwrap(),
        Some(told)
    );
    let both = RoleSetting {
        section: None,
        kind: Some("codex".to_owned()),
        read_only: Some(true),
        ..Default::default()
    };
    store
        .set_role_setting("global", "developer", &both)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "developer").unwrap(),
        Some(both.clone()),
        "what it is told now replaces what it was told"
    );
    let ro_false = RoleSetting {
        read_only: Some(false),
        ..Default::default()
    };
    store
        .set_role_setting("global", "triage", &ro_false)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "triage").unwrap(),
        Some(ro_false)
    );
    store
        .set_role_setting("global", "triage", &RoleSetting::default())
        .unwrap();
    assert_eq!(store.role_setting("global", "triage").unwrap(), None);
    assert_eq!(
        store.role_setting("project/p", "developer").unwrap(),
        None,
        "each layer has its own"
    );
    assert_eq!(
        store.role_setting("global", "reviewer").unwrap(),
        None,
        "and each Role"
    );
    store
        .set_role_setting("project/p", "developer", &both)
        .unwrap();
    store
        .set_role_setting("global", "developer", &RoleSetting::default())
        .unwrap();
    assert_eq!(
        store.role_setting("global", "developer").unwrap(),
        None,
        "a layer told nothing says nothing"
    );
    assert_eq!(
        store.role_setting("project/p", "developer").unwrap(),
        Some(both)
    );
}

fn the_limits_of_a_role_are_told_with_it_or_alone(store: &impl Store) {
    // How long a Worker of the Role may be silent, may wait, and works on a failing Host are told with it, or alone.
    let limits = RoleSetting {
        silent_after: Some(10),
        wait: Some(90),
        fast_after: Some(3),
        slow_after: Some(9),
        ..RoleSetting::default()
    };
    store
        .set_role_setting("global", "reviewer", &limits)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "reviewer").unwrap(),
        Some(limits.clone())
    );
    // A threshold alone is kept as it is told, and the other limits are as they were not.
    let slow_alone = RoleSetting {
        slow_after: Some(20),
        ..RoleSetting::default()
    };
    store
        .set_role_setting("global", "merger", &slow_alone)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "merger").unwrap(),
        Some(slow_alone)
    );
    let with_a_section = RoleSetting {
        section: Some("Review.".to_owned()),
        ..limits.clone()
    };
    store
        .set_role_setting("global", "reviewer", &with_a_section)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "reviewer").unwrap(),
        Some(with_a_section)
    );
    let only_a_section = RoleSetting {
        section: Some("Review.".to_owned()),
        ..RoleSetting::default()
    };
    store
        .set_role_setting("global", "reviewer", &only_a_section)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "reviewer").unwrap(),
        Some(only_a_section),
        "what it is told now replaces what it was told, the limits too"
    );
    store
        .set_role_setting("global", "reviewer", &RoleSetting::default())
        .unwrap();
    assert_eq!(store.role_setting("global", "reviewer").unwrap(), None);
}

/// A Pipeline with an optional Step, a route that ends it and one that goes back.
fn docs() -> Pipeline {
    let step = |name: &str, role: &str, optional: bool, routes: &[(&str, Option<&str>)]| Step {
        name: StepName(name.to_owned()),
        role: role.to_owned(),
        optional,
        routes: routes
            .iter()
            .map(|(outcome, next)| {
                (
                    Outcome((*outcome).to_owned()),
                    next.map_or(Next::End, |target| Next::Step(StepName(target.to_owned()))),
                )
            })
            .collect(),
    };
    Pipeline::new(vec![
        step("write", "writer", false, &[("written", Some("polish"))]),
        step(
            "polish",
            "designer",
            true,
            &[("polished", Some("review")), ("not_run", Some("review"))],
        ),
        step(
            "review",
            "reviewer",
            false,
            &[("approved", None), ("changes", Some("write"))],
        ),
    ])
    .unwrap()
}

/// Where a Course stands, at a Step of `docs`.
fn at(step: &str) -> CourseState {
    CourseState::At(StepName(step.to_owned()))
}

/// Where a Course stands when a decision on a Step of `docs` is waited for.
fn deciding(step: &str) -> CourseState {
    CourseState::Deciding(StepName(step.to_owned()))
}

/// A Course of `docs` as the store keeps it: where it stands, one visit, and the Pipeline it follows.
fn row(state: CourseState) -> CourseRow {
    let visits = vec![(StepName("write".to_owned()), Outcome("written".to_owned()))];
    CourseRow::of("docs", &docs(), &Course::restore(state, visits))
}

fn a_layer_holds_pipelines_by_name(store: &impl Store) {
    let (dev, docs) = (jidoka_domain::pipeline::dev(), docs());
    assert_eq!(store.pipeline("global", "dev").unwrap(), None);
    assert_eq!(
        store.pipeline_names("global").unwrap(),
        Vec::<String>::new()
    );
    store.set_pipeline("global", "dev", Some(&dev)).unwrap();
    store.set_pipeline("global", "docs", Some(&docs)).unwrap();
    store.set_pipeline("project/p", "dev", Some(&docs)).unwrap();
    assert_eq!(store.pipeline("global", "dev").unwrap(), Some(dev.clone()));
    assert_eq!(
        store.pipeline("global", "docs").unwrap(),
        Some(docs.clone()),
        "its Steps in order, with what is optional and where each outcome leads, the end too"
    );
    assert_eq!(store.pipeline_names("global").unwrap(), ["dev", "docs"]);
    assert_eq!(
        store.pipeline_names("project/p").unwrap(),
        ["dev"],
        "each layer has its own"
    );
    store.set_pipeline("global", "dev", Some(&docs)).unwrap();
    assert_eq!(
        store.pipeline("global", "dev").unwrap(),
        Some(docs.clone()),
        "what is written now replaces what was, to the last Step"
    );
    store.set_pipeline("global", "dev", None).unwrap();
    assert_eq!(store.pipeline("global", "dev").unwrap(), None);
    assert_eq!(store.pipeline_names("global").unwrap(), ["docs"]);
    store.set_pipeline("global", "missing", None).unwrap();
    assert_eq!(store.pipeline("project/p", "dev").unwrap(), Some(docs));
}

fn the_projects_are_kept_with_their_sealed_tokens_and_a_key_is_rotated_all_together(
    store: &impl Registry,
) {
    let sealed = |key: &str, last_four: &str| Sealed {
        key: key.to_owned(),
        wrapped: vec![1, 2, 3],
        nonce: vec![4; 12],
        ciphertext: vec![5, 6],
        last_four: last_four.to_owned(),
    };
    let project = |id: &str, repo: &str, last_four: &str| ProjectRow {
        id: id.to_owned(),
        forge: "forgejo".to_owned(),
        url: "https://forge.example".to_owned(),
        repo: repo.to_owned(),
        close_on_completion: true,
        token_last_four: last_four.to_owned(),
    };
    assert_eq!(store.projects().unwrap(), []);
    store
        .set_project(
            &project("widgets", "acme/widgets", ""),
            Some(&sealed("k1", "WXYZ")),
        )
        .unwrap();
    store
        .set_project(&project("gadgets", "acme/gadgets", ""), None)
        .unwrap();
    // What is shown of a token is its last four characters, and a Project with none shows none.
    assert_eq!(
        store.projects().unwrap(),
        [
            project("gadgets", "acme/gadgets", ""),
            project("widgets", "acme/widgets", "WXYZ"),
        ]
    );
    assert_eq!(
        store.secret("project/widgets/token").unwrap(),
        Some(sealed("k1", "WXYZ"))
    );
    assert_eq!(store.secret("project/gadgets/token").unwrap(), None);

    // Without a token the one a Project had is kept; what else it says is replaced.
    let mut again = project("widgets", "acme/widgets", "");
    "gitea".clone_into(&mut again.forge);
    again.close_on_completion = false;
    store.set_project(&again, None).unwrap();
    let kept = store.projects().unwrap();
    assert_eq!(kept[1].forge, "gitea");
    assert!(!kept[1].close_on_completion);
    assert_eq!(kept[1].token_last_four, "WXYZ");
    // The repository of one Project is not another's.
    assert!(
        store
            .set_project(&project("clash", "acme/widgets", ""), None)
            .is_err()
    );
    assert_eq!(store.projects().unwrap().len(), 2);

    // A key is rotated for every secret that is under another key, all together, and what is under the current key is left.
    store
        .set_project(
            &project("gadgets", "acme/gadgets", ""),
            Some(&sealed("k2", "")),
        )
        .unwrap();
    let wrap_again = |name: &str, old: &Sealed| {
        Ok(Sealed {
            key: "k2".to_owned(),
            wrapped: name.as_bytes().to_vec(),
            ..old.clone()
        })
    };
    assert_eq!(store.rewrap_secrets("k2", &wrap_again).unwrap(), 1);
    let rotated = store.secret("project/widgets/token").unwrap().unwrap();
    assert_eq!(rotated.key, "k2");
    assert_eq!(rotated.wrapped, b"project/widgets/token");
    assert_eq!(rotated.ciphertext, vec![5, 6]);
    assert_eq!(store.rewrap_secrets("k2", &wrap_again).unwrap(), 0);
    // A secret that cannot be sealed again stops the rotation and changes none.
    store
        .set_project(&again, Some(&sealed("k1", "WXYZ")))
        .unwrap();
    store
        .set_project(
            &project("gadgets", "acme/gadgets", ""),
            Some(&sealed("k1", "")),
        )
        .unwrap();
    let failing = |name: &str, old: &Sealed| {
        if name.contains("widgets") {
            Err(SecretError::Unsealed)
        } else {
            wrap_again(name, old)
        }
    };
    store.rewrap_secrets("k2", &failing).unwrap_err();
    assert_eq!(
        store.secret("project/gadgets/token").unwrap().unwrap().key,
        "k1",
        "gadgets was sealed again first, and is as it was"
    );

    // A Project is forgotten with its token, once.
    assert!(store.remove_project("widgets").unwrap());
    assert_eq!(store.secret("project/widgets/token").unwrap(), None);
    assert!(!store.remove_project("widgets").unwrap());
    assert_eq!(store.projects().unwrap().len(), 1);
}

fn the_forges_to_sign_in_with_are_kept_with_their_sealed_secrets(store: &impl Registry) {
    let sealed = |last_four: &str| Sealed {
        key: "k1".to_owned(),
        wrapped: vec![1, 2, 3],
        nonce: vec![4; 12],
        ciphertext: vec![5, 6],
        last_four: last_four.to_owned(),
    };
    let forge = |name: &str, last_four: &str| ForgeRow {
        name: name.to_owned(),
        kind: "gitlab".to_owned(),
        url: "https://gitlab.example".to_owned(),
        api: None,
        client_id: "abc".to_owned(),
        issuer: Some("https://issuer.example".to_owned()),
        pkce: true,
        secret_last_four: last_four.to_owned(),
    };
    assert_eq!(store.sign_in_forges().unwrap(), []);
    store
        .set_sign_in_forge(&forge("work", ""), Some(&sealed("WXYZ")))
        .unwrap();
    let mut github = forge("gh", "");
    "github".clone_into(&mut github.kind);
    github.api = Some("https://api.github.com".to_owned());
    github.issuer = None;
    github.pkce = false;
    store.set_sign_in_forge(&github, None).unwrap();
    github.secret_last_four = String::new();
    assert_eq!(
        store.sign_in_forges().unwrap(),
        [github.clone(), forge("work", "WXYZ")]
    );
    assert_eq!(
        store.secret("forge/work/client_secret").unwrap(),
        Some(sealed("WXYZ"))
    );

    // Without a secret the one a Forge had is kept; what else it says is replaced.
    let mut again = forge("work", "");
    "def".clone_into(&mut again.client_id);
    store.set_sign_in_forge(&again, None).unwrap();
    let kept = store.sign_in_forges().unwrap();
    assert_eq!(kept[1].client_id, "def");
    assert_eq!(kept[1].secret_last_four, "WXYZ");

    // A Forge is forgotten with its secret, once.
    assert!(store.remove_sign_in_forge("work").unwrap());
    assert_eq!(store.secret("forge/work/client_secret").unwrap(), None);
    assert!(!store.remove_sign_in_forge("work").unwrap());
    assert_eq!(store.sign_in_forges().unwrap().len(), 1);
}

fn what_the_factory_is_set_to_do_is_the_default_until_it_is_set(store: &impl Registry) {
    assert_eq!(store.settings().unwrap(), Settings::default());
    assert_eq!(Settings::default().poll_secs, 60);
    store.set_settings(&Settings { poll_secs: 5 }).unwrap();
    assert_eq!(store.settings().unwrap().poll_secs, 5);
    store.set_settings(&Settings { poll_secs: 300 }).unwrap();
    assert_eq!(store.settings().unwrap().poll_secs, 300);
}

fn a_secret_is_kept_once_and_the_first_stays(store: &impl Registry) {
    let sealed = |key: &str| Sealed {
        key: key.to_owned(),
        wrapped: vec![1],
        nonce: vec![2; 12],
        ciphertext: vec![3],
        last_four: String::new(),
    };
    assert!(store.keep_secret("factory/key", &sealed("k1")).unwrap());
    assert!(!store.keep_secret("factory/key", &sealed("k2")).unwrap());
    assert_eq!(store.secret("factory/key").unwrap(), Some(sealed("k1")));
}

fn agent() -> Sender {
    Sender::Agent {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    }
}

fn messages_are_delivered_to_an_inbox_and_read_in_order(store: &(impl Store + Messages)) {
    let request = store
        .send_request("p", Sender::Machine, "run the UI review?", 10)
        .unwrap();
    let handoff = store
        .send_handoff("p", "is the UI acceptable?", 11)
        .unwrap();
    let notice = store.send_notice("p", "dropped the duplicate", 12).unwrap();
    let other = store
        .send_request("q", Sender::Machine, "another Project's", 13)
        .unwrap();
    assert_eq!(
        [request, handoff, notice, other],
        [MessageId(1), MessageId(2), MessageId(3), MessageId(4)]
    );

    let message = store.message(request).unwrap().unwrap();
    assert_eq!(
        (
            message.kind,
            message.project.as_deref().unwrap(),
            &message.inbox
        ),
        (Kind::DecisionRequest, "p", &Inbox::Coordinator)
    );
    assert_eq!(message.state, State::Open);
    assert_eq!(store.message(MessageId(9)).unwrap(), None);

    let ids = |found: Vec<(MessageId, jidoka_factory_store::Message)>| -> Vec<u64> {
        found.into_iter().map(|(id, _)| id.0).collect()
    };
    assert_eq!(
        ids(store
            .inbox(Some("p"), &Inbox::Coordinator, false, MessageId(0), 10)
            .unwrap()),
        [1]
    );
    assert_eq!(
        ids(store
            .inbox(Some("p"), &Inbox::Human, false, MessageId(0), 10)
            .unwrap()),
        [2, 3]
    );
    assert_eq!(
        ids(store
            .inbox(Some("p"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap()),
        [2],
        "a Notice awaits no reply"
    );
    assert_eq!(
        ids(store
            .inbox(Some("p"), &Inbox::Human, false, MessageId(2), 10)
            .unwrap()),
        [3]
    );
    assert_eq!(
        ids(store
            .inbox(Some("p"), &Inbox::Human, false, MessageId(0), 1)
            .unwrap()),
        [2]
    );
    assert_eq!(
        ids(store
            .inbox(Some("q"), &Inbox::Coordinator, false, MessageId(0), 10)
            .unwrap()),
        [4]
    );
    assert_eq!(
        ids(store
            .inbox(
                Some("p"),
                &Inbox::Agent {
                    issue: "p#1".to_owned(),
                    role: "developer".to_owned()
                },
                false,
                MessageId(0),
                10
            )
            .unwrap()),
        Vec::<u64>::new()
    );
    assert_eq!(
        kinds(store),
        [
            "message_sent",
            "message_sent",
            "message_sent",
            "message_sent"
        ]
    );
}

fn the_first_reply_closes_a_message_and_an_escalation_goes_with_its_request(
    store: &(impl Store + Messages),
) {
    let asked = store
        .send_request("p", agent(), "which of the two?", 10)
        .unwrap();
    let escalation = store.escalate(asked, "needs a person", 11).unwrap();
    assert_eq!(
        store.message(escalation).unwrap().unwrap().refers,
        Some(asked)
    );
    assert!(matches!(
        store.escalate(asked, "again", 12),
        Err(Error::Message(MessageRefusal::AlreadyEscalated))
    ));
    assert!(matches!(
        store.reply(asked, Replier::Coordinator, None, "after all", 13),
        Err(Error::Message(MessageRefusal::NotYours))
    ));
    let settled = kinds(store).len();

    // A person's reply to the Escalation answers the Agent's request and delivers the answer to its Inbox.
    let replied = store
        .reply(
            escalation,
            Replier::Person,
            Some(jidoka_auth::UserId(7)),
            "the first",
            14,
        )
        .unwrap();
    assert_eq!(replied.closed, [escalation, asked]);
    let delivered = replied.delivered.unwrap();
    for id in [asked, escalation] {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            State::Closed(Some((Replier::Person, "the first".to_owned())))
        );
    }
    let reply = store.message(delivered).unwrap().unwrap();
    assert_eq!(
        (reply.kind, reply.refers, reply.body.as_str()),
        (Kind::Reply, Some(asked), "the first")
    );
    let inbox = store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].0, delivered);
    assert_eq!(kinds(store)[settled..], ["message_replied"]);
    // The Event says which User replied.
    let event = store.events(0, 1000).unwrap().pop().unwrap();
    assert!(event.body.contains("\"user\":7"), "{}", event.body);

    // The first reply closes it: a second is refused and writes nothing.
    assert!(matches!(
        store.reply(asked, Replier::Person, None, "no", 15),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    assert!(matches!(
        store.reply(MessageId(99), Replier::Person, None, "no", 16),
        Err(Error::Message(MessageRefusal::NoSuchMessage))
    ));
    assert_eq!(kinds(store).len(), settled + 1);

    // The Coordinator answers a request it did not escalate, and a machine's request has no Agent to deliver to.
    let machine = store
        .send_request("p", Sender::Machine, "run it?", 17)
        .unwrap();
    let replied = store
        .reply(machine, Replier::Coordinator, None, "run", 18)
        .unwrap();
    assert_eq!((replied.closed, replied.delivered), (vec![machine], None));
    follow_ups_and_head_bound_handoffs_persist(store);
}

fn follow_ups_and_head_bound_handoffs_persist(store: &(impl Store + Messages)) {
    // Follow-up replies steer open Handoffs and Escalations without closing; head-bound Handoffs enforce head SHA.
    let head_handoff = store
        .send_handoff_for_head("p", "abc1234", "Ready to merge?", 19)
        .unwrap();
    assert_eq!(
        store.message_extras(head_handoff).unwrap().head.as_deref(),
        Some("abc1234")
    );
    store
        .follow_up(head_handoff, None, "Please double-check migrations", 20)
        .unwrap();
    assert_eq!(
        store.message_extras(head_handoff).unwrap().follow_ups,
        vec!["Please double-check migrations"]
    );
    assert!(matches!(
        store.message(head_handoff).unwrap().unwrap().state,
        jidoka_factory_store::State::Open
    ));
    // Non-follow-upable request is refused; its Escalation accepts follow-ups without closing.
    let req2 = store
        .send_request("p", Sender::Machine, "check?", 21)
        .unwrap();
    assert!(matches!(
        store.follow_up(req2, None, "steer", 22),
        Err(Error::Message(MessageRefusal::NotFollowUpable))
    ));
    let esc2 = store.escalate(req2, "escalated", 22).unwrap();
    store.follow_up(esc2, None, "clarify scope", 22).unwrap();
    assert_eq!(
        store.message_extras(esc2).unwrap().follow_ups,
        vec!["clarify scope"]
    );
    // Stale or missing head SHA is refused with StaleHead; matching head SHA closes the Handoff.
    assert!(matches!(
        store.reply_for_head(
            head_handoff,
            Replier::Person,
            None,
            Some("def5678"),
            "ok",
            23
        ),
        Err(Error::Message(MessageRefusal::StaleHead))
    ));
    let approval_id = store
        .record_checks_awaiting_approval(
            "p",
            "abc1234",
            &["external-ci".to_owned()],
            "Approve external-ci",
            24,
        )
        .unwrap();
    assert_eq!(
        store.message_extras(approval_id).unwrap().head.as_deref(),
        Some("abc1234")
    );
    assert!(
        store
            .events(0, 200)
            .unwrap()
            .iter()
            .any(|e| e.kind == "checks_awaiting_approval" && e.body.contains("external-ci"))
    );
    assert!(matches!(
        store.reply_for_head(head_handoff, Replier::Person, None, None, "ok", 24),
        Err(Error::Message(MessageRefusal::StaleHead))
    ));
    let closed = store
        .reply_for_head(
            head_handoff,
            Replier::Person,
            None,
            Some("abc1234"),
            "approved",
            25,
        )
        .unwrap();
    assert_eq!(closed.closed, vec![head_handoff]);
    assert!(matches!(
        store.follow_up(head_handoff, None, "late", 26),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
}

fn a_failure_is_one_record_whose_alerts_hide_when_it_is_resolved(
    store: &(impl Store + Messages + Failures),
) {
    let host = Subject {
        thing: Thing::Host,
        name: "h1".to_owned(),
        outpost: Some("o1".to_owned()),
        seen_by: None,
    };
    let projects = ["a".to_owned(), "b".to_owned()];
    let first = store
        .report_failure("disk_full", &host, &projects, "h1 is out of disk", 10)
        .unwrap();
    assert_eq!((first.id, first.opened), (FailureId(1), true));
    // More Events join it, and send nothing more.
    let again = store
        .report_failure("disk_full", &host, &projects, "still", 11)
        .unwrap();
    assert_eq!((again.id, again.opened), (FailureId(1), false));
    assert_eq!(store.failure(FailureId(1)).unwrap().unwrap().events, 2);
    assert_eq!(store.failure(FailureId(9)).unwrap(), None);

    let alerts = |inbox: &Inbox, project: Option<&str>| -> Vec<u64> {
        store
            .inbox(project, inbox, false, MessageId(0), 10)
            .unwrap()
            .into_iter()
            .map(|(id, message)| {
                assert_eq!(message.kind, Kind::Alert);
                assert_eq!(
                    message.state,
                    State::Closed(None),
                    "an Alert awaits no reply"
                );
                id.0
            })
            .collect()
    };
    assert_eq!(alerts(&Inbox::Outpost("o1".to_owned()), None), [1]);
    assert_eq!(alerts(&Inbox::Coordinator, Some("a")), [2]);
    assert_eq!(alerts(&Inbox::Coordinator, Some("b")), [3]);
    assert_eq!(
        alerts(&Inbox::Human, Some("a")),
        Vec::<u64>::new(),
        "a Host's Failure only informs the Coordinators"
    );
    assert_eq!(kinds(store), ["failure_reported", "failure_reported"]);

    // Another Failure of another kind on the same subject is another record, with Alerts of its own.
    let other = store
        .report_failure("network_lost", &host, &projects, "no network", 12)
        .unwrap();
    assert_eq!((other.id, other.opened), (FailureId(2), true));
    assert_eq!(alerts(&Inbox::Outpost("o1".to_owned()), None), [1, 4]);

    // A Host is resolved by the cause clearing, and its Alerts hide, read or not; the other Failure's stay.
    assert!(matches!(
        store.resolve_failure(FailureId(1), Resolution::Closed, 13),
        Err(Error::Failure(FailureRefusal::OnlyCleared))
    ));
    let settled = kinds(store).len();
    store
        .resolve_failure(FailureId(1), Resolution::Cleared, 14)
        .unwrap();
    assert_eq!(
        store.failure(FailureId(1)).unwrap().unwrap().standing,
        Standing::Resolved(Resolution::Cleared)
    );
    assert_eq!(alerts(&Inbox::Outpost("o1".to_owned()), None), [4]);
    assert_eq!(alerts(&Inbox::Coordinator, Some("a")), [5]);
    assert_eq!(kinds(store)[settled..], ["failure_resolved"]);
    assert!(matches!(
        store.resolve_failure(FailureId(1), Resolution::Cleared, 15),
        Err(Error::Failure(FailureRefusal::NotOpen))
    ));
    assert!(matches!(
        store.resolve_failure(FailureId(9), Resolution::Cleared, 15),
        Err(Error::Failure(FailureRefusal::NoSuchFailure))
    ));
    assert_eq!(
        kinds(store).len(),
        settled + 1,
        "a refused change writes nothing"
    );

    // A later Event of the first kind starts another Failure.
    let later = store
        .report_failure("disk_full", &host, &projects, "again", 16)
        .unwrap();
    assert_eq!((later.id, later.opened), (FailureId(3), true));
    let open: Vec<u64> = store
        .failures(None, true, FailureId(0), 10)
        .unwrap()
        .into_iter()
        .map(|(id, _)| id.0)
        .collect();
    assert_eq!(open, [2, 3]);
    assert_eq!(
        store.failures(None, false, FailureId(1), 1).unwrap().len(),
        1
    );
    assert_eq!(
        store.failures(None, false, FailureId(0), 10).unwrap().len(),
        3
    );
}

fn hosts_of_one_name_on_two_outposts_are_two_failures(store: &(impl Store + Messages + Failures)) {
    let host = |outpost: &str| Subject {
        thing: Thing::Host,
        name: "h1".to_owned(),
        outpost: Some(outpost.to_owned()),
        seen_by: None,
    };
    let first = store
        .report_failure("disk_full", &host("o1"), &[], "o1's h1", 10)
        .unwrap();
    let second = store
        .report_failure("disk_full", &host("o2"), &[], "o2's h1", 11)
        .unwrap();
    assert_eq!((first.id, first.opened), (FailureId(1), true));
    assert_eq!((second.id, second.opened), (FailureId(2), true));
    for outpost in ["o1", "o2"] {
        let told = store
            .inbox(
                None,
                &Inbox::Outpost(outpost.to_owned()),
                false,
                MessageId(0),
                10,
            )
            .unwrap();
        assert_eq!(told.len(), 1, "{outpost} is told of its own Host");
    }
    store
        .resolve_failure(FailureId(2), Resolution::Cleared, 12)
        .unwrap();
    assert_eq!(
        store.failure(FailureId(1)).unwrap().unwrap().standing,
        Standing::Open
    );
}

fn the_directory_is_kept_whole(store: &(impl Store + People)) {
    use jidoka_auth::{Access, Account, ProjectId, UserId};

    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let account = |id: &str, username: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: username.to_owned(),
    };
    assert_eq!(store.directory(&admins).unwrap().users(), []);

    let change =
        |what: &str,
         at: i64,
         change: &mut dyn FnMut(&mut Directory) -> Result<(), AccessRefusal>| {
            store.change_directory(&admins, at, what, change).unwrap();
        };
    let widgets = ProjectId("widgets".to_owned());
    change("the admin signed in", 10, &mut |directory| {
        directory.forge_sign_in(&account("1", "root"), 10).map(drop)
    });
    change("an invitation", 11, &mut |directory| {
        directory.invite(UserId(1), "gitlab", "bob", 1_000)?;
        directory.invite(UserId(1), "gitlab", "eve", 2_000)
    });
    change("bob signed in", 12, &mut |directory| {
        directory.forge_sign_in(&account("2", "bob"), 12).map(drop)
    });
    change("passkeys, a Project and an Outpost", 13, &mut |directory| {
        directory.register_passkey(UserId(1), b"\x00key\xff")?;
        directory.register_passkey(UserId(2), b"bobs")?;
        directory.adopt(UserId(2), &widgets)?;
        directory.grant(UserId(2), &widgets, UserId(1), Access::Write)?;
        let gadgets = ProjectId("gadgets".to_owned());
        directory.adopt(UserId(2), &gadgets)?;
        directory.grant(UserId(2), &gadgets, UserId(1), Access::Read)?;
        directory.register_outpost(UserId(2), "o1")
    });

    // It is read back whole: the Users and their passkeys, what is outstanding, what was claimed, the grants, the registrations.
    let read = store.directory(&admins).unwrap();
    let users = read.users();
    assert_eq!(users.len(), 2);
    assert!(users[0].factory_admin && !users[1].factory_admin);
    assert_eq!(users[0].account, account("1", "root"));
    assert!(users[0].passkeys.iter().any(|key| key == b"\x00key\xff"));
    assert_eq!(
        read.invitations(),
        [("gitlab".to_owned(), "eve".to_owned(), 2_000)]
    );
    assert!(
        read.claimed()
            .contains(&("gitlab".to_owned(), "root".to_owned()))
    );
    assert_eq!(read.access(UserId(1), &widgets), Some(Access::Write));
    assert_eq!(read.access(UserId(2), &widgets), Some(Access::Admin));
    assert!(read.accepts("o1") && read.routes("o1", &widgets));
    // A Factory admin is one while the configuration names them: read without the entry, they are not, and what was kept is not lost.
    let without = store.directory(&[]).unwrap();
    assert!(read.is_factory_admin(UserId(1)) && !without.is_factory_admin(UserId(1)));
    assert_eq!(without.snapshot(), read.snapshot());
    // What the directory knows without the configuration is the same as with it.
    assert_eq!(
        store.directory(&admins).unwrap().snapshot(),
        read.snapshot()
    );
}

fn a_course_that_reaches_an_optional_step_asks_and_the_decision_moves_the_course_with_the_reply(
    store: &(impl Store + Messages),
) {
    use jidoka_factory_store::Decision;

    let step = |state: CourseState, decision: bool| Advance {
        issue: "p#1".to_owned(),
        course: row(state),
        next: None,
        close: false,
        decision: decision.then(|| Decision {
            project: "p".to_owned(),
            step: "look".to_owned(),
            body: "Does it run?".to_owned(),
        }),
    };
    // The request is written with the Course, in one transaction, and is the Factory's own: nothing is delivered for its answer.
    store
        .advance("o1", 1, Some(&step(deciding("polish"), true)), 10)
        .unwrap();
    let asked = store
        .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
        .unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1.body, "Does it run?");
    assert_eq!(
        asked[0].1.from,
        Some(Sender::Step {
            issue: "p#1".to_owned(),
            step: "look".to_owned()
        })
    );
    assert_eq!(
        store.course("p#1").unwrap().unwrap().state,
        deciding("polish")
    );
    let id = asked[0].0;

    // A reply the rules refuse (a person, before it was passed to them) changes neither the Message nor the Course.
    assert!(matches!(
        store.decide(
            id,
            &step(at("polish"), false),
            Replier::Person,
            None,
            "run",
            11
        ),
        Err(Error::Message(MessageRefusal::NotYours))
    ));
    assert_eq!(
        store.course("p#1").unwrap().unwrap().state,
        deciding("polish")
    );
    assert_eq!(
        store
            .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
            .unwrap()
            .len(),
        1
    );

    // The Coordinator's decision closes the request and writes the Course together, with one Event of each.
    let before = store.events(0, 1000).unwrap().len();
    let replied = store
        .decide(
            id,
            &step(at("polish"), false),
            Replier::Coordinator,
            None,
            "run",
            12,
        )
        .unwrap();
    assert_eq!(replied.closed, [id]);
    assert_eq!(replied.delivered, None);
    assert_eq!(store.course("p#1").unwrap().unwrap().state, at("polish"));
    assert_eq!(
        store
            .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
            .unwrap(),
        []
    );
    let kinds: Vec<String> = store
        .events(0, 1000)
        .unwrap()
        .into_iter()
        .skip(before)
        .map(|event| event.kind)
        .collect();
    assert_eq!(kinds, ["message_replied", "course_advanced"]);
    assert!(matches!(
        store.decide(
            id,
            &step(at("review"), false),
            Replier::Coordinator,
            None,
            "run",
            13
        ),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    assert_eq!(store.course("p#1").unwrap().unwrap().state, at("polish"));
}

fn what_was_heard_of_the_current_workers_only_moves_forward(store: &impl Store) {
    let key = |issue: &str, role: &str| Key {
        issue: issue.to_owned(),
        role: role.to_owned(),
    };
    assert_eq!(store.current_workers().unwrap(), []);
    store
        .place(&key("p#1", "developer"), worker("w1"), 1)
        .unwrap();
    store
        .place(&key("p#1", "planner"), worker("w2"), 2)
        .unwrap();
    store
        .place(&key("p#2", "developer"), worker("w3"), 3)
        .unwrap();

    // Nothing is known of a Worker until it is heard, and the Workers are in the order of issue and Role.
    let current = store.current_workers().unwrap();
    let named: Vec<_> = current
        .iter()
        .map(|current| current.worker.0.as_str())
        .collect();
    assert_eq!(named, ["w1", "w2", "w3"]);
    assert!(
        current
            .iter()
            .all(|current| current.heard.is_none() && current.waiting_until.is_none())
    );

    // What is noted is the later of what was and what is: an old Event read late does not take a Worker back.
    store.hear(&worker("w1"), 100, None).unwrap();
    store.hear(&worker("w1"), 50, None).unwrap();
    store.hear(&worker("w1"), 120, Some(500)).unwrap();
    store.hear(&worker("w1"), 130, None).unwrap();
    store.hear(&worker("w1"), 140, Some(300)).unwrap();
    let w1 = store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|current| current.worker == worker("w1"))
        .unwrap();
    assert_eq!((w1.heard, w1.waiting_until), (Some(140), Some(500)));
    assert_eq!(w1.key, key("p#1", "developer"));

    // unwait clears waiting_until while advancing heard.
    store.unwait(&worker("w1"), 160).unwrap();
    let w1_unwaited = store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|current| current.worker == worker("w1"))
        .unwrap();
    assert_eq!(
        (w1_unwaited.heard, w1_unwaited.waiting_until),
        (Some(160), None)
    );

    // A Worker that another replaced, or that was closed, is not current; one the Factory never placed is not made one by being heard.
    store.hear(&worker("nobody"), 9, None).unwrap();
    store
        .supersede(&key("p#1", "developer"), worker("w1-again"), 200)
        .unwrap();
    let after: Vec<_> = store
        .current_workers()
        .unwrap()
        .into_iter()
        .map(|current| current.worker.0)
        .collect();
    assert_eq!(after, ["w1-again", "w2", "w3"]);
}

fn a_change_is_recorded_as_an_event_of_its_kind(store: &impl Store) {
    let before = store.events(0, 1000).unwrap().len();
    store
        .record_change("config_changed", r#"{"what":"role"}"#, 77)
        .unwrap();
    let events = store.events(0, 1000).unwrap();
    assert_eq!(events.len(), before + 1);
    let last = events.last().unwrap();
    assert_eq!(
        (last.kind.as_str(), last.body.as_str(), last.at),
        ("config_changed", r#"{"what":"role"}"#, 77)
    );
}

fn an_outposts_last_call_only_moves_forward(store: &impl Store) {
    use jidoka_factory_store::Contact;

    assert_eq!(store.outpost_contact("o1").unwrap(), None);
    store.touch_outpost("o1", 100, 50).unwrap();
    store.touch_outpost("o1", 90, 50).unwrap();
    store.touch_outpost("o2", 500, 50).unwrap();
    assert_eq!(
        store.outpost_contact("o1").unwrap(),
        Some(Contact {
            at: 100,
            since: 100
        })
    );
    // Calls within the gap of each other are one run; one after a longer silence begins another.
    store.touch_outpost("o1", 140, 50).unwrap();
    store.touch_outpost("o1", 190, 50).unwrap();
    assert_eq!(
        store.outpost_contact("o1").unwrap(),
        Some(Contact {
            at: 190,
            since: 100
        })
    );
    store.touch_outpost("o1", 300, 50).unwrap();
    assert_eq!(
        store.outpost_contact("o1").unwrap(),
        Some(Contact {
            at: 300,
            since: 300
        })
    );
    assert_eq!(
        store.outpost_contact("o2").unwrap(),
        Some(Contact {
            at: 500,
            since: 500
        })
    );
}

fn a_passkey_is_registered_with_its_record_and_the_record_goes_with_it(
    store: &(impl Store + People),
) {
    use jidoka_auth::{Account, UserId};

    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    store
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", 1_000)?;
            directory.forge_sign_in(&account("2", "bob"), 1).map(drop)
        })
        .unwrap();
    assert_eq!(store.passkey_records(UserId(1)).unwrap(), []);

    // The credential and its record are kept together, and the record is read by the User who has the credential.
    store
        .register_passkey(&admins, 2, UserId(1), b"one", "record one")
        .unwrap();
    store
        .register_passkey(&admins, 3, UserId(1), b"two", "record two")
        .unwrap();
    store
        .register_passkey(&admins, 4, UserId(2), b"bobs", "record bobs")
        .unwrap();
    assert_eq!(
        store.passkey_records(UserId(1)).unwrap(),
        [
            (b"one".to_vec(), "record one".to_owned()),
            (b"two".to_vec(), "record two".to_owned())
        ]
    );
    assert_eq!(store.passkey_records(UserId(2)).unwrap().len(), 1);
    assert_eq!(store.passkey_records(UserId(9)).unwrap(), []);
    let events = store.events(0, 100).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "access_changed")
            .count(),
        4
    );

    // A credential another User has is refused, and nothing of it is kept: not the credential, not the record.
    assert!(matches!(
        store.register_passkey(&admins, 5, UserId(2), b"one", "stolen"),
        Err(Error::Access(AccessRefusal::PasskeyTaken))
    ));
    assert_eq!(store.passkey_records(UserId(1)).unwrap()[0].1, "record one");
    assert_eq!(store.passkey_records(UserId(2)).unwrap().len(), 1);
    assert_eq!(store.events(0, 100).unwrap().len(), events.len());
    // A User who is not one has no passkey, and no record is left of the attempt.
    assert!(matches!(
        store.register_passkey(&admins, 6, UserId(9), b"ghost", "ghost"),
        Err(Error::Access(AccessRefusal::NoSuchUser))
    ));

    // A sign-in changes a record; what is not a credential changes nothing.
    store
        .update_passkey_record(b"one", "record one, later")
        .unwrap();
    store.update_passkey_record(b"nobody", "nothing").unwrap();
    assert_eq!(
        store.passkey_records(UserId(1)).unwrap()[0].1,
        "record one, later"
    );
    assert_eq!(store.passkey_records(UserId(1)).unwrap().len(), 2);

    // Registered again, a credential has the record it was last given.
    store
        .register_passkey(&admins, 7, UserId(1), b"one", "record one, again")
        .unwrap();
    assert_eq!(
        store.passkey_records(UserId(1)).unwrap()[0].1,
        "record one, again"
    );

    // The record goes with the credential: dropped passkeys leave none, and a record is not read for a credential the directory lost.
    store
        .change_directory(&admins, 8, "dropped", &mut |directory| {
            directory.drop_passkeys(UserId(1), UserId(2)).map(drop)
        })
        .unwrap();
    assert_eq!(store.passkey_records(UserId(2)).unwrap(), []);
    assert_eq!(store.passkey_records(UserId(1)).unwrap().len(), 2);
    store
        .register_passkey(&admins, 9, UserId(2), b"bobs", "a new record")
        .unwrap();
    assert_eq!(
        store.passkey_records(UserId(2)).unwrap(),
        [(b"bobs".to_vec(), "a new record".to_owned())]
    );
}

fn the_rules_hold_on_a_directory_that_was_kept_and_a_refused_change_keeps_nothing(
    store: &(impl Store + People),
) {
    use jidoka_auth::{Access, Account, ProjectId, UserId};

    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let account = |id: &str, username: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: username.to_owned(),
    };
    let widgets = ProjectId("widgets".to_owned());
    store
        .change_directory(&admins, 10, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 10)?;
            directory.invite(root, "gitlab", "bob", 1_000)?;
            directory.invite(root, "gitlab", "eve", 2_000)?;
            let bob = directory.forge_sign_in(&account("2", "bob"), 12)?;
            directory.register_passkey(root, b"key")?;
            directory.adopt(bob, &widgets)
        })
        .unwrap();
    // The rules still hold on what was kept: the Forge sign-in is closed to a User with a passkey, an invitation is used up once, a name that
    // was claimed is not claimed again.
    let sign_in = |at: i64, id: &str, name: &str| {
        let mut outcome = None;
        let kept = store.change_directory(&admins, at, "sign-in", &mut |directory| {
            outcome = Some(directory.forge_sign_in(&account(id, name), at));
            outcome.unwrap().map(drop)
        });
        (kept.is_ok(), outcome.unwrap())
    };
    assert_eq!(
        sign_in(20, "1", "root").1,
        Err(AccessRefusal::ForgeSignInClosed)
    );
    assert_eq!(
        sign_in(21, "9", "mallory").1,
        Err(AccessRefusal::NotInvited)
    );
    assert_eq!(
        sign_in(22, "9", "root").1,
        Err(AccessRefusal::NotInvited),
        "the configured name is bound to its first account"
    );
    assert!(
        sign_in(23, "3", "eve").0,
        "an invitation is kept until used"
    );

    // A refused change keeps nothing and writes no Event, and one that fails half way undoes the half.
    let events = kinds(store).len();
    let before = store.directory(&admins).unwrap().snapshot();
    let refused = store.change_directory(&admins, 30, "a grant by a non-admin", &mut |directory| {
        directory.grant(UserId(3), &widgets, UserId(3), Access::Admin)
    });
    assert!(matches!(
        refused,
        Err(Error::Access(AccessRefusal::NotProjectAdmin))
    ));
    let half = store.change_directory(&admins, 31, "half", &mut |directory| {
        directory.grant(UserId(2), &widgets, UserId(3), Access::Read)?;
        directory.grant(UserId(3), &widgets, UserId(3), Access::Admin)
    });
    assert!(matches!(
        half,
        Err(Error::Access(AccessRefusal::NotProjectAdmin))
    ));
    assert_eq!(store.directory(&admins).unwrap().snapshot(), before);
    assert_eq!(kinds(store).len(), events);
    assert!(kinds(store).iter().all(|kind| kind == "access_changed"));
}

fn a_project_reads_the_failures_it_was_told_of(store: &(impl Store + Messages + Failures)) {
    let subject = |name: &str| Subject {
        thing: Thing::Worker,
        name: name.to_owned(),
        outpost: None,
        seen_by: None,
    };
    let first = store
        .report_failure("crash", &subject("w1"), &["a".to_owned()], "w1", 10)
        .unwrap();
    store
        .report_failure(
            "crash",
            &subject("w2"),
            &["a".to_owned(), "b".to_owned()],
            "w2",
            11,
        )
        .unwrap();
    store
        .report_failure("crash", &subject("w3"), &["b".to_owned()], "w3", 12)
        .unwrap();
    store
        .resolve_failure(first.id, Resolution::Closed, 13)
        .unwrap();
    // What a Project was told of: the Failures that have an Alert in its Inboxes, hidden or not.
    let told = |project: &str, open_only: bool, after: u64| -> Vec<u64> {
        store
            .project_failures(project, open_only, FailureId(after), 10)
            .unwrap()
            .into_iter()
            .map(|(id, _)| id.0)
            .collect()
    };
    assert_eq!(told("a", false, 0), [1, 2]);
    assert_eq!(told("a", true, 0), [2]);
    assert_eq!(told("a", false, 1), [2]);
    assert_eq!(told("b", true, 0), [2, 3]);
    assert_eq!(told("nowhere", false, 0), Vec::<u64>::new());
}

fn sign_ins_are_made_used_ended_and_end_with_the_passkeys(store: &(impl Store + People + SignIns)) {
    use jidoka_auth::{Account, Lifetime, Method, SignInId, SignInRefusal, UserId};

    let life = Lifetime {
        idle: 10,
        absolute: 25,
    };
    let id = |name: &str| SignInId(name.to_owned());
    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    store
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", 1_000)?;
            let bob = directory.forge_sign_in(&account("2", "bob"), 1)?;
            directory.register_passkey(root, b"root-key")?;
            directory.register_passkey(bob, b"bob-key")
        })
        .unwrap();

    store
        .sign_in(&id("a"), UserId(1), Method::Forge, 100)
        .unwrap();
    store
        .sign_in(&id("b"), UserId(1), Method::Passkey, 101)
        .unwrap();
    store
        .sign_in(&id("c"), UserId(2), Method::Passkey, 102)
        .unwrap();
    assert!(matches!(
        store.sign_in(&id("a"), UserId(2), Method::Forge, 103),
        Err(Error::SignIn(SignInRefusal::NameTaken))
    ));
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 2);

    // Used, a sign-in goes on; unused past its idle time, it is gone, and a name once gone is no one's.
    assert_eq!(
        store.look_up_sign_in(&id("a"), 105, life).unwrap(),
        Some(UserId(1))
    );
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap()[0].1.last_seen, 105);
    assert_eq!(
        store.look_up_sign_in(&id("a"), 114, life).unwrap(),
        Some(UserId(1))
    );
    assert_eq!(store.look_up_sign_in(&id("b"), 112, life).unwrap(), None);
    assert_eq!(store.look_up_sign_in(&id("b"), 113, life).unwrap(), None);
    assert_eq!(
        store.look_up_sign_in(&id("nobody"), 113, life).unwrap(),
        None
    );
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 1);

    // The person ends one: once, with an Event.
    assert!(store.sign_out(&id("a"), 120).unwrap());
    assert!(!store.sign_out(&id("a"), 121).unwrap());
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 0);
    let events = store.events(0, 100).unwrap();
    let count = |kind: &str| events.iter().filter(|event| event.kind == kind).count();
    assert_eq!((count("signed_in"), count("signed_out")), (3, 1));
    assert!(
        events
            .iter()
            .all(|event| !event.body.contains("\"a\"") && !event.body.contains("\"c\"")),
        "no Event holds the name of a cookie"
    );

    // What is no longer alive is swept, whatever was not used since.
    store
        .sign_in(&id("d"), UserId(1), Method::Forge, 200)
        .unwrap();
    assert_eq!(
        store.sweep_sign_ins(205, life).unwrap(),
        1,
        "only the old one of Bob's"
    );
    assert_eq!(store.sign_ins_of(UserId(2)).unwrap().len(), 0);
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 1);

    // Dropping the passkeys of a User ends every sign-in of theirs in the change that drops them, and no one else's.
    store
        .sign_in(&id("e"), UserId(2), Method::Passkey, 210)
        .unwrap();
    store
        .sign_in(&id("f"), UserId(2), Method::Forge, 211)
        .unwrap();
    store
        .change_directory(&admins, 212, "dropped", &mut |directory| {
            directory.drop_passkeys(UserId(1), UserId(2)).map(drop)
        })
        .unwrap();
    assert_eq!(store.sign_ins_of(UserId(2)).unwrap().len(), 0);
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 1);
    let last = store.events(0, 100).unwrap().pop().unwrap();
    assert_eq!(last.kind, "access_changed");
    assert!(last.body.contains("\"ended_sign_ins\":2"), "{}", last.body);
    // A change that drops no passkey ends none.
    store
        .change_directory(&admins, 213, "another", &mut |directory| {
            directory.register_passkey(UserId(1), b"another-key")
        })
        .unwrap();
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 1);
}

fn what_a_first_request_kept_is_taken_once_before_it_ends(store: &(impl Store + Pendings)) {
    use jidoka_auth::{Pending, PendingId, PendingRefusal};

    let id = |name: &str| PendingId(name.to_owned());
    let pending = |kind: &str, payload: &str, expires: i64| Pending {
        kind: kind.to_owned(),
        payload: payload.to_owned(),
        expires,
    };
    store
        .keep_pending(&id("a"), &pending("forge-sign-in", "state-a", 100))
        .unwrap();
    store
        .keep_pending(&id("b"), &pending("passkey", "challenge-b", 100))
        .unwrap();
    store
        .keep_pending(&id("c"), &pending("forge-sign-in", "state-c", 50))
        .unwrap();
    assert!(matches!(
        store.keep_pending(&id("a"), &pending("forge-sign-in", "other", 100)),
        Err(Error::Pending(PendingRefusal::NameTaken))
    ));

    // The right kind is served once; another kind is not served and not used up; one that has ended is not served, and is gone.
    assert_eq!(store.take_pending(&id("a"), "passkey", 10).unwrap(), None);
    assert_eq!(
        store
            .take_pending(&id("a"), "forge-sign-in", 10)
            .unwrap()
            .as_deref(),
        Some("state-a")
    );
    assert_eq!(
        store.take_pending(&id("a"), "forge-sign-in", 11).unwrap(),
        None
    );
    assert_eq!(
        store
            .take_pending(&id("nobody"), "forge-sign-in", 11)
            .unwrap(),
        None
    );
    assert_eq!(
        store.take_pending(&id("c"), "forge-sign-in", 50).unwrap(),
        None
    );
    assert_eq!(
        store.take_pending(&id("c"), "forge-sign-in", 51).unwrap(),
        None
    );
    assert_eq!(
        store
            .take_pending(&id("b"), "passkey", 60)
            .unwrap()
            .as_deref(),
        Some("challenge-b")
    );

    // Sweeping removes what has ended and nothing else.
    store
        .keep_pending(&id("d"), &pending("passkey", "d", 70))
        .unwrap();
    store
        .keep_pending(&id("e"), &pending("passkey", "e", 90))
        .unwrap();
    assert_eq!(store.sweep_pendings(80).unwrap(), 1);
    assert_eq!(store.take_pending(&id("d"), "passkey", 60).unwrap(), None);
    assert_eq!(
        store
            .take_pending(&id("e"), "passkey", 81)
            .unwrap()
            .as_deref(),
        Some("e")
    );
    // No Event is written: a record is a step of a request.
    assert_eq!(kinds(store).len(), 0);
}

fn the_hosts_of_an_outpost_are_what_it_last_said_and_the_workers_are_bound_to_them(
    store: &impl Fleet,
) {
    let said = |names: &[(&str, u32)]| -> Vec<(String, u32)> {
        names
            .iter()
            .map(|(name, slots)| ((*name).to_owned(), *slots))
            .collect()
    };
    let host = |outpost: &str, name: &str, slots: u32, faulty_since: Option<i64>| HostRow {
        outpost: outpost.to_owned(),
        name: name.to_owned(),
        slots,
        faulty_since,
        vitals: None,
    };
    assert_eq!(store.hosts().unwrap(), []);
    store.set_hosts("o2", &said(&[("beta", 1)])).unwrap();
    store
        .set_hosts("o1", &said(&[("beta", 2), ("alpha", 1)]))
        .unwrap();
    assert_eq!(
        store.hosts().unwrap(),
        [
            host("o1", "alpha", 1, None),
            host("o1", "beta", 2, None),
            host("o2", "beta", 1, None),
        ]
    );

    // A fault is noted on one Host of one Outpost, and cleared.
    assert!(store.set_fault("o1", "beta", Some(500)).unwrap());
    assert!(!store.set_fault("o1", "gamma", Some(500)).unwrap());
    assert_eq!(store.hosts().unwrap()[1], host("o1", "beta", 2, Some(500)));
    assert_eq!(store.hosts().unwrap()[2], host("o2", "beta", 1, None));
    // A fault that is noted again keeps its first time, and a clear ends it.
    assert!(store.set_fault("o1", "beta", Some(900)).unwrap());
    assert!(store.set_fault("o1", "beta", Some(100)).unwrap());
    assert_eq!(store.hosts().unwrap()[1].faulty_since, Some(100));
    assert!(store.set_fault("o1", "beta", None).unwrap());
    assert_eq!(store.hosts().unwrap()[1].faulty_since, None);
    assert!(store.set_fault("o1", "beta", Some(500)).unwrap());
    let sample_vitals = jidoka_factory_store::HostVitals {
        avail_ram_mb: Some(4096),
        free_disk_mb: Some(8192),
        cpu_load_pct: Some(42),
    };
    store
        .set_hosts_with_vitals(
            "o1",
            &[
                ("alpha".to_owned(), 1, None),
                ("beta".to_owned(), 2, Some(sample_vitals.clone())),
            ],
        )
        .unwrap();
    assert_eq!(store.hosts().unwrap()[1].vitals, Some(sample_vitals));
    store
        .set_hosts_with_vitals(
            "o1",
            &[("alpha".to_owned(), 1, None), ("beta".to_owned(), 2, None)],
        )
        .unwrap();
    assert_eq!(store.hosts().unwrap()[1].vitals, None);

    // A Worker is bound to a Host that is there, and to one Host at a time.
    store.bind(&worker("w1"), "o1", "beta").unwrap();
    store.bind(&worker("w2"), "o1", "alpha").unwrap();
    assert!(store.bind(&worker("w3"), "o1", "gamma").is_err());
    assert!(store.bind(&worker("w3"), "o3", "beta").is_err());
    store.bind(&worker("w2"), "o2", "beta").unwrap();
    let bound = |name: &str, outpost: &str, host: &str| Bound {
        worker: worker(name),
        outpost: outpost.to_owned(),
        host: host.to_owned(),
    };
    assert_eq!(
        store.bound().unwrap(),
        [bound("w1", "o1", "beta"), bound("w2", "o2", "beta")]
    );

    // What an Outpost says again changes the slots and keeps the fault of the Hosts that stay; a Host it no longer says goes with the
    // Workers on it, and the Hosts of another Outpost are left alone.
    store.set_hosts("o1", &said(&[("beta", 3)])).unwrap();
    assert_eq!(
        store.hosts().unwrap(),
        [
            host("o1", "beta", 3, Some(500)),
            host("o2", "beta", 1, None)
        ]
    );
    store.set_hosts("o1", &[]).unwrap();
    assert_eq!(store.hosts().unwrap(), [host("o2", "beta", 1, None)]);
    assert_eq!(store.bound().unwrap(), [bound("w2", "o2", "beta")]);
    assert!(store.set_fault("o2", "beta", None).unwrap());
}

fn a_command_is_read_by_the_outpost_of_its_worker_and_by_any_when_the_worker_is_bound_to_none(
    store: &(impl Store + Fleet),
) {
    store.set_hosts("o1", &[("a".to_owned(), 2)]).unwrap();
    store.set_hosts("o2", &[("a".to_owned(), 2)]).unwrap();
    store.bind(&worker("w1"), "o1", "a").unwrap();
    store.bind(&worker("w2"), "o2", "a").unwrap();
    let first = store.place(&key("i1"), worker("w1"), 1).unwrap();
    let second = store.place(&key("i2"), worker("w2"), 2).unwrap();
    let third = store.place(&key("i3"), worker("w3"), 3).unwrap();
    let ids = |outpost: &str, after: u64, limit: u32| -> Vec<CommandId> {
        store
            .commands_for(outpost, after, limit)
            .unwrap()
            .into_iter()
            .map(|stored| stored.id)
            .collect()
    };
    // Each Outpost reads the Commands of the Workers bound to it and of those bound to none, in order.
    assert_eq!(ids("o1", 0, 10), [first, third]);
    assert_eq!(ids("o2", 0, 10), [second, third]);
    assert_eq!(ids("o3", 0, 10), [third]);
    // A page is made of what the Outpost may read: the Commands it may not do not fill it.
    assert_eq!(ids("o2", 0, 1), [second]);
    assert_eq!(ids("o2", second.0, 1), [third]);
    assert_eq!(ids("o2", third.0, 1), []);
    assert_eq!(store.routed_to(first).unwrap().as_deref(), Some("o1"));
    assert_eq!(store.routed_to(second).unwrap().as_deref(), Some("o2"));
    assert_eq!(store.routed_to(third).unwrap(), None);
    assert_eq!(store.routed_to(CommandId(99)).unwrap(), None);
}

fn a_manager_is_authorized_by_an_owner_who_approves_and_the_token_is_taken_once_and_runs_out(
    store: &impl Managers,
) {
    use jidoka_auth::UserId;
    const MINUTE: i64 = 60_000;
    let request = |id: &str, outpost: &str| ManagerRequest {
        id: id.to_owned(),
        outpost: outpost.to_owned(),
        projects: vec!["widgets".to_owned(), "gadgets".to_owned()],
        minutes: 30,
        created: 10,
        consent: Consent::Pending,
        taken: false,
    };
    assert_eq!(store.manager_request("r1").unwrap(), None);
    store.open_request(&request("r1", "o1")).unwrap();
    assert!(
        store.open_request(&request("r1", "o1")).is_err(),
        "an id is one request's"
    );
    let kept = store.manager_request("r1").unwrap().unwrap();
    assert_eq!(kept.projects, ["gadgets", "widgets"]);
    assert_eq!((kept.consent, kept.taken), (Consent::Pending, false));
    assert_eq!(store.pending_requests().unwrap().len(), 1);

    // A token is not issued before the owner approves, and the owner answers once.
    assert!(!store.issue_token("r1", "o1", "h1", 100).unwrap());
    assert!(store.answer_request("r1", Some(UserId(7)), 100).unwrap());
    assert!(!store.answer_request("r1", None, 101).unwrap());
    assert_eq!(
        store.manager_request("r1").unwrap().unwrap().consent,
        Consent::Approved {
            by: UserId(7),
            at: 100
        }
    );
    assert_eq!(store.pending_requests().unwrap(), []);

    // Only the Outpost that asked takes it, once, and not unknown requests.
    assert!(!store.issue_token("r1", "o2", "h1", 100).unwrap());
    assert!(!store.issue_token("nobody", "o1", "h1", 100).unwrap());
    assert!(store.issue_token("r1", "o1", "h1", 100).unwrap());
    assert!(!store.issue_token("r1", "o1", "h2", 101).unwrap());
    assert!(store.manager_request("r1").unwrap().unwrap().taken);

    // The token stands for the Manager of the owner who approved, for the Outpost and until the minutes have passed from the approval.
    let manager = store.manager_of("h1", "o1", 101).unwrap().unwrap();
    assert_eq!(
        (
            manager.request.as_str(),
            manager.user,
            manager.projects.as_slice()
        ),
        (
            "r1",
            UserId(7),
            ["gadgets".to_owned(), "widgets".to_owned()].as_slice()
        )
    );
    assert_eq!(store.manager_of("h1", "o2", 101).unwrap(), None);
    assert_eq!(store.manager_of("other", "o1", 101).unwrap(), None);
    assert!(
        store
            .manager_of("h1", "o1", 100 + 30 * MINUTE - 1)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        store.manager_of("h1", "o1", 100 + 30 * MINUTE).unwrap(),
        None
    );

    // An approval that nobody took a token for runs out, and a request that was refused has none.
    store.open_request(&request("r2", "o1")).unwrap();
    store.answer_request("r2", Some(UserId(7)), 100).unwrap();
    assert!(
        !store
            .issue_token("r2", "o1", "h3", 100 + 30 * MINUTE)
            .unwrap()
    );
    store.open_request(&request("r3", "o1")).unwrap();
    assert!(store.answer_request("r3", None, 5).unwrap());
    assert_eq!(
        store.manager_request("r3").unwrap().unwrap().consent,
        Consent::Denied
    );
    assert!(!store.issue_token("r3", "o1", "h4", 6).unwrap());
    assert_eq!(store.pending_requests().unwrap(), []);

    // The authorizations that are live are those approved and not over; the owner ends one before its time, and its token is no more.
    let live = |at: i64| -> Vec<String> {
        store
            .live_requests(at)
            .unwrap()
            .into_iter()
            .map(|live| live.id)
            .collect()
    };
    assert_eq!(live(101), ["r1", "r2"]);
    assert_eq!(live(100 + 30 * MINUTE), Vec::<String>::new());
    assert!(store.end_request("r1").unwrap());
    assert!(!store.end_request("r1").unwrap());
    assert!(
        !store.end_request("r3").unwrap(),
        "a refused one is not ended"
    );
    assert_eq!(store.manager_of("h1", "o1", 101).unwrap(), None);
    assert_eq!(
        store.manager_request("r1").unwrap().unwrap().consent,
        Consent::Ended
    );
    assert_eq!(live(101), ["r2"]);
    assert!(!store.issue_token("r1", "o1", "h9", 101).unwrap());
}

fn quotas_and_capabilities_are_persisted_and_role_models_round_trip(store: &(impl Store + Quotas)) {
    let caps = vec![
        Capability {
            outpost: "op-1".to_owned(),
            host: "mac-a".to_owned(),
            kind: AgentKind::Pi,
            model: "gemini-neon".to_owned(),
            subscription: SubscriptionId::new("sub-agy"),
        },
        Capability {
            outpost: "op-1".to_owned(),
            host: "mac-a".to_owned(),
            kind: AgentKind::Codex,
            model: "gpt-5".to_owned(),
            subscription: SubscriptionId::new("sub-codex"),
        },
    ];
    store.set_capabilities("op-1", &caps).unwrap();
    let stored = store.capabilities().unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored.contains(&caps[0]));
    assert!(stored.contains(&caps[1]));

    // Replacing capabilities for an Outpost removes stale entries.
    store.set_capabilities("op-1", &caps[..1]).unwrap();
    assert_eq!(store.capabilities().unwrap(), caps[..1]);

    // Shared Subscription quotas update only when reported_at_ms is newer or equal.
    let first = QuotaReport {
        subscription: SubscriptionId::new("sub-agy"),
        utilization_pct: 40,
        window: "5h".to_owned(),
        resets_at_ms: Some(9_000),
        cooldown_until_ms: None,
        reported_at_ms: 2_000,
    };
    store.upsert_quotas(std::slice::from_ref(&first)).unwrap();
    let stale = QuotaReport {
        utilization_pct: 10,
        reported_at_ms: 1_000,
        ..first.clone()
    };
    store.upsert_quotas(&[stale]).unwrap();
    assert_eq!(
        store.quotas().unwrap().get(&SubscriptionId::new("sub-agy")),
        Some(&first)
    );
    let newer = QuotaReport {
        utilization_pct: 85,
        cooldown_until_ms: Some(5_000),
        reported_at_ms: 3_000,
        ..first
    };
    store.upsert_quotas(std::slice::from_ref(&newer)).unwrap();
    assert_eq!(
        store.quotas().unwrap().get(&SubscriptionId::new("sub-agy")),
        Some(&newer)
    );

    // Role models and Strategy candidates round-trip through RoleSetting.
    let setting = RoleSetting {
        kind: Some("codex".to_owned()),
        model: Some("gpt-5".to_owned()),
        effort: Some("high".to_owned()),
        subscription: Some("sub-codex".to_owned()),
        candidates: Some(vec![RoleCandidate {
            kind: "pi".to_owned(),
            model: "gemini-neon".to_owned(),
            effort: Some("medium".to_owned()),
            subscription: Some("sub-agy".to_owned()),
            max_utilization_pct: Some(85),
        }]),
        ..RoleSetting::default()
    };
    store
        .set_role_setting("global", "developer", &setting)
        .unwrap();
    assert_eq!(
        store.role_setting("global", "developer").unwrap(),
        Some(setting)
    );
    store
        .set_role_setting("global", "developer", &RoleSetting::default())
        .unwrap();
    assert_eq!(store.role_setting("global", "developer").unwrap(), None);
}

fn forge_intents_and_input_messages_are_persisted(store: &(impl Intents + Messages)) {
    let intent = ForgeIntent {
        id: "intent-1".to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::Comment,
        target: "42".to_owned(),
        visible_id: VisibleId::from_u32(0x00A1_B2C3),
        body: "Status update".to_owned(),
        decided_at: 1_000,
        completed_at: None,
    };
    store.record_intent(&intent).unwrap();
    // Idempotent duplicate record does not fail or overwrite.
    store.record_intent(&intent).unwrap();
    assert_eq!(
        store.intent_by_id("intent-1").unwrap(),
        Some(intent.clone())
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), vec![intent]);

    store.complete_intent("intent-1", 2_000).unwrap();
    assert_eq!(store.pending_intents("widgets").unwrap(), vec![]);
    assert_eq!(
        store
            .intent_by_id("intent-1")
            .unwrap()
            .unwrap()
            .completed_at,
        Some(2_000)
    );

    let msg_id = store
        .send_input(
            "widgets",
            Inbox::Agent {
                issue: "widgets#42".to_owned(),
                role: "developer".to_owned(),
            },
            "Please add a regression test.",
            3_000,
        )
        .unwrap();
    let msg = store.message(msg_id).unwrap().unwrap();
    assert_eq!(msg.kind, Kind::Input);
    assert_eq!(msg.body, "Please add a regression test.");
}

fn findings_and_review_heads_persist(
    store: &(impl Store + jidoka_factory_store::Findings + Messages),
) {
    use jidoka_domain::finding::{FindingStatus, Severity};
    use jidoka_factory_store::{NewFinding, ReviewHead};

    let id1 = store
        .record_finding(
            &NewFinding {
                issue: "p#1".to_owned(),
                step: "review".to_owned(),
                role: "reviewer".to_owned(),
                categories: vec!["security".to_owned()],
                severity: Severity::Major,
                location: "src/lib.rs:10".to_owned(),
                problem: "missing check".to_owned(),
                fix: "validate input".to_owned(),
                blocking: true,
            },
            10,
        )
        .unwrap();
    let id2 = store
        .record_finding(
            &NewFinding {
                issue: "p#1".to_owned(),
                step: "review".to_owned(),
                role: "reviewer".to_owned(),
                categories: vec!["style".to_owned()],
                severity: Severity::Nit,
                location: "src/lib.rs:20".to_owned(),
                problem: "rename var".to_owned(),
                fix: "use descriptive name".to_owned(),
                blocking: false,
            },
            11,
        )
        .unwrap();
    assert_eq!(store.open_findings("p#1", None).unwrap().len(), 2);
    assert_eq!(
        store.open_findings("p#1", Some("reviewer")).unwrap().len(),
        2
    );
    assert!(
        store
            .update_finding(id1, FindingStatus::Fixed, 1, 12)
            .unwrap()
    );
    assert_eq!(store.close_non_blocking("p#1", "review", 13).unwrap(), 1);
    assert_eq!(store.open_findings("p#1", None).unwrap().len(), 0);
    assert_ne!(id1, id2);

    assert_eq!(store.review_head("p#1", "reviewer").unwrap(), None);
    store
        .set_review_head("p#1", "reviewer", "sha1", None, 14)
        .unwrap();
    assert_eq!(
        store.review_head("p#1", "reviewer").unwrap(),
        Some(ReviewHead {
            last_reviewed_head: "sha1".to_owned(),
            base_head: None,
        })
    );
    store
        .set_review_head("p#1", "reviewer", "sha2", Some("base1"), 15)
        .unwrap();
    assert_eq!(
        store.review_head("p#1", "reviewer").unwrap(),
        Some(ReviewHead {
            last_reviewed_head: "sha2".to_owned(),
            base_head: Some("base1".to_owned()),
        })
    );

    assert_eq!(store.post_merge_actions("p#1").unwrap().len(), 0);
    store.record_post_merge_actions("p#1", &[], 15).unwrap();
    let actions = vec![jidoka_domain::finding::PostMergeAction {
        action: "Rotate prod cert".to_owned(),
        why_only_human: "Hardware HSM approval".to_owned(),
    }];
    store
        .record_post_merge_actions("p#1", &actions, 16)
        .unwrap();
    assert_eq!(store.post_merge_actions("p#1").unwrap(), actions);
    advance_with_findings_commits_atomically(store, id1, actions);
}

fn advance_with_findings_commits_atomically(
    store: &(impl Store + jidoka_factory_store::Findings + Messages),
    _other_issue_id: u64,
    actions: Vec<jidoka_domain::finding::PostMergeAction>,
) {
    use jidoka_domain::finding::{FindingStatus, Severity};
    use jidoka_factory_store::{FindingsCommit, NewFinding};

    let p2_id = store
        .record_finding(
            &NewFinding {
                issue: "p#2".to_owned(),
                step: "review".to_owned(),
                role: "reviewer".to_owned(),
                categories: vec!["sec".to_owned()],
                severity: Severity::Major,
                location: "a.rs:1".to_owned(),
                problem: "old".to_owned(),
                fix: "fix".to_owned(),
                blocking: true,
            },
            17,
        )
        .unwrap();
    let pipeline = jidoka_domain::pipeline::dev();
    let course = jidoka_domain::pipeline::Course::begin(&pipeline);
    let adv = Advance {
        issue: "p#2".to_owned(),
        course: CourseRow::of("dev", &pipeline, &course),
        next: Some(("developer".to_owned(), WorkerId("w-atomic-1".to_owned()))),
        close: false,
        decision: None,
    };
    let commit = FindingsCommit {
        updates: vec![(p2_id, FindingStatus::Withdrawn, 2)],
        new_findings: vec![NewFinding {
            issue: "p#2".to_owned(),
            step: "review".to_owned(),
            role: "reviewer".to_owned(),
            categories: vec!["sec".to_owned()],
            severity: Severity::Major,
            location: "b.rs:1".to_owned(),
            problem: "bug".to_owned(),
            fix: "fix".to_owned(),
            blocking: true,
        }],
        close_non_blocking_step: Some("review".to_owned()),
        review_head: Some((
            "reviewer".to_owned(),
            "deadbeef".to_owned(),
            Some("cafebabe".to_owned()),
        )),
        post_merge_actions: actions,
        dispute_escalations: vec![("p".to_owned(), "Dispute limit reached".to_owned())],
    };
    store
        .advance_with_findings("o1", 5, Some(&adv), Some(&commit), 20)
        .unwrap();
    assert_eq!(store.driven("o1").unwrap(), 5);
    let p2_open = store.open_findings("p#2", Some("reviewer")).unwrap();
    assert_eq!(p2_open.len(), 1);
    assert_ne!(p2_open[0].id, p2_id);
    assert_eq!(
        store
            .review_head("p#2", "reviewer")
            .unwrap()
            .unwrap()
            .last_reviewed_head,
        "deadbeef"
    );
    assert_eq!(store.post_merge_actions("p#2").unwrap().len(), 1);
    assert_eq!(
        store
            .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
            .unwrap()
            .len(),
        1
    );
    let reply_id = store
        .send_reply("p", "p#2", "developer", "missing wrq job gate", 21)
        .unwrap();
    let agent_msgs = store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#2".to_owned(),
                role: "developer".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert!(
        agent_msgs
            .iter()
            .any(|(id, m)| *id == reply_id && m.body == "missing wrq job gate")
    );
}

fn usage_records_and_placed_workers_persist(store: &(impl Store + jidoka_factory_store::Usage)) {
    store.place(&key("p#1"), worker("w1"), 10).unwrap();
    store.place(&key("p#2"), worker("w2"), 11).unwrap();
    let rec = jidoka_domain::usage::UsageRecord {
        worker: "w1".to_owned(),
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
        project: "p".to_owned(),
        model: "claude-sonnet".to_owned(),
        input_tokens: 120,
        output_tokens: 45,
        cache_read_tokens: 30,
        cache_creation_tokens: 10,
        at: 100,
    };
    store.record_usage("o1", 1, &rec).unwrap();
    // Duplicate (outpost, seq) is idempotent.
    store.record_usage("o1", 1, &rec).unwrap();
    let rows = store.usage_records(Some("p"), None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0], rec);
    assert_eq!(store.usage_records(None, Some("p#1")).unwrap().len(), 1);
    assert_eq!(store.usage_records(None, Some("p#2")).unwrap(), []);

    let placed = store.placed_workers(Some("p"), None).unwrap();
    assert_eq!(placed.len(), 2);
    assert_eq!(placed[0].worker, "w1");
    assert_eq!(placed[1].worker, "w2");
}

fn updates_and_outpost_versions_persist(store: &(impl Store + jidoka_factory_store::Updates)) {
    store
        .record_outpost_version("o1", "0.1.0", Some("abc1234"), 10)
        .unwrap();
    store
        .record_outpost_version("o1", "0.2.0", Some("def5678"), 20)
        .unwrap();
    let versions = store.outpost_versions().unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].version, "0.2.0");
    assert_eq!(versions[0].build_sha.as_deref(), Some("def5678"));

    let req = jidoka_factory_store::NewUpdateRequest {
        id: "upd-1".to_owned(),
        target_kind: "outpost".to_owned(),
        target_id: "o1".to_owned(),
        requested_by: jidoka_auth::UserId(7),
        target_version: Some("0.3.0".to_owned()),
        from_version: Some("0.2.0".to_owned()),
        requested_at: 100,
    };
    let queued = store.request_update(&req).unwrap();
    assert!(matches!(
        queued,
        jidoka_factory_store::UpdateQueued::Queued(_)
    ));
    let dup = store
        .request_update(&jidoka_factory_store::NewUpdateRequest {
            id: "upd-2".to_owned(),
            ..req.clone()
        })
        .unwrap();
    assert_eq!(dup, jidoka_factory_store::UpdateQueued::AlreadyInProgress);
    assert_eq!(
        store.pending_update_for_outpost("o1").unwrap().unwrap().id,
        "upd-1"
    );
    assert!(
        store
            .mark_update_in_progress("upd-1", "outpost", "o1", Some("0.2.0"), 110)
            .unwrap()
    );
    assert!(
        !store
            .complete_update("upd-1", "outpost", "wrong", Some("0.3.0"), 120)
            .unwrap()
    );
    assert!(
        store
            .complete_update("upd-1", "outpost", "o1", Some("0.3.0"), 120)
            .unwrap()
    );
    assert!(store.pending_update_for_outpost("o1").unwrap().is_none());
    assert!(store.pending_update_for_factory().unwrap().is_none());

    let req2 = jidoka_factory_store::NewUpdateRequest {
        id: "upd-3".to_owned(),
        requested_at: 200,
        ..req
    };
    assert!(matches!(
        store.request_update(&req2).unwrap(),
        jidoka_factory_store::UpdateQueued::Queued(_)
    ));
    assert!(
        store
            .fail_update("upd-3", "outpost", "o1", "disk full", 210)
            .unwrap()
    );
    let recent = store.list_updates(10).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].id, "upd-3");
    assert_eq!(recent[0].status, "failed");
    assert_eq!(recent[1].id, "upd-1");
    assert_eq!(recent[1].status, "completed");

    let ev_kinds = kinds(store);
    assert!(ev_kinds.contains(&"update_requested".to_owned()));
    assert!(ev_kinds.contains(&"update_completed".to_owned()));
    assert!(ev_kinds.contains(&"update_failed".to_owned()));
}
