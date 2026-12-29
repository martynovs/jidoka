use jidoka_domain::agent::AgentKind;
use jidoka_domain::intent::{IntentKind, VisibleId};
use jidoka_domain::pipeline::{
    Course, MergeOutcome, Next, Outcome, Pipeline, State as CourseState, Step, StepName,
};
use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};
use jidoka_factory_store::{
    AccessRefusal, Bound, Consent, Directory, Fleet, ForgeIntent, ForgeKey, ForgeKeyReceipt,
    ForgeRow, ForgeSsh, HostRow, Intents, ManagerRequest, Managers, Pendings, People, ProjectRow,
    Quotas, Registry, RoleCandidate, Sealed, SecretError, Settings, SignIns,
};
use jidoka_factory_store::{
    Advance, CommandId, CourseRow, Error, Event, FailureId, FailureRefusal, Failures,
    ForgeInputComment, GuardedActor, Inbox, Issue, Key, Kind, MergeCheckWait, MergeDecisionPurpose,
    MergeEffect, MergeProgress, MergeReturn, MergeWorkerBinding, Merges, Message, MessageId,
    MessageRefusal, Messages, NewMergeRequest, Refusal, Replier, Resolution, RoleSetting, Sender,
    Standing, State, Store, Stored, Subject, Thing, WorkerId,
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
        + Merges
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
    only_a_current_verified_kind_can_take_a_slot(&make());
    changing_advertisements(&make);
    a_layer_says_of_a_role_what_it_was_last_told(&make());
    a_layer_holds_pipelines_by_name(&make());
    the_projects_are_kept_with_their_sealed_tokens_and_a_key_is_rotated_all_together(&make());
    forge_key_rotation_is_scoped_and_keeps_late_forge_ids(&make());
    a_project_worker_claim_waits_for_an_authorized_named_host(&make());
    a_claim_retry_requires_current_mirror_access(&make());
    forge_keys_retire_with_routing_and_guard_project_removal(&make());
    a_project_with_work_and_no_known_repository_cannot_be_bound(&make());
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
    installation_failures_share_a_host_but_not_project_diagnostics(&make());
    a_replacement_in_another_worktree_cannot_clear_the_original_fault(&make());
    only_the_current_freehand_prerequisite_can_report_an_install_failure(&make());
    a_project_reads_the_failures_it_was_told_of(&make());
    the_directory_is_kept_whole(&make());
    a_course_that_reaches_an_optional_step_asks_and_the_decision_moves_the_course_with_the_reply(
        &make(),
    );
    what_was_heard_of_the_current_workers_only_moves_forward(&make());
    preparation_requires_the_claim_host_and_current_pin(&make());
    only_confirmed_launch_ends_the_preparation_wait(&make());
    a_change_is_recorded_as_an_event_of_its_kind(&make());
    an_outposts_last_call_only_moves_forward(&make());
    a_passkey_is_registered_with_its_record_and_the_record_goes_with_it(&make());
    what_a_first_request_kept_is_taken_once_before_it_ends(&make());
    sign_ins_are_made_used_ended_and_end_with_the_passkeys(&make());
    the_rules_hold_on_a_directory_that_was_kept_and_a_refused_change_keeps_nothing(&make());
    the_first_reply_closes_a_message_and_an_escalation_goes_with_its_request(&make());
    quotas_and_capabilities_are_persisted_and_role_models_round_trip(&make());
    forge_intents_and_input_messages_are_persisted(&make());
    merge_intents_change_only_with_the_current_revision(&make());
    merge_confirmation_advances_the_course_and_completes_the_intent(&make());
    only_the_reviewing_outpost_can_authorize_a_head(&make(), true);
    only_the_reviewing_outpost_can_authorize_a_head(&make(), false);
    confirming_an_unindexed_legacy_intent_keeps_completion_scheduled(&make());
    merge_progress_keeps_the_decision_and_check_deadline_across_waits(&make());
    replacing_a_merge_decision_supersedes_its_open_messages(&make());
    merge_handoffs_deduplicate_by_subject(&make());
    check_handoffs_retire_only_obsolete_requests(&make());
    merge_return_and_worker_binding_commit_together(&make(), false);
    merge_return_and_worker_binding_commit_together(&make(), true);
    a_host_must_still_have_room_for_the_returning_worker(&make());
    a_review_refresh_requires_current_access_and_an_eligible_slot(&make());
    let store = make();
    merge_claims_are_exclusive(&store, &store);
    accepted_heads_belong_to_individual_visits(&make());
    guarded_handoffs_require_an_explicit_decision_for_the_bound_head(&make());
    guarded_handoff_approval_does_not_transfer_between_path_sets(&make());
    displaced_guarded_heads_are_retired_without_a_reply(&make());
    guarded_handoffs_recheck_access_and_manager_authorization(&make());
    open_forge_inputs_keep_an_active_course_scheduled_without_progress(&make());
    forge_inputs_are_delivered_once_per_agent_role(&make());
    forge_inputs_are_delivered_once_per_source_and_routed_inbox(&make());
    changed_forge_input_coverage_requires_a_new_decision(&make());
    editing_the_latest_forge_input_replaces_the_snapshot(&make());
    editing_a_resolved_forge_input_requires_a_new_decision(&make());
    editing_an_earlier_forge_input_replaces_the_snapshot(&make());
    editing_earlier_text_and_appending_retires_the_prior_snapshot(&make());
    deleted_input_is_retired_only_within_its_observed_scope(&make());
    resolving_a_forge_input_covers_earlier_comments_in_its_source(&make());
    native_forge_resolution_closes_inputs_without_a_factory_decision(&make());
    withdrawing_forge_inputs_redacts_only_linked_copies(&make());
    public_forge_inputs_are_delivered_again_after_withdrawal(&make());
    a_withdrawal_fences_older_forge_input_snapshots(&make());
    a_directory_change_fences_older_forge_input_snapshots(&make());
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
    let old = store.claim("o1", first, 12).unwrap().unwrap().claim;
    assert!(!old.granted, "the voided Command is refused");
    let answer = store.claim("o1", second, 13).unwrap().unwrap();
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
    let claim = store.claim("o1", two, 12).unwrap().unwrap().claim;
    assert!(
        claim.granted,
        "the claim is decided in the Command's own record"
    );
}

fn claims_are_granted_again_and_unknown_ones_are_none(store: &impl Store) {
    let command = store.place(&key("i1"), worker("w1"), 10).unwrap();
    let first = store.claim("o1", command, 11).unwrap().unwrap().claim;
    let second = store.claim("o1", command, 12).unwrap().unwrap().claim;
    assert!(first.granted && second.granted);
    assert_eq!(first, second);
    assert_eq!(store.claim("o1", CommandId(99), 13).unwrap(), None);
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
    let refused = store.claim("o1", CommandId(1), 4).unwrap().unwrap();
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

    let pipeline = jidoka_domain::pipeline::dev();
    let mut course = Course::begin(&pipeline);
    let step = |course: &Course, name: &str| Advance {
        issue: "i1".to_owned(),
        course: CourseRow::of("dev", &pipeline, course),
        next: Some(("planner".to_owned(), worker(name))),
        close: false,
        decision: None,
    };
    let first = step(&course, "w2");
    store.advance("o1", 1, Some(&first), 10).unwrap();
    assert_eq!(store.course("i1").unwrap(), None, "no Event was stored");
    assert_eq!(store.driven("o1").unwrap(), 0);
    store
        .accept_events("o1", &[event(1), event(2), event(3), event(4)])
        .unwrap();
    store.advance("o1", 1, Some(&first), 10).unwrap();
    assert_eq!(store.course("i1").unwrap(), Some(first.course));
    assert_eq!(store.driven("o1").unwrap(), 1);
    let planner = Key {
        issue: "i1".to_owned(),
        role: "planner".to_owned(),
    };
    assert_eq!(
        store.worker_standing(&worker("w2")).unwrap(),
        Some((planner.clone(), true))
    );

    // A later visit of the Role replaces its Worker, as a supersession does.
    course
        .done(&pipeline, &Outcome("planned".to_owned()))
        .unwrap();
    store
        .advance("o1", 2, Some(&step(&course, "w3")), 11)
        .unwrap();
    assert_eq!(
        store.worker_standing(&worker("w2")).unwrap(),
        Some((planner.clone(), false))
    );
    assert_eq!(
        store.worker_standing(&worker("w3")).unwrap(),
        Some((planner, true))
    );
    assert_eq!(store.course("i1").unwrap().unwrap().state, *course.state());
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

    // Looking at Events that changed nothing only moves the cursor, never past a gap or back.
    store.advance("o1", 4, None, 12).unwrap();
    assert_eq!(store.driven("o1").unwrap(), 2);
    store.advance("o1", 3, None, 12).unwrap();
    store.advance("o1", 2, None, 13).unwrap();
    assert_eq!(store.driven("o1").unwrap(), 3);
    assert_eq!(store.driven("o2").unwrap(), 0, "each Outpost has its own");

    // A refused step writes nothing: not the Course, not the Events, not the place.
    let before = store.course("i1").unwrap();
    course.done(&pipeline, &Outcome("done".to_owned())).unwrap();
    let refused = store.advance("o1", 4, Some(&step(&course, "w1")), 14);
    assert!(matches!(
        refused,
        Err(Error::Refused(Refusal::UsedElsewhere))
    ));
    assert_eq!(store.course("i1").unwrap(), before);
    assert_eq!(store.driven("o1").unwrap(), 3);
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
            0,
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
    store.advance("o1", 0, Some(&over), 13).unwrap();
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
    store.advance("o1", 0, Some(&over), 14).unwrap();
    assert_eq!(kinds(store).len(), before + 4);
}

fn only_a_current_verified_kind_can_take_a_slot(store: &(impl Store + Fleet + Quotas)) {
    use jidoka_factory_store::{Advertisement, AgentPin, HostPlacement};
    let pin = AgentPin {
        agent: "codex".to_owned(),
        tool: "codex".to_owned(),
        version: "0.180.0".to_owned(),
    };
    let pins = std::slice::from_ref(&pin);
    store.set_agent_pins(pins, 1).unwrap();
    store.set_agent_pins(pins, 2).unwrap();
    assert_eq!(store.agent_pins().unwrap().revision, 1);
    let mut ad = Advertisement {
        revision: Some(1),
        hosts: Some(vec![("a".to_owned(), 2, None), ("b".to_owned(), 2, None)]),
        kinds: vec!["codex".to_owned()],
        capabilities: Some(vec![Capability {
            outpost: "o1".to_owned(),
            host: "b".to_owned(),
            kind: AgentKind::Codex,
            model: "m".to_owned(),
            subscription: SubscriptionId::new("one"),
        }]),
        ..Advertisement::default()
    };
    assert!(store.advertise("o1", &ad).unwrap());
    assert_eq!(store.available_hosts("o1", "codex").unwrap(), ["b"]);
    let place = |host, number| {
        store.adopt_placed_issue(
            &Issue {
                project: "p".to_owned(),
                number,
                title: "title".to_owned(),
            },
            "developer",
            &worker(&format!("w{number}")),
            HostPlacement {
                outpost: "o1",
                host,
                kind: AgentKind::Codex,
                fast_after: 0,
            },
            3,
        )
    };
    assert!(matches!(place("a", 1), Err(Error::NoHost)));
    assert!(place("b", 1).unwrap().is_some());
    let replace = |host| {
        store.replace_on_host(
            &key("p#1"),
            &worker("w1"),
            &worker("replacement"),
            HostPlacement {
                outpost: "o1",
                host,
                kind: AgentKind::Codex,
                fast_after: 0,
            },
            3,
        )
    };
    assert!(matches!(replace("a"), Err(Error::NoHost)));
    assert!(replace("b").unwrap());
    assert!(!replace("b").unwrap());
    assert_eq!(
        store.worker_standing(&worker("replacement")).unwrap(),
        Some((key("p#1"), true))
    );
    ad.kinds.clear();
    assert!(!store.advertise("o1", &ad).unwrap());
    assert_eq!(store.kinds("o1").unwrap(), ["codex"]);
    ad.kinds.push("codex".to_owned());
    ad.hosts = Some(vec![("a".to_owned(), 1, None)]);
    assert!(!store.advertise("o1", &ad).unwrap());
    assert_eq!(store.hosts().unwrap().len(), 2);
    let mut changed = pin;
    "0.181.0".clone_into(&mut changed.version);
    let body = r#"{"pollSecs":45}"#;
    let saved = store
        .change_settings(&Settings { poll_secs: 45 }, Some(&[changed]), body, 4)
        .unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(saved, store.agent_pins().unwrap());
    assert_eq!(store.events(0, 100).unwrap().last().unwrap().body, body);
    assert_eq!(store.available_hosts("o1", "codex").unwrap().len(), 0);
    assert!(matches!(place("b", 2), Err(Error::NoHost)));
    assert!(store.issue("p#2").unwrap().is_none());
    assert_eq!(store.capabilities().unwrap().len(), 0);
    assert!(!store.advertise("o1", &ad).unwrap());
    assert_eq!(store.kinds("o1").unwrap().len(), 0);
}

fn changing_advertisements<
    S: Store + Fleet + Quotas + People + Failures + jidoka_factory_store::Findings,
>(
    make: &impl Fn() -> S,
) {
    deferred_done_keeps_the_slot_and_retries_without_rewinding(&make());
    a_live_claim_waits_for_the_first_advertisement(&make());
    omitted_capabilities_keep_host_restrictions(&make());
    a_cli_failure_blocks_the_offer_until_another_host_takes_it(&make());
    an_explicit_program_cannot_take_a_factory_placement(&make());
    an_unclaimed_offer_can_move_to_another_eligible_outpost(&make());
    only_reconciled_attempts_can_move_and_done_does_not_hide_a_launch(&make());
}

fn claim_target(kind: AgentKind) -> jidoka_factory_store::ClaimTarget {
    jidoka_factory_store::ClaimTarget {
        kind,
        model: Some("m".to_owned()),
        effort: Some("high".to_owned()),
        subscription: Some("one".to_owned()),
    }
}

fn preparation_hosts() -> jidoka_factory_store::Advertisement {
    jidoka_factory_store::Advertisement {
        revision: Some(1),
        kinds: vec!["claude-code".to_owned()],
        hosts: Some(vec![("a".to_owned(), 1, None), ("b".to_owned(), 1, None)]),
        ..jidoka_factory_store::Advertisement::default()
    }
}

fn a_live_claim_waits_for_the_first_advertisement(store: &(impl Store + Fleet)) {
    let command = store.place(&key("i1"), worker("w1"), 1).unwrap();
    let claim = |at| store.claim_for("o1", command, None, None, true, at);
    assert!(matches!(claim(2), Err(Error::NoHost)));
    assert_eq!(store.routed_to(command).unwrap(), None);

    let ad = jidoka_factory_store::Advertisement {
        revision: Some(0),
        explicit_program: true,
        hosts: Some(vec![("a".to_owned(), 1, None)]),
        ..jidoka_factory_store::Advertisement::default()
    };
    assert!(store.advertise("o1", &ad).unwrap());
    assert!(claim(3).unwrap().unwrap().claim.granted);
    assert_eq!(store.bound().unwrap()[0].host.as_deref(), Some("a"));
}

fn omitted_capabilities_keep_host_restrictions(store: &(impl Store + Quotas + Fleet)) {
    store.set_hosts("o1", &[("a".to_owned(), 1)]).unwrap();
    assert_eq!(store.available_hosts("o1", "").unwrap().len(), 0);
    pin_for_preparation(store, "1.2.3", 1);
    let mut ad = preparation_hosts();
    ad.capabilities = Some(vec![Capability {
        outpost: "o1".to_owned(),
        host: "a".to_owned(),
        kind: AgentKind::ClaudeCode,
        model: "m".to_owned(),
        subscription: SubscriptionId::new("one"),
    }]);
    assert!(store.advertise("o1", &ad).unwrap());
    ad.capabilities = None;
    assert!(store.advertise("o1", &ad).unwrap());
    assert_eq!(store.available_hosts("o1", "claude-code").unwrap(), ["a"]);
    assert_eq!(store.capabilities().unwrap().len(), 1);
    pin_for_preparation(store, "1.2.4", 2);
    assert_eq!(store.capabilities().unwrap().len(), 0);
    assert!(!store.advertise("o1", &ad).unwrap());
    ad.revision = Some(2);
    assert!(store.advertise("o1", &ad).unwrap());
    assert_eq!(store.available_hosts("o1", "claude-code").unwrap(), ["a"]);
    ad.capabilities = Some(Vec::new());
    assert!(store.advertise("o1", &ad).unwrap());
    assert_eq!(
        store.available_hosts("o1", "claude-code").unwrap(),
        ["a", "b"]
    );
    assert_eq!(store.capabilities().unwrap().len(), 0);
}

fn offered_on_a(store: &(impl Store + Fleet + People)) -> CommandId {
    merge_access(store);
    pin_for_preparation(store, "1.2.3", 1);
    assert!(store.advertise("o1", &preparation_hosts()).unwrap());
    store
        .adopt_placed_issue(
            &Issue {
                project: "widgets".to_owned(),
                number: 1,
                title: "title".to_owned(),
            },
            "developer",
            &worker("w1"),
            jidoka_factory_store::HostPlacement {
                outpost: "o1",
                host: "a",
                kind: AgentKind::ClaudeCode,
                fast_after: 0,
            },
            2,
        )
        .unwrap()
        .unwrap()
}

fn a_cli_failure_blocks_the_offer_until_another_host_takes_it(
    store: &(impl Store + Fleet + People + Failures),
) {
    let command = offered_on_a(store);
    store.accept_events("o1", &[Event {
        seq: 1,
        at: 3,
        kind: "provisioned".to_owned(),
        body: r#"{"kind":"provisioned","host":"a","agent":"claude-code","revision":1,"tool":"claude","version":"1.2.3","flag":"--flag","outcome":"cli_failed","duration_ms":9}"#.to_owned(),
    }]).unwrap();
    let failure = store
        .provisioning_failure("o1", "claude-code")
        .unwrap()
        .unwrap();
    let wait = || {
        store
            .current_workers()
            .unwrap()
            .pop()
            .unwrap()
            .preparation
            .unwrap()
    };
    assert_eq!(wait().failure, Some(failure));
    assert!(matches!(
        store.claim_for(
            "o1",
            command,
            Some(&claim_target(AgentKind::ClaudeCode)),
            Some("a"),
            true,
            4
        ),
        Err(Error::NoHost)
    ));
    assert!(
        store
            .claim("o1", command, 5)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    assert_eq!(store.bound().unwrap()[0].host.as_deref(), Some("b"));
    assert_eq!(wait().failure, None);
    assert_eq!(store.superseded_after(0, 10).unwrap().len(), 0);
}

fn an_explicit_program_cannot_take_a_factory_placement(store: &(impl Store + Fleet + People)) {
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_store::Preparation;
    let command = offered_on_a(store);
    let mut explicit = preparation_hosts();
    explicit.kinds.clear();
    explicit.explicit_program = true;
    explicit.hosts = Some(vec![("b".to_owned(), 1, None)]);
    assert!(store.advertise("o1", &explicit).unwrap());
    // Losing the reservation does not turn a Factory placement into an explicit program.
    let other = store.place(&key("widgets#2"), worker("other"), 3).unwrap();
    assert_eq!(store.commands_for("o1", 0, 1).unwrap()[0].id, other);
    assert_eq!(
        store
            .pending_project_commands(Some("o1"), 0, other.0, 1)
            .unwrap()[0]
            .id,
        other
    );
    let claim = || store.claim_for("o1", command, None, None, true, 3);
    assert!(matches!(claim(), Err(Error::NoHost)));
    explicit.hosts = None;
    assert!(store.advertise("o1", &preparation_hosts()).unwrap());
    assert!(
        store
            .claim("o1", command, 4)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    assert!(store.advertise("o1", &explicit).unwrap());
    assert!(matches!(claim(), Err(Error::NoHost)));
    let wrong_program = Preparation {
        worker: &worker("w1"),
        command,
        attempt: "ab",
        agent: "",
        revision: 1,
        action: Action::Begin,
    };
    assert_eq!(
        store.prepare_worker("o1", &wrong_program, &|| 5).unwrap(),
        None
    );
    let mut pins = store.agent_pins().unwrap().pins;
    pins.push(jidoka_factory_store::AgentPin {
        agent: "codex".to_owned(),
        tool: "codex".to_owned(),
        version: "1.2.3".to_owned(),
    });
    store.set_agent_pins(&pins, 6).unwrap();
    let mut both = preparation_hosts();
    both.revision = Some(2);
    both.kinds.push("codex".to_owned());
    assert!(store.advertise("o1", &both).unwrap());
    let wrong_kind = Preparation {
        agent: "codex",
        revision: 2,
        ..wrong_program
    };
    assert_eq!(
        store.prepare_worker("o1", &wrong_kind, &|| 7).unwrap(),
        None
    );
    let matching = Preparation {
        agent: "claude-code",
        ..wrong_kind
    };
    assert!(
        store
            .prepare_worker("o1", &matching, &|| 8)
            .unwrap()
            .is_some()
    );
}

fn an_unclaimed_offer_can_move_to_another_eligible_outpost(store: &(impl Store + Fleet + People)) {
    let command = offered_on_a(store);
    store
        .change_directory(&[], 3, "add another Outpost", &mut |directory| {
            let owner = directory.outposts()["o1"];
            directory.register_outpost(owner, "o2")
        })
        .unwrap();
    let mut pins = store.agent_pins().unwrap().pins;
    pins.push(jidoka_factory_store::AgentPin {
        agent: "codex".to_owned(),
        tool: "codex".to_owned(),
        version: "1.2.3".to_owned(),
    });
    store.set_agent_pins(&pins, 3).unwrap();
    let mut preferred = preparation_hosts();
    preferred.revision = Some(2);
    assert!(store.advertise("o1", &preferred).unwrap());
    let mut fallback = preparation_hosts();
    fallback.revision = Some(2);
    fallback.kinds = vec!["codex".to_owned()];
    assert!(store.advertise("o2", &fallback).unwrap());
    // The preferred Agent is still installed. A cooldown can still change which
    // Outpost should take this offer, without a change in advertisements.
    assert_eq!(store.commands_for("o2", 0, 1).unwrap()[0].id, command);
    assert!(store.current_offered("o2", command).unwrap());
    assert!(!store.current_offered("o3", command).unwrap());
    assert_eq!(store.claimed_target(&worker("w1")).unwrap(), None);
    assert_eq!(store.routed_to(command).unwrap(), None);
    let next = store.place(&key("widgets#2"), worker("other"), 3).unwrap();
    let replay = |after, through| {
        store
            .pending_project_commands(Some("o2"), after, through, 1)
            .unwrap()
    };
    let first = replay(0, next.0);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].id, command);
    assert_eq!(
        store.pending_project_commands(None, 0, next.0, 1).unwrap()[0].id,
        next
    );
    assert_eq!(replay(command.0, command.0).len(), 0);
    assert_eq!(replay(command.0, next.0)[0].id, next);
    assert!(
        store
            .claim_for(
                "o2",
                command,
                Some(&claim_target(AgentKind::Codex)),
                Some("b"),
                true,
                4
            )
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    assert_eq!(store.routed_to(command).unwrap().as_deref(), Some("o2"));
    assert_eq!(store.bound().unwrap()[0].host.as_deref(), Some("b"));
    assert!(!store.current_offered("o1", command).unwrap());
    let claimed = || store.claimed_target(&worker("w1")).unwrap();
    assert_eq!(claimed(), Some(claim_target(AgentKind::Codex)));
    let mut changed = claim_target(AgentKind::Codex);
    changed.subscription = Some("two".to_owned());
    assert!(
        store
            .claim_for("o2", command, Some(&changed), Some("b"), true, 5)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    assert_eq!(claimed(), Some(claim_target(AgentKind::Codex)));
    assert_eq!(store.claim("o1", command, 5).unwrap(), None);
}

fn only_reconciled_attempts_can_move_and_done_does_not_hide_a_launch(
    store: &(impl Store + Fleet + People),
) {
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_store::Preparation;
    let command = offered_on_a(store);
    let worker_id = worker("w1");
    assert!(
        store
            .claim("o1", command, 3)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    let step = |attempt, action, at| {
        store
            .prepare_worker(
                "o1",
                &Preparation {
                    worker: &worker_id,
                    command,
                    attempt,
                    agent: "claude-code",
                    revision: 1,
                    action,
                },
                &|| at,
            )
            .unwrap()
    };
    let claim_on = |host, at| {
        store.claim_for(
            "o1",
            command,
            Some(&claim_target(AgentKind::ClaudeCode)),
            Some(host),
            true,
            at,
        )
    };
    assert_eq!(step("aa", Action::Begin, 4).unwrap().host, "a");
    assert!(matches!(claim_on("b", 5), Err(Error::NoHost)));
    assert!(step("aa", Action::Authorize, 6).is_some());
    let mut lost = preparation_hosts();
    lost.hosts = Some(vec![("b".to_owned(), 1, None)]);
    assert!(store.advertise("o1", &lost).unwrap());
    assert!(matches!(claim_on("b", 7), Err(Error::NoHost)));
    assert!(step("aa", Action::Abandon, 8).is_some());
    assert!(claim_on("b", 9).unwrap().unwrap().claim.granted);
    assert_eq!(step("bb", Action::Begin, 10).unwrap().host, "b");
    assert!(step("bb", Action::Authorize, 11).is_some());
    store.hear(&worker_id, 12, Some(i64::MAX)).unwrap();
    assert!(step("bb", Action::Started, 13).is_some());
    let current = store.current_workers().unwrap().pop().unwrap();
    assert_eq!(current.waiting_until, Some(i64::MAX));
    assert_eq!(current.preparation, None);
    assert_eq!(step("cc", Action::Begin, 14), None);
    assert!(store.advertise("o1", &preparation_hosts()).unwrap());
    assert!(matches!(claim_on("a", 15), Err(Error::NoHost)));
    assert_eq!(store.bound().unwrap()[0].host.as_deref(), Some("b"));
    store
        .supersede(&key("widgets#1"), worker("w2"), 16)
        .unwrap();
    assert_eq!(step("bb", Action::Started, 17), None);
}

fn deferred_done_keeps_the_slot_and_retries_without_rewinding(
    store: &(impl Store + Fleet + People + jidoka_factory_store::Findings),
) {
    let command = offered_on_a(store);
    assert!(
        store
            .claim("o1", command, 3)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    let done = Event {
        seq: 1,
        at: 4,
        kind: "agent_done".to_owned(),
        body: r#"{"worker":"w1","outcome":"dev"}"#.to_owned(),
    };
    let exit = Event {
        seq: 2,
        at: 5,
        kind: "worker_exited".to_owned(),
        body: r#"{"worker":"w1"}"#.to_owned(),
    };
    store
        .accept_events("o1", &[done.clone(), exit.clone(), event(3)])
        .unwrap();
    assert!(!store.defer_worker_event("o1", 2).unwrap());
    assert!(store.defer_worker_event("o1", 1).unwrap());
    assert!(!store.defer_worker_event("o1", 1).unwrap());
    assert!(store.defer_worker_event("o1", 2).unwrap());
    assert!(!store.defer_worker_event("o1", 3).unwrap());
    store.advance("o1", 3, None, 5).unwrap();
    assert_eq!(store.driven("o1").unwrap(), 3);
    assert_eq!(store.done_decision("o1", 1).unwrap(), None);
    assert_eq!(store.deferred_worker_events("o2").unwrap().len(), 0);

    let pipeline = jidoka_domain::pipeline::dev();
    let change = Advance {
        issue: "widgets#1".to_owned(),
        course: CourseRow::of("dev", &pipeline, &Course::begin(&pipeline)),
        next: Some(("planner".to_owned(), worker("w2"))),
        close: false,
        decision: None,
    };
    let placement = jidoka_factory_store::OutpostPlacement {
        outpost: "o1",
        host: Some("a"),
        kind: AgentKind::ClaudeCode,
        fast_after: -1,
    };
    let retry = || store.advance_with_findings("o1", 1, Some(&change), None, Some(placement), 7);
    store.set_fault("o1", "a", Some(6)).unwrap();
    assert!(matches!(retry(), Err(Error::NoHost)));
    assert_eq!(
        store.deferred_worker_events("o1").unwrap(),
        [done, exit.clone()]
    );
    assert_eq!(store.current_workers().unwrap()[0].waiting_until, None);
    assert_eq!(store.done_decision("o1", 1).unwrap(), None);
    store.set_fault("o1", "a", None).unwrap();
    assert!(retry().unwrap());
    assert!(!retry().unwrap());
    assert_eq!(store.done_decision("o1", 1).unwrap(), Some(true));
    assert_eq!(store.deferred_worker_events("o1").unwrap(), [exit]);
    store.advance("o1", 2, None, 8).unwrap();
    assert_eq!(store.driven("o1").unwrap(), 3);
    assert_eq!(store.deferred_worker_events("o1").unwrap().len(), 0);
    assert_eq!(store.course("widgets#1").unwrap(), Some(change.course));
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
        factory_merge: false,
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

fn ssh_project(id: &str) -> ProjectRow {
    ProjectRow {
        id: id.to_owned(),
        forge: "forgejo".to_owned(),
        url: "https://forge.example".to_owned(),
        repo: format!("acme/{id}"),
        close_on_completion: false,
        token_last_four: String::new(),
    }
}

fn ssh_route(id: &str) -> ForgeSsh {
    ForgeSsh {
        url: format!("ssh://git@forge.example/acme/{id}"),
        host_keys: vec!["first host key".to_owned(), "second host key".to_owned()],
    }
}

fn a_project_worker_claim_waits_for_an_authorized_named_host(
    store: &(impl Registry + People + Store + Fleet),
) {
    use jidoka_auth::Access;
    store
        .set_project_with_ssh(&ssh_project("widgets"), None, Some(&ssh_route("widgets")))
        .unwrap();
    let (admin, writer, project) = merge_access(store);
    let first = key("widgets#1");
    let command = store.place(&first, worker("original"), 3).unwrap();
    assert!(matches!(store.claim("o1", command, 4), Err(Error::NoHost)));
    store.set_hosts("o1", &[("first".to_owned(), 1)]).unwrap();
    assert!(
        store
            .claim("o1", command, 5)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    assert_eq!(
        store.bound().unwrap().first().unwrap().host.as_deref(),
        Some("first")
    );

    store
        .set_hosts("o1", &[("alternate".to_owned(), 1)])
        .unwrap();
    assert!(matches!(store.claim("o1", command, 6), Err(Error::NoHost)));
    store
        .set_hosts(
            "o1",
            &[("alternate".to_owned(), 1), ("first".to_owned(), 1)],
        )
        .unwrap();
    assert!(
        store
            .claim("o1", command, 7)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    let retry = worker("retry");
    let next = store.supersede(&first, retry.clone(), 8).unwrap();
    assert_eq!(store.routed_to(next).unwrap().as_deref(), Some("o1"));
    let admins = [("forge".to_owned(), "root".to_owned())];
    store
        .change_directory(
            &admins,
            9,
            "withdraw the first Outpost's access",
            &mut |directory| {
                directory.grant(admin, &project, writer, Access::Read)?;
                directory.register_outpost(admin, "o2")
            },
        )
        .unwrap();
    assert_eq!(store.routed_to(next).unwrap(), None);
    assert_eq!(store.claim("o1", next, 10).unwrap(), None);
    assert!(matches!(store.claim("o2", next, 11), Err(Error::NoHost)));
    store
        .set_hosts("o2", &[("replacement".to_owned(), 1)])
        .unwrap();
    assert!(store.claim("o2", next, 12).unwrap().unwrap().claim.granted);
    assert!(store.bound().unwrap().contains(&Bound {
        worker: retry,
        outpost: "o2".to_owned(),
        host: Some("replacement".to_owned()),
    }));
}

fn a_claim_retry_requires_current_mirror_access(store: &(impl Registry + People + Store + Fleet)) {
    use jidoka_auth::Access;

    store
        .set_project_with_ssh(&ssh_project("widgets"), None, Some(&ssh_route("widgets")))
        .unwrap();
    let (admin, writer, project) = merge_access(store);
    store.set_hosts("o1", &[("a".to_owned(), 1)]).unwrap();
    let command = store.place(&key("widgets#1"), worker("w1"), 3).unwrap();
    assert!(
        store
            .claim("o1", command, 4)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );

    let admins = [("forge".to_owned(), "root".to_owned())];
    store
        .change_directory(&admins, 5, "withdraw write Access", &mut |directory| {
            directory.grant(admin, &project, writer, Access::Read)
        })
        .unwrap();
    assert_eq!(store.routed_to(command).unwrap().as_deref(), Some("o1"));
    assert_eq!(store.claim("o1", command, 6).unwrap(), None);
}

fn forge_key_rotation_is_scoped_and_keeps_late_forge_ids(store: &(impl Registry + People)) {
    use jidoka_auth::{Access, ProjectId};

    let admins = [("forge".to_owned(), "root".to_owned())];
    let other = ProjectId("gadgets".to_owned());
    for id in ["widgets", &other.0] {
        store
            .set_project_with_ssh(&ssh_project(id), None, Some(&ssh_route(id)))
            .unwrap();
    }
    let (admin, writer, project) = merge_access(store);
    store
        .change_directory(&admins, 2, "enable more routes", &mut |directory| {
            directory.adopt(admin, &other)?;
            directory.grant(admin, &other, writer, Access::Write)?;
            directory.register_outpost(writer, "o2")
        })
        .unwrap();

    let key = |project: &str, outpost: &str, public_key: &str| ForgeKey {
        project: project.to_owned(),
        outpost: outpost.to_owned(),
        public_key: public_key.to_owned(),
        forge_id: None,
        revoking: false,
    };
    let offer = |project: &str, outpost: &str, key: &str| {
        store
            .offer_forge_key(project, outpost, key, &admins)
            .unwrap()
    };
    let pending = |key: &ForgeKey| {
        assert_eq!(
            offer(&key.project, &key.outpost, &key.public_key),
            Some(ForgeKeyReceipt {
                route: ssh_route(&key.project),
                ready: false,
            })
        );
    };
    let old = key(&project.0, "o1", "original public key");
    pending(&old);
    let another_outpost = key(&project.0, "o2", "other Outpost public key");
    pending(&another_outpost);
    let another_project = key(&other.0, "o1", "other Project public key");
    pending(&another_project);
    assert_eq!(offer(&project.0, "o2", &old.public_key), None);
    assert_eq!(offer(&other.0, "o1", &old.public_key), None);
    let new = key(&project.0, "o1", "replacement public key");
    pending(&new);
    assert_eq!(offer(&project.0, "o1", &old.public_key), None);
    assert_eq!(offer(&project.0, "o2", &old.public_key), None);
    pending(&new);

    store.forget_forge_key(&new).unwrap();
    store.record_forge_key(&old, u64::MAX).unwrap();
    assert_eq!(offer(&project.0, "o1", &old.public_key), None);
    let revoked = ForgeKey {
        revoking: true,
        forge_id: Some(u64::MAX),
        ..old.clone()
    };
    assert_eq!(
        store.forge_keys(&project.0).unwrap(),
        [revoked.clone(), new.clone(), another_outpost.clone()]
    );
    assert_eq!(store.forge_keys(&other.0).unwrap(), [another_project]);

    store.forget_forge_key(&revoked).unwrap();
    store.record_forge_key(&old, 42).unwrap();
    store.record_forge_key(&new, 42).unwrap();
    assert_eq!(
        offer(&project.0, "o1", &new.public_key),
        Some(ForgeKeyReceipt {
            route: ssh_route(&project.0),
            ready: true,
        })
    );
    store.retire_forge_key(&another_outpost).unwrap();
    assert_eq!(offer(&project.0, "o2", &another_outpost.public_key), None);
    assert_eq!(
        store.forge_keys(&project.0).unwrap(),
        [
            ForgeKey {
                forge_id: Some(42),
                ..new
            },
            ForgeKey {
                revoking: true,
                ..another_outpost
            },
        ]
    );
}

fn project_removal_waits_for_revocation(store: &impl Registry, id: &str) {
    assert!(matches!(
        store.remove_project(id),
        Err(Error::ProjectForgeKeys)
    ));
}

fn forge_keys_retire_with_routing_and_guard_project_removal(store: &(impl Registry + People)) {
    use jidoka_auth::Access;

    let admins = [("forge".to_owned(), "root".to_owned())];
    let mut row = ssh_project("widgets");
    store.set_project(&row, None).unwrap();
    let (admin, writer, project) = merge_access(store);
    let id = &project.0;
    let ssh = ssh_route(id);
    let token = Sealed {
        key: "wrapping key".to_owned(),
        wrapped: vec![1],
        nonce: vec![0; 12],
        ciphertext: vec![2],
        last_four: "WXYZ".to_owned(),
    };
    let read = || store.project_ssh_for_outpost(id, "o1", &admins).unwrap();
    let offer = |key: &str| store.offer_forge_key(id, "o1", key, &admins).unwrap();
    assert_eq!(read(), None);
    assert_eq!(offer("before route"), None);
    store
        .set_project_with_ssh(&row, Some(&token), Some(&ssh))
        .unwrap();
    row.close_on_completion = true;
    store.set_project(&row, None).unwrap();
    assert_eq!(read(), Some(ssh.clone()));
    assert_eq!(
        store
            .project_ssh_for_outpost(id, "unknown", &admins)
            .unwrap(),
        None
    );
    assert_eq!(
        offer("first public key"),
        Some(ForgeKeyReceipt {
            route: ssh.clone(),
            ready: false,
        })
    );
    let keys = store.forge_keys(id).unwrap();

    let mut wrong = row.clone();
    "acme/other".clone_into(&mut wrong.repo);
    assert!(matches!(
        store.set_project_with_ssh(&wrong, None, None),
        Err(Error::ProjectRepository)
    ));
    assert_eq!(read(), Some(ssh.clone()));
    assert_eq!(store.forge_keys(id).unwrap(), keys);
    project_removal_waits_for_revocation(store, id);
    let token_name = jidoka_factory_store::project_token(id);
    let stored_token = || store.secret(&token_name).unwrap();
    assert_eq!(stored_token(), Some(token.clone()));

    let change_access = |access| {
        store
            .change_directory(&admins, 2, "change Access", &mut |directory| {
                directory.grant(admin, &project, writer, access)
            })
            .unwrap();
    };
    change_access(Access::Read);
    assert_eq!(read(), None);
    assert_eq!(offer("not a writer"), None);
    assert!(store.forge_keys(id).unwrap()[0].revoking);
    change_access(Access::Write);
    assert_eq!(offer("first public key"), None);
    offer("second public key").unwrap();
    store
        .change_directory(&admins, 3, "unregister Outpost", &mut |directory| {
            directory.remove_outpost(writer, "o1")
        })
        .unwrap();
    assert_eq!(read(), None);
    assert!(
        store
            .forge_keys(id)
            .unwrap()
            .into_iter()
            .all(|key| key.revoking)
    );

    store
        .change_directory(&admins, 4, "register Outpost", &mut |directory| {
            directory.register_outpost(writer, "o1")
        })
        .unwrap();
    offer("third public key").unwrap();
    store.set_project_with_ssh(&row, None, None).unwrap();
    assert_eq!(store.project_ssh(id).unwrap(), None);
    assert_eq!(offer("no route"), None);
    store.set_project_with_ssh(&row, None, Some(&ssh)).unwrap();
    assert_eq!(offer("third public key"), None);
    project_removal_waits_for_revocation(store, id);
    assert_eq!(stored_token(), Some(token));
    for key in store.forge_keys(id).unwrap() {
        assert!(key.revoking);
        store.forget_forge_key(&key).unwrap();
    }
    assert!(store.remove_project(id).unwrap());
    assert_eq!(stored_token(), None);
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

    let mut again = project("widgets", "acme/widgets", "");
    "https://FORGE.example:443/".clone_into(&mut again.url);
    again.close_on_completion = false;
    store.set_project(&again, None).unwrap();
    let kept = store.projects().unwrap();
    assert_eq!(kept[1].url, "https://forge.example");
    assert!(!kept[1].close_on_completion);
    assert_eq!(kept[1].token_last_four, "WXYZ");
    refuses_project_rebinding(store, &again, &sealed("k2", "ABCD"));
    assert_eq!(store.projects().unwrap(), kept);
    assert_eq!(
        store.secret("project/widgets/token").unwrap(),
        Some(sealed("k1", "WXYZ"))
    );
    // The repository of one Project is not another's.
    assert!(
        store
            .set_project(&project("clash", "acme/widgets", ""), None)
            .is_err()
    );
    assert_eq!(store.projects().unwrap().len(), 2);

    rotates_project_secrets(
        store,
        &again,
        &project("gadgets", "acme/gadgets", ""),
        sealed,
    );

    assert!(store.remove_project("widgets").unwrap());
    assert_eq!(store.secret("project/widgets/token").unwrap(), None);
    assert!(!store.remove_project("widgets").unwrap());
    assert!(matches!(
        store.set_project(&project("widgets", "acme/mirror", ""), None),
        Err(Error::ProjectRepository)
    ));
    assert_eq!(store.projects().unwrap().len(), 1);
    store.set_project(&again, None).unwrap();
    assert_eq!(store.projects().unwrap()[1].repo, "acme/widgets");
}

fn rotates_project_secrets(
    store: &impl Registry,
    widgets: &ProjectRow,
    gadgets: &ProjectRow,
    sealed: impl Fn(&str, &str) -> Sealed,
) {
    store.set_project(gadgets, Some(&sealed("k2", ""))).unwrap();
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
        .set_project(widgets, Some(&sealed("k1", "WXYZ")))
        .unwrap();
    store.set_project(gadgets, Some(&sealed("k1", ""))).unwrap();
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
}

fn refuses_project_rebinding(store: &impl Registry, existing: &ProjectRow, token: &Sealed) {
    for (forge, url, repo) in [
        ("gitea", "https://forge.example", "acme/widgets"),
        ("forgejo", "https://forge.example/mirror", "acme/widgets"),
        ("forgejo", "https://mirror.example", "acme/widgets"),
        ("forgejo", "https://forge.example", "acme/mirror"),
    ] {
        let other = ProjectRow {
            forge: forge.to_owned(),
            url: url.to_owned(),
            repo: repo.to_owned(),
            ..existing.clone()
        };
        assert!(matches!(
            store.set_project(&other, Some(token)),
            Err(Error::ProjectRepository)
        ));
    }
}

fn a_project_with_work_and_no_known_repository_cannot_be_bound(
    store: &(impl Registry + Intents + People + Store),
) {
    use jidoka_auth::{Account, ProjectId};

    let intent = merge_intent("merge-unbound", "head");
    store.record_intent(&intent).unwrap();
    let pipeline = jidoka_domain::pipeline::dev();
    let advance = Advance {
        issue: "gadgets#1".to_owned(),
        course: CourseRow::of("dev", &pipeline, &Course::begin(&pipeline)),
        next: None,
        close: false,
        decision: None,
    };
    store.advance("o1", 0, Some(&advance), 10).unwrap();
    let issue = Issue {
        project: "sprockets".to_owned(),
        number: 1,
        title: "a registered issue".to_owned(),
    };
    store
        .adopt_issue(&issue, "triage", worker("triage-sprockets-1"), 11)
        .unwrap();
    let admins = [("forgejo".to_owned(), "root".to_owned())];
    store
        .change_directory(&admins, 12, "adopt a Project", &mut |directory| {
            let admin = directory.forge_sign_in(
                &Account {
                    forge: "forgejo".to_owned(),
                    id: "1".to_owned(),
                    username: "root".to_owned(),
                },
                12,
            )?;
            directory.adopt(admin, &ProjectId("cogs".to_owned()))
        })
        .unwrap();
    for id in ["widgets", "gadgets", "sprockets", "cogs"] {
        let project = ProjectRow {
            id: id.to_owned(),
            forge: "forgejo".to_owned(),
            url: "https://forge.example".to_owned(),
            repo: "acme/mirror".to_owned(),
            close_on_completion: true,
            token_last_four: String::new(),
        };
        assert!(matches!(
            store.set_project(&project, None),
            Err(Error::ProjectRepository)
        ));
    }
    assert_eq!(store.projects().unwrap(), []);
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
    "https://github.com".clone_into(&mut github.url);
    github.issuer = None;
    github.pkce = false;
    store.set_sign_in_forge(&github, None).unwrap();
    "https://github-web.example".clone_into(&mut github.url);
    github.api = Some("https://API.GITHUB.com:443/".to_owned());
    store.set_sign_in_forge(&github, None).unwrap();
    let wrong_api = ForgeRow {
        api: Some("https://other.example".to_owned()),
        ..github.clone()
    };
    assert!(matches!(
        store.set_sign_in_forge(&wrong_api, None),
        Err(Error::ForgeAuthority)
    ));
    assert_eq!(
        store.sign_in_forges().unwrap(),
        [github.clone(), forge("work", "WXYZ")]
    );
    assert_eq!(
        store.secret("forge/work/client_secret").unwrap(),
        Some(sealed("WXYZ"))
    );

    // Without a secret the one a Forge had is kept; equivalent endpoint spelling is allowed.
    let mut again = forge("work", "");
    "https://GITLAB.example:443/".clone_into(&mut again.url);
    "def".clone_into(&mut again.client_id);
    store.set_sign_in_forge(&again, None).unwrap();
    let kept = store.sign_in_forges().unwrap();
    assert_eq!(kept[1].client_id, "def");
    assert_eq!(kept[1].secret_last_four, "WXYZ");

    let other = ForgeRow {
        url: "https://gitlab.example/another-instance".to_owned(),
        ..again.clone()
    };
    let other_kind = ForgeRow {
        kind: "forgejo".to_owned(),
        ..again.clone()
    };
    for changed in [&other, &other_kind] {
        assert!(matches!(
            store.set_sign_in_forge(changed, Some(&sealed("ABCD"))),
            Err(Error::ForgeAuthority)
        ));
    }
    assert_eq!(
        store.secret("forge/work/client_secret").unwrap(),
        Some(sealed("WXYZ"))
    );

    // Removing a Forge forgets its secret, not the authority of its name.
    assert!(store.remove_sign_in_forge("work").unwrap());
    assert_eq!(store.secret("forge/work/client_secret").unwrap(), None);
    assert!(!store.remove_sign_in_forge("work").unwrap());
    assert_eq!(store.sign_in_forges().unwrap(), [github]);
    let identity = store
        .forge_identities()
        .unwrap()
        .into_iter()
        .find(|identity| identity.name == "work")
        .unwrap();
    assert_eq!(identity.kind, again.kind);
    assert_eq!(identity.url, again.url);
    assert_eq!(identity.api, again.api);
    assert!(matches!(
        store.set_sign_in_forge(&other, Some(&sealed("ABCD"))),
        Err(Error::ForgeAuthority)
    ));
    store
        .set_sign_in_forge(&again, Some(&sealed("ABCD")))
        .unwrap();
    assert_eq!(store.sign_in_forges().unwrap()[1].secret_last_four, "ABCD");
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

fn installation(seq: u64, worker: &str, worktree: u64, outcome: &str) -> Event {
    Event {
        seq,
        at: 2,
        kind: "provisioned".to_owned(),
        body: format!(
            r#"{{"kind":"provisioned","worker":"{worker}","attempt":"{seq:032x}","worktree":"{worktree:064x}","host":"h","agent":"","revision":0,"tool":"{worker}-tool","version":"1.0.0","file":".mise/conf.d/{worker}.toml","outcome":"{outcome}","duration_ms":900}}"#
        ),
    }
}

fn a_replacement_in_another_worktree_cannot_clear_the_original_fault(
    store: &(impl Store + Messages + Failures + Fleet),
) {
    pin_for_preparation(store, "1.2.3", 1);
    store.set_hosts("o1", &[("h".to_owned(), 2)]).unwrap();
    let issue = key("widgets#1");
    store.place(&issue, worker("first"), 1).unwrap();
    store.bind(&worker("first"), "o1", "h").unwrap();
    let mut invalid = installation(1, "first", 1, "install_failed");
    invalid.body = invalid.body.replace(".mise/conf.d", "../elsewhere");
    assert!(matches!(
        store.accept_events("o1", &[invalid]),
        Err(Error::Malformed(_))
    ));
    assert_eq!(store.held("o1").unwrap(), 0);
    let report = |seq, name, tree, result| {
        store
            .accept_events("o1", &[installation(seq, name, tree, result)])
            .unwrap();
    };
    report(1, "first", 1, "install_failed");
    let id = store.failures(None, true, FailureId(0), 10).unwrap()[0].0;
    store.supersede(&issue, worker("next"), 3).unwrap();
    store.bind(&worker("next"), "o1", "h").unwrap();
    let waiting = || {
        store.current_workers().unwrap()[0]
            .preparation
            .as_ref()
            .unwrap()
            .failure
    };
    assert_eq!(waiting(), None);
    report(2, "next", 2, "install_failed");
    assert_eq!(waiting(), Some(id));
    report(3, "next", 2, "installed");
    assert_eq!(waiting(), None);
    assert_eq!(store.failure(id).unwrap().unwrap().standing, Standing::Open);
    let notices = store
        .inbox(Some("widgets"), &Inbox::Human, false, MessageId(0), 10)
        .unwrap();
    assert!(notices[0].1.body.contains(".mise/conf.d/first.toml"));
    assert!(!notices[0].1.body.contains("next.toml"));
    report(4, "next", 1, "withdrawn");
    assert_eq!(
        store.failure(id).unwrap().unwrap().standing,
        Standing::Resolved(Resolution::Cleared)
    );
}

fn only_the_current_freehand_prerequisite_can_report_an_install_failure(
    store: &(impl Store + Messages + Failures),
) {
    let pins = [AgentKind::Freehand, AgentKind::Codex].map(|kind| jidoka_factory_store::AgentPin {
        agent: kind.name().to_owned(),
        tool: kind.mise_tool().to_owned(),
        version: "1.2.3".to_owned(),
    });
    store.set_agent_pins(&pins, 1).unwrap();
    let revision = store.agent_pins().unwrap().revision;
    let report = |seq, agent: &str, revision: i64, tool: &str, version: &str, outcome: &str| {
        let event = Event {
            seq,
            at: 2,
            kind: "provisioned".to_owned(),
            body: format!(
                r#"{{"kind":"provisioned","host":"h","agent":"{agent}","revision":{revision},"tool":"{tool}","version":"{version}","outcome":"{outcome}","duration_ms":900}}"#
            ),
        };
        store.accept_events("o1", &[event]).unwrap();
    };
    report(
        1,
        "freehand",
        revision - 1,
        "uv",
        "0.14.0",
        "install_failed",
    );
    report(2, "codex", revision, "uv", "0.14.0", "install_failed");
    report(3, "freehand", revision, "uv", "0.14.1", "install_failed");
    report(4, "freehand", revision, "other", "0.14.0", "install_failed");
    report(5, "freehand", revision, "uv", "0.14.0", "cli_failed");
    assert_eq!(
        store.failures(None, true, FailureId(0), 10).unwrap().len(),
        0
    );
    report(6, "freehand", revision, "uv", "0.14.0", "install_failed");
    let waiting = || store.provisioning_failure("o1", "freehand").unwrap();
    let id = waiting().unwrap();
    let notices = store
        .inbox(
            None,
            &Inbox::Outpost("o1".to_owned()),
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert!(notices[0].1.body.contains("uv@0.14.0"));
    report(7, "freehand", revision, "uv", "0.14.0", "installed");
    assert_eq!(waiting(), Some(id));
    report(
        8,
        "freehand",
        revision,
        "pipx:freehand-ai",
        "1.2.3",
        "installed",
    );
    assert_eq!(waiting(), None);
}

fn installation_failures_share_a_host_but_not_project_diagnostics(
    store: &(impl Store + Messages + Failures + Fleet),
) {
    store
        .set_agent_pins(
            &[jidoka_factory_store::AgentPin {
                agent: "codex".to_owned(),
                tool: "codex".to_owned(),
                version: "1.2.3".to_owned(),
            }],
            1,
        )
        .unwrap();
    store.set_hosts("o1", &[("h".to_owned(), 3)]).unwrap();
    for project in ["widgets", "gadgets"] {
        let w = worker(project);
        store
            .place(&key(&format!("{project}#1")), w.clone(), 1)
            .unwrap();
        store.bind(&w, "o1", "h").unwrap();
    }
    let waiting_on = |name| {
        store
            .current_workers()
            .unwrap()
            .into_iter()
            .find(|current| current.worker == worker(name))
            .unwrap()
            .preparation
            .unwrap()
            .failure
    };
    let alerts = |project, inbox| {
        store
            .inbox(project, &inbox, false, MessageId(0), 10)
            .unwrap()
    };
    let reports = [
        installation(1, "widgets", 1, "install_failed"),
        installation(2, "gadgets", 2, "install_failed"),
    ];
    store.accept_events("o2", &reports).unwrap();
    store.accept_events("o1", &reports).unwrap();
    store.accept_events("o1", &reports).unwrap();
    let failures = store.failures(None, true, FailureId(0), 10).unwrap();
    assert_eq!(failures.len(), 1);
    let (id, fault) = &failures[0];
    assert_eq!(fault.kind, "install_failed");
    assert_eq!(fault.subject.thing, Thing::Host);
    assert_eq!(fault.subject.seen_by, None);
    assert_eq!(fault.events, 2);
    let outpost = Inbox::Outpost("o1".to_owned());
    let owner = alerts(None, outpost.clone());
    assert_eq!(owner.len(), 1);
    assert!(owner[0].1.body.contains("widgets.toml"));
    assert!(owner[0].1.body.contains("gadgets.toml"));
    for (project, other) in [("widgets", "gadgets"), ("gadgets", "widgets")] {
        assert_eq!(waiting_on(project), Some(*id));
        assert_eq!(
            store
                .project_failures(project, true, FailureId(0), 10)
                .unwrap(),
            failures
        );
        assert_private_alerts(store, *id, project, other);
    }
    store
        .accept_events("o1", &[installation(3, "widgets", 1, "installed")])
        .unwrap();
    assert_eq!(waiting_on("widgets"), None);
    assert_eq!(waiting_on("gadgets"), Some(*id));
    assert_eq!(
        store.failure(*id).unwrap().unwrap().standing,
        Standing::Open
    );
    let owner = alerts(None, outpost.clone());
    assert!(!owner[0].1.body.contains("widgets.toml"));
    assert!(owner[0].1.body.contains("gadgets.toml"));
    store
        .accept_events("o1", &[installation(4, "gadgets", 2, "withdrawn")])
        .unwrap();
    assert_eq!(
        store.failure(*id).unwrap().unwrap().standing,
        Standing::Resolved(Resolution::Cleared)
    );
    assert_eq!(alerts(None, outpost).len(), 0);
    assert_eq!(alerts(Some("gadgets"), Inbox::Coordinator).len(), 0);
    assert_eq!(alerts(Some("widgets"), Inbox::Human).len(), 0);
}

fn assert_private_alerts(store: &impl Messages, id: FailureId, project: &str, other: &str) {
    for inbox in [Inbox::Human, Inbox::Coordinator] {
        let messages = store
            .inbox(Some(project), &inbox, false, MessageId(0), 10)
            .unwrap();
        assert_eq!(messages.len(), 1);
        let alert = &messages[0].1;
        assert_eq!(alert.failure, Some(id));
        assert!(alert.body.contains(&format!("{project}.toml")));
        assert!(alert.body.contains(&format!("{project}-tool@1.0.0")));
        assert!(!alert.body.contains(other));
    }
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
        .advance("o1", 0, Some(&step(deciding("polish"), true)), 10)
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

fn pin_for_preparation(store: &impl Store, version: &str, at: i64) {
    let kind = AgentKind::ClaudeCode;
    let pin = jidoka_factory_store::AgentPin {
        agent: kind.name().to_owned(),
        tool: kind.mise_tool().to_owned(),
        version: version.to_owned(),
    };
    store.set_agent_pins(&[pin], at).unwrap();
}

fn preparation_requires_the_claim_host_and_current_pin(store: &(impl Store + Fleet)) {
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_store::{Advertisement, Preparation};

    let kind = AgentKind::ClaudeCode;
    let ad = Advertisement {
        revision: Some(1),
        kinds: vec![kind.name().to_owned()],
        hosts: Some(vec![("a".to_owned(), 1, None), ("b".to_owned(), 1, None)]),
        ..Advertisement::default()
    };
    pin_for_preparation(store, "1.2.3", 1);
    assert!(store.advertise("o1", &ad).unwrap());
    let worker_id = worker("w1");
    let command = store.place(&key("i1"), worker_id.clone(), 2).unwrap();
    store.bind(&worker_id, "o1", "a").unwrap();
    let begin = Preparation {
        worker: &worker_id,
        command,
        attempt: "af",
        agent: kind.name(),
        revision: 1,
        action: Action::Begin,
    };
    let prepare = |request, at| store.prepare_worker("o1", &request, &|| at).unwrap();
    assert_eq!(prepare(begin, 3), None);
    assert!(
        store
            .claim_for("o1", command, Some(&claim_target(kind)), None, true, 4)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    assert_eq!(store.prepare_worker("o2", &begin, &|| 5).unwrap(), None);
    assert_eq!(
        prepare(
            Preparation {
                command: CommandId(command.0 + 1),
                ..begin
            },
            5
        ),
        None
    );
    assert_eq!(prepare(Preparation { agent: "", ..begin }, 5), None);
    let admitted = prepare(begin, 5).unwrap();
    assert_eq!(admitted.host, "a");
    assert_eq!(prepare(begin, 6), Some(admitted));
    check_authorization(store, begin, ad);
}

fn check_authorization(
    store: &(impl Store + Fleet),
    begin: jidoka_factory_store::Preparation<'_>,
    mut ad: jidoka_factory_store::Advertisement,
) {
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_store::Preparation;
    let worker_id = begin.worker;
    let prepare = |request, at| store.prepare_worker("o1", &request, &|| at).unwrap();
    let authorize = Preparation {
        action: Action::Authorize,
        ..begin
    };
    assert_eq!(
        prepare(
            Preparation {
                attempt: "ba",
                ..authorize
            },
            7
        ),
        None
    );
    assert_eq!(
        prepare(
            Preparation {
                agent: "",
                ..authorize
            },
            7
        ),
        None
    );
    store.bind(worker_id, "o1", "b").unwrap();
    assert_eq!(prepare(authorize, 8), None);
    store.bind(worker_id, "o1", "a").unwrap();
    pin_for_preparation(store, "1.2.4", 9);
    assert_eq!(prepare(authorize, 10), None);
    ad.revision = Some(2);
    assert!(store.advertise("o1", &ad).unwrap());
    assert_eq!(
        prepare(
            Preparation {
                revision: 2,
                ..authorize
            },
            11
        ),
        None
    );
    let retry = Preparation {
        revision: 2,
        attempt: "be",
        ..begin
    };
    assert_eq!(prepare(retry, 12), None);
    assert!(
        prepare(
            Preparation {
                action: Action::Abandon,
                ..begin
            },
            13
        )
        .is_some()
    );
    assert!(prepare(retry, 14).is_some());
    store.supersede(&key("i1"), worker("w2"), 15).unwrap();
    assert_eq!(
        prepare(
            Preparation {
                action: Action::Authorize,
                ..retry
            },
            16
        ),
        None
    );
}

fn only_confirmed_launch_ends_the_preparation_wait(store: &(impl Store + Fleet)) {
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_store::{Advertisement, Preparation};

    let ad = Advertisement {
        revision: Some(0),
        explicit_program: true,
        hosts: Some(vec![("a".to_owned(), 1, None)]),
        ..Advertisement::default()
    };
    assert!(store.advertise("o1", &ad).unwrap());
    let worker_id = worker("w1");
    let command = store.place(&key("i1"), worker_id.clone(), 1).unwrap();
    store.bind(&worker_id, "o1", "a").unwrap();
    assert!(
        store
            .claim_for("o1", command, None, None, true, 2)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    let step = |attempt, action, at| {
        store
            .prepare_worker(
                "o1",
                &Preparation {
                    worker: &worker_id,
                    command,
                    attempt,
                    agent: "",
                    revision: 0,
                    action,
                },
                &|| at,
            )
            .unwrap()
    };
    let current = || store.current_workers().unwrap().pop().unwrap();
    assert!(current().preparation.is_some());
    let deadline = step("aa", Action::Begin, 3).unwrap().deadline;
    assert_eq!(step("aa", Action::Started, 4), None);
    assert_eq!(step("aa", Action::Authorize, deadline), None);
    store.expire_preparations(deadline + 1).unwrap();
    assert!(current().preparation.unwrap().timed_out);
    assert_eq!(
        step("aa", Action::Authorize, deadline - 1),
        None,
        "clock rollback cannot reopen an expired attempt"
    );
    assert_eq!(step("bb", Action::Begin, deadline + 2), None);
    assert!(step("aa", Action::Abandon, deadline + 3).is_some());
    assert!(step("aa", Action::Abandon, deadline + 4).is_some());
    assert!(current().preparation.is_some());
    let retry = step("bb", Action::Begin, deadline + 5).unwrap();
    assert!(!current().preparation.unwrap().timed_out);
    assert_eq!(step("bb", Action::Authorize, deadline + 6), Some(retry));
    let late = step("bb", Action::Authorize, deadline + 7)
        .unwrap()
        .deadline;
    let withdrawn = Advertisement {
        revision: Some(0),
        ..Advertisement::default()
    };
    assert!(store.advertise("o1", &withdrawn).unwrap());
    assert_eq!(step("bb", Action::Authorize, deadline + 8), None);
    store.expire_preparations(late).unwrap();
    assert_eq!(step("bb", Action::Authorize, late + 1), None);
    assert_eq!(step("aa", Action::Started, late + 2), None);
    assert!(step("bb", Action::Started, late + 3).is_some());
    assert!(step("bb", Action::Started, late + 4).is_some());
    assert_eq!(current().preparation, None);
    assert_eq!(current().heard, Some(late + 3));
    assert!(store.advertise("o1", &ad).unwrap());
    assert_eq!(step("bb", Action::Begin, late + 5), None);
    assert_eq!(step("aa", Action::Begin, late + 6), None);
    assert!(step("cc", Action::Begin, late + 7).is_some());
    assert_eq!(step("bb", Action::Started, late + 8), None);
    assert!(current().preparation.is_some());
    assert_eq!(
        kinds(store)
            .iter()
            .filter(|kind| *kind == "preparation_timed_out")
            .count(),
        2
    );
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
        host: Some(host.to_owned()),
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

    let retry = worker("retry");
    let replacement = store.supersede(&key("i2"), retry.clone(), 4).unwrap();
    assert_eq!(store.routed_to(replacement).unwrap().as_deref(), Some("o2"));
    assert_eq!(ids("o2", third.0, 10), [replacement]);
    assert_eq!(ids("o1", third.0, 10), []);
    assert!(store.bound().unwrap().contains(&Bound {
        worker: retry,
        outpost: "o2".to_owned(),
        host: Some("a".to_owned()),
    }));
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

fn merge_intent(id: &str, head: &str) -> ForgeIntent {
    ForgeIntent {
        id: id.to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::Merge,
        target: "42".to_owned(),
        visible_id: VisibleId::from_u32(0x00A1_B2C3),
        body: head.to_owned(),
        decided_at: 10,
        completed_at: None,
    }
}

/// Verify that two connections to the same store cannot both record a merge decision at one revision.
///
/// # Panics
/// When the store commits both decisions or fails to keep the winning Intent.
pub fn competing_merge_decisions(first: &(impl Merges + Intents), second: &impl Merges) {
    let issue = "widgets#1";
    let intent_a = merge_intent("merge-a", "head-a");
    let intent_b = merge_intent("merge-b", "head-b");
    let next_a = first.merge_progress(issue).unwrap();
    let next_b = second.merge_progress(issue).unwrap();
    let start = std::sync::Barrier::new(2);
    let decide = |store: &dyn Merges, mut next: MergeProgress, intent: &ForgeIntent| {
        next.intent = Some(intent.id.clone());
        next.number = Some(42);
        start.wait();
        store
            .save_merge(
                issue,
                &next,
                MergeEffect {
                    record: Some(intent),
                    ..MergeEffect::default()
                },
                10,
            )
            .unwrap()
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| decide(first, next_a, &intent_a));
        let b = scope.spawn(|| decide(second, next_b, &intent_b));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a, b);
    let winner = if a { intent_a } else { intent_b };
    assert_eq!(
        first.merge_progress(issue).unwrap().intent.as_deref(),
        Some(winner.id.as_str())
    );
    assert_eq!(first.pending_intents("widgets").unwrap(), [winner]);
}

/// Verify that independent clients exclude reconciliation only for the claimed issue.
///
/// # Panics
/// When the same issue can be claimed twice, or a claim survives dropping its guard.
#[expect(
    clippy::disallowed_methods,
    reason = "PostgreSQL releases the session lock after observing the disconnect, without notifying this client. Pace the bounded reacquisition check instead of opening sessions in a tight loop."
)]
pub fn merge_claims_are_exclusive(first: &impl Merges, second: &impl Merges) {
    let claim = first.try_lock_merge("widgets#1").unwrap().unwrap();
    claim.check().unwrap();
    let mut contender = second.try_lock_merge("widgets#1").unwrap();
    assert!(contender.is_none());
    assert!(second.try_lock_merge("widgets#2").unwrap().is_some());
    drop(claim);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while contender.is_none() {
        assert!(std::time::Instant::now() < deadline, "claim survived drop");
        std::thread::sleep(std::time::Duration::from_millis(10));
        contender = second.try_lock_merge("widgets#1").unwrap();
    }
    contender.unwrap().check().unwrap();
}

fn merge_intents_change_only_with_the_current_revision(store: &(impl Merges + Intents + Store)) {
    let issue = "widgets#1";
    let first = merge_intent("merge-a", "head-a");
    let second = merge_intent("merge-b", "head-b");
    let mut next = store.merge_progress(issue).unwrap();
    next.number = Some(42);
    next.intent = Some(first.id.clone());
    next.wait = Some("Required check is pending".to_owned());
    let record = |intent| MergeEffect {
        record: Some(intent),
        ..MergeEffect::default()
    };
    assert!(store.save_merge(issue, &next, record(&first), 10).unwrap());
    assert_eq!(store.unfinished_merges("widgets").unwrap(), [issue]);
    assert_eq!(
        store.unfinished_merges("other").unwrap(),
        Vec::<String>::new()
    );

    next.intent = Some(second.id.clone());
    assert!(!store.save_merge(issue, &next, record(&second), 11).unwrap());
    assert_eq!(store.intent_by_id(&second.id).unwrap(), None);

    let mut held = store.merge_progress(issue).unwrap();
    assert_eq!(held.intent.as_deref(), Some(first.id.as_str()));
    assert!(!held.receipt);
    held.receipt = true;
    assert!(
        store
            .save_merge(issue, &held, MergeEffect::default(), 11)
            .unwrap()
    );
    let held = store.merge_progress(issue).unwrap();
    assert_eq!(held.intent.as_deref(), Some(first.id.as_str()));
    assert!(held.receipt);
    assert_eq!(held.wait_since, Some(10));
    next.version = held.version;
    store
        .save_merge(
            issue,
            &next,
            MergeEffect {
                retire: Some("missing"),
                ..record(&second)
            },
            12,
        )
        .unwrap_err();
    assert_eq!(store.intent_by_id(&second.id).unwrap(), None);
    assert_eq!(store.merge_progress(issue).unwrap(), held);

    assert!(
        store
            .save_merge(
                issue,
                &next,
                MergeEffect {
                    retire: Some(&first.id),
                    ..record(&second)
                },
                13,
            )
            .unwrap()
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), [second]);
    assert_eq!(store.intent_by_id(&first.id).unwrap(), Some(first));
    let mut next = store.merge_progress(issue).unwrap();
    assert_eq!(next.wait_since, Some(10));
    assert!(!next.receipt);
    next.wait = Some("Guarded path approval needed".to_owned());
    assert!(
        store
            .save_merge(issue, &next, MergeEffect::default(), 14)
            .unwrap()
    );
    assert_eq!(store.merge_progress(issue).unwrap().wait_since, Some(14));
    assert!(
        kinds(store)
            .iter()
            .any(|kind| kind == "merge_intent_retired")
    );
}

fn confirming_an_unindexed_legacy_intent_keeps_completion_scheduled(
    store: &(impl Merges + Intents),
) {
    let issue = "widgets#1";
    let intent = merge_intent("merge-mr:widgets:1", "head-a");
    store.record_intent(&intent).unwrap();
    assert_eq!(
        store.unfinished_merges("widgets").unwrap(),
        Vec::<String>::new()
    );
    let progress = store.merge_progress(issue).unwrap();
    assert!(
        store
            .save_merge(
                issue,
                &progress,
                MergeEffect {
                    complete: Some(&intent.id),
                    ..MergeEffect::default()
                },
                15
            )
            .unwrap()
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    assert_eq!(store.unfinished_merges("widgets").unwrap(), [issue]);
}

fn merge_confirmation_advances_the_course_and_completes_the_intent(
    store: &(impl Merges + Intents + Store + Fleet + jidoka_factory_store::Findings),
) {
    let issue = "widgets#1";
    let pipeline = jidoka_domain::pipeline::dev();
    let mut course = Course::begin(&pipeline);
    let reviewed = accept_replacement_review(store, issue, &pipeline, &mut course);
    let mut advance = reviewed.clone();
    let stored = store.course(issue).unwrap().unwrap();
    assert!(
        stored
            .definition
            .is_factory_merge(&StepName("merge".to_owned()))
    );

    let intent = merge_intent("merge-a", "head-a");
    let progress = MergeProgress {
        number: Some(42),
        intent: Some(intent.id.clone()),
        wait: Some("Awaiting Forge confirmation".to_owned()),
        ..MergeProgress::default()
    };
    assert!(
        store
            .save_merge(
                issue,
                &progress,
                MergeEffect {
                    record: Some(&intent),
                    ..MergeEffect::default()
                },
                11,
            )
            .unwrap()
    );
    course.merge_done(&pipeline, MergeOutcome::Merged).unwrap();
    advance.course = CourseRow::of("dev", &pipeline, &course);
    advance.close = true;
    let mut next = store.merge_progress(issue).unwrap();
    next.finalized = true;
    next.intent = None;
    next.wait = None;
    assert!(
        store
            .save_merge(
                issue,
                &next,
                MergeEffect {
                    complete: Some(&intent.id),
                    advance: Some(&advance),
                    ..MergeEffect::default()
                },
                12,
            )
            .unwrap()
    );
    assert_eq!(
        store
            .intent_by_id(&intent.id)
            .unwrap()
            .unwrap()
            .completed_at,
        Some(12)
    );
    assert_eq!(
        store.unfinished_merges("widgets").unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(store.merge_progress(issue).unwrap().wait_since, None);
    assert_stale_review_cannot_resurrect_merge(store, &advance.course, &reviewed);
}

fn accept_replacement_review(
    store: &(impl Store + Fleet + jidoka_factory_store::Findings),
    issue: &str,
    pipeline: &Pipeline,
    course: &mut Course,
) -> Advance {
    for outcome in ["planned", "done"] {
        course.done(pipeline, &Outcome(outcome.to_owned())).unwrap();
    }
    let reviewer = Key {
        issue: issue.to_owned(),
        role: "reviewer".to_owned(),
    };
    let review = CourseRow::of("dev", pipeline, course);
    let mut advance = Advance {
        issue: issue.to_owned(),
        course: review.clone(),
        next: Some((reviewer.role.clone(), worker("reviewer-1"))),
        close: false,
        decision: None,
    };
    store.advance("outpost", 0, Some(&advance), 9).unwrap();
    let done = |seq, worker| Event {
        kind: "agent_done".to_owned(),
        body: format!(r#"{{"worker":"{worker}","outcome":"approved"}}"#),
        ..event(seq)
    };
    store
        .accept_events(
            "outpost",
            &[
                done(1, "reviewer-1"),
                done(2, "reviewer-2"),
                done(3, "reviewer-2"),
            ],
        )
        .unwrap();
    course
        .done(pipeline, &Outcome("approved".to_owned()))
        .unwrap();
    advance.course = CourseRow::of("dev", pipeline, course);
    advance.next = None;

    // The Driver prepared the Advance while reviewer-1 was current. Replacement does not move the Course.
    store
        .set_hosts("outpost", &[("host".to_owned(), 1)])
        .unwrap();
    store
        .bind(&worker("reviewer-1"), "outpost", "host")
        .unwrap();
    store
        .supersede(&reviewer, worker("reviewer-2"), 10)
        .unwrap();
    store
        .bind(&worker("reviewer-2"), "outpost", "host")
        .unwrap();
    assert!(
        !store
            .advance_with_findings("outpost", 1, Some(&advance), None, None, 10)
            .unwrap()
    );
    assert_eq!(store.course(issue).unwrap(), Some(review));
    assert_eq!(store.done_decision("outpost", 1).unwrap(), Some(false));
    assert!(
        store
            .advance_with_findings("outpost", 2, Some(&advance), None, None, 10)
            .unwrap()
    );
    assert_eq!(store.done_decision("outpost", 2).unwrap(), Some(true));
    advance
}

fn only_the_reviewing_outpost_can_authorize_a_head(
    store: &(impl Store + Fleet + People + jidoka_factory_store::Findings),
    bound: bool,
) {
    use jidoka_factory_store::{AcceptedHead, FindingsCommit};

    let (_, writer, _) = merge_access(store);
    store
        .change_directory(&[], 3, "register another Outpost", &mut |directory| {
            directory.register_outpost(writer, "o2")
        })
        .unwrap();
    let issue = "widgets#1";
    let pipeline = jidoka_domain::pipeline::dev();
    let mut course = Course::begin(&pipeline);
    for outcome in ["planned", "done"] {
        course
            .done(&pipeline, &Outcome(outcome.to_owned()))
            .unwrap();
    }
    let review = CourseRow::of("dev", &pipeline, &course);
    let worker = worker("review-worker");
    let mut advance = Advance {
        issue: issue.to_owned(),
        course: review.clone(),
        next: Some(("reviewer".to_owned(), worker.clone())),
        close: false,
        decision: None,
    };
    store.advance("o1", 0, Some(&advance), 10).unwrap();
    if bound {
        store.set_hosts("o1", &[("host".to_owned(), 1)]).unwrap();
        store.bind(&worker, "o1", "host").unwrap();
    } else {
        let start = store.commands_after(0, 10).unwrap()[0].id;
        assert!(store.claim("o1", start, 11).unwrap().unwrap().claim.granted);
        assert!(store.claim("o2", start, 12).unwrap().is_none());
        assert!(store.claim("o1", start, 13).unwrap().unwrap().claim.granted);
    }

    course
        .done(&pipeline, &Outcome("approved".to_owned()))
        .unwrap();
    advance.course = CourseRow::of("dev", &pipeline, &course);
    advance.next = None;
    let head = AcceptedHead {
        sha: "a".repeat(40),
        tree: "b".repeat(40),
        evidence: vec!["check-1".to_owned()],
    };
    let done = Event {
        kind: "agent_done".to_owned(),
        body: format!(
            r#"{{"worker":"{}","outcome":"approved","head_sha":"{}","evidence_json":"[\"check-1\"]"}}"#,
            worker.0, head.sha
        ),
        ..event(1)
    };
    let findings = FindingsCommit {
        accepted_head: Some(head.clone()),
        ..FindingsCommit::default()
    };
    let submit = |outpost| {
        store
            .accept_events(outpost, std::slice::from_ref(&done))
            .unwrap();
        store
            .advance_with_findings(outpost, 1, Some(&advance), Some(&findings), None, 14)
            .unwrap()
    };

    assert!(!submit("o2"));
    assert_eq!(store.done_decision("o2", 1).unwrap(), Some(false));
    assert_eq!(store.course(issue).unwrap(), Some(review));
    assert_eq!(store.accepted_head(issue, 3).unwrap(), None);
    assert!(submit("o1"));
    assert_eq!(store.done_decision("o1", 1).unwrap(), Some(true));
    assert_eq!(store.course(issue).unwrap(), Some(advance.course));
    assert_eq!(store.accepted_head(issue, 3).unwrap(), Some(head));
}

fn assert_stale_review_cannot_resurrect_merge(
    store: &(impl Merges + Store + jidoka_factory_store::Findings),
    completed: &CourseRow,
    reviewed: &Advance,
) {
    use jidoka_domain::finding::Severity;
    use jidoka_factory_store::{AcceptedHead, FindingsCommit, NewFinding};

    let issue = reviewed.issue.as_str();
    let findings = FindingsCommit {
        new_findings: vec![NewFinding {
            issue: issue.to_owned(),
            step: "review".to_owned(),
            role: "reviewer".to_owned(),
            categories: vec!["correctness".to_owned()],
            severity: Severity::Major,
            location: "src/lib.rs:10".to_owned(),
            problem: "Missing check".to_owned(),
            fix: "Validate input".to_owned(),
            blocking: true,
        }],
        accepted_head: Some(AcceptedHead {
            sha: "stale-head".to_owned(),
            tree: "tree".to_owned(),
            evidence: vec![],
        }),
        ..FindingsCommit::default()
    };
    let before = kinds(store);
    // Both Drivers computed this Advance at review, before another Driver and the merge won.
    // The first uses the same Event again; the second holds the next Event for the old visit.
    for (seq, accepted) in [(2, true), (3, false)] {
        assert!(
            !store
                .advance_with_findings("outpost", seq, Some(reviewed), Some(&findings), None, 13)
                .unwrap()
        );
        assert_eq!(store.driven("outpost").unwrap(), seq);
        assert_eq!(store.done_decision("outpost", seq).unwrap(), Some(accepted));
        assert_eq!(store.course(issue).unwrap().as_ref(), Some(completed));
        assert!(store.merge_progress(issue).unwrap().finalized);
        assert_eq!(store.open_findings(issue, None).unwrap(), Vec::new());
        assert_eq!(store.accepted_head(issue, 3).unwrap(), None);
        assert_eq!(kinds(store), before);
    }
}

fn merge_progress_keeps_the_decision_and_check_deadline_across_waits(
    store: &(impl Merges + Messages),
) {
    let issue = "widgets#1";
    let next = MergeProgress {
        wait: Some("waiting for required checks".to_owned()),
        check_wait: Some(MergeCheckWait {
            head: "head-a".to_owned(),
            since: 9,
        }),
        returns: vec![
            MergeReturn {
                head: "head-a".to_owned(),
                reasons: vec!["failed checks".to_owned(), "rebase".to_owned()],
                finding: None,
            },
            MergeReturn {
                head: "head-b".to_owned(),
                reasons: vec!["rebase".to_owned()],
                finding: None,
            },
            MergeReturn {
                head: "head-b".to_owned(),
                reasons: vec!["blocking Finding #42".to_owned()],
                finding: Some(42),
            },
        ],
        ..MergeProgress::default()
    };
    let message = NewMergeRequest {
        body: "Choose what to do next",
        head: "head-a",
        purpose: &MergeDecisionPurpose::ChecksTimeout,
    };
    let request = || MergeEffect {
        request: Some(&message),
        ..MergeEffect::default()
    };
    store
        .save_merge(
            issue,
            &next,
            MergeEffect {
                complete: Some("missing intent"),
                ..request()
            },
            10,
        )
        .unwrap_err();
    let inbox = || {
        store
            .inbox(
                Some("widgets"),
                &Inbox::Coordinator,
                false,
                MessageId(0),
                10,
            )
            .unwrap()
    };
    assert_eq!(inbox(), Vec::<(MessageId, Message)>::new());
    assert_eq!(
        store.merge_progress(issue).unwrap(),
        MergeProgress::default()
    );

    assert!(store.save_merge(issue, &next, request(), 11).unwrap());
    assert!(!store.save_merge(issue, &next, request(), 12).unwrap());
    let mut held = store.merge_progress(issue).unwrap();
    let decision = held.decision.clone().unwrap();
    assert_eq!(decision.head, "head-a");
    assert_eq!(decision.purpose, MergeDecisionPurpose::ChecksTimeout);
    let messages = inbox();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0, decision.message);
    assert_eq!(messages[0].1.kind, Kind::DecisionRequest);
    assert_eq!(messages[0].1.body, "Choose what to do next");

    held.wait = Some("Forge unavailable".to_owned());
    assert!(
        store
            .save_merge(issue, &held, MergeEffect::default(), 15)
            .unwrap()
    );
    let read = store.merge_progress(issue).unwrap();
    assert_eq!(read.wait_since, Some(15));
    assert_eq!(
        store.merge_waits("widgets").unwrap(),
        [(issue.to_owned(), "Forge unavailable".to_owned())]
    );
    assert_eq!(store.merge_waits("other").unwrap(), []);
    assert_eq!(read.check_wait, next.check_wait);
    assert_eq!(read.returns, next.returns);
    assert_eq!(read.decision, Some(decision));
}

fn replacing_a_merge_decision_supersedes_its_open_messages(store: &(impl Merges + Messages)) {
    let issue = "widgets#1";
    let save_request = |progress: &MergeProgress, request: &NewMergeRequest<'_>, at| {
        assert!(
            store
                .save_merge(
                    issue,
                    progress,
                    MergeEffect {
                        request: Some(request),
                        ..MergeEffect::default()
                    },
                    at,
                )
                .unwrap()
        );
        store.merge_progress(issue).unwrap()
    };
    let first = save_request(
        &MergeProgress::default(),
        &NewMergeRequest {
            body: "Resolve the conflict",
            head: "head-a",
            purpose: &MergeDecisionPurpose::Conflict,
        },
        10,
    );
    let old = first.conflict.as_ref().unwrap().message;
    let escalation = store.escalate(old, "Needs a person", 11).unwrap();
    let purpose = MergeDecisionPurpose::Return(vec!["check lint failed".to_owned()]);
    let second = save_request(
        &first,
        &NewMergeRequest {
            body: "Review the return",
            head: "head-b",
            purpose: &purpose,
        },
        12,
    );
    let decision = second.decision.as_ref().unwrap();
    assert_eq!(decision.head, "head-b");
    assert_eq!(decision.purpose, purpose);
    assert_eq!(second.conflict, first.conflict);
    for id in [old, escalation] {
        assert_eq!(store.message(id).unwrap().unwrap().state, State::Open);
    }
    let mut without_conflict = second.clone();
    without_conflict.conflict = None;
    assert!(
        store
            .save_merge(issue, &without_conflict, MergeEffect::default(), 13)
            .unwrap()
    );
    assert_eq!(
        store.merge_progress(issue).unwrap().decision.as_ref(),
        Some(decision)
    );
    for id in [old, escalation] {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            State::Closed(None)
        );
    }

    store
        .reply(decision.message, Replier::Coordinator, None, "retry", 13)
        .unwrap();
    let mut next = store.merge_progress(issue).unwrap();
    next.decision = None;
    assert!(
        store
            .save_merge(issue, &next, MergeEffect::default(), 14)
            .unwrap()
    );
    assert_eq!(
        store.message(decision.message).unwrap().unwrap().state,
        State::Closed(Some((Replier::Coordinator, "retry".to_owned())))
    );
}

fn merge_handoffs_deduplicate_by_subject(store: &(impl Merges + Messages + Store)) {
    for (project, number, head, check, body) in [
        ("widgets", 42, "a", "lint", "Approve lint"),
        ("widgets", 42, "a", "lint", "A different description"),
        ("widgets", 42, "a", "tests", "Approve tests"),
        ("widgets", 42, "b", "lint", "Approve lint"),
        ("widgets", 43, "a", "lint", "Approve lint"),
        ("other", 42, "a", "lint", "Approve lint"),
    ] {
        store
            .ensure_check_handoff(project, number, head, check, body, 10)
            .unwrap();
    }
    for (issue, subject, body) in [
        ("widgets#1", "settings", "Select merge settings"),
        ("widgets#1", "settings", "A different description"),
        ("widgets#1", "branch", "Restore the branch"),
        ("widgets#2", "settings", "Select merge settings"),
    ] {
        store
            .ensure_merge_handoff(issue, subject, body, 12)
            .unwrap();
    }
    let events = kinds(store);
    assert_eq!(
        events
            .iter()
            .filter(|kind| *kind == "checks_awaiting_approval")
            .count(),
        5
    );
    let messages = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    let mut handoffs = messages
        .iter()
        .map(|(id, message)| {
            assert_eq!(message.kind, Kind::Handoff);
            (
                store.message_extras(*id).unwrap().head,
                message.body.as_str(),
            )
        })
        .collect::<Vec<_>>();
    handoffs.sort_unstable();
    assert_eq!(
        handoffs,
        [
            (None, "Restore the branch"),
            (None, "Select merge settings"),
            (None, "Select merge settings"),
            (Some("a".to_owned()), "Approve lint"),
            (Some("a".to_owned()), "Approve lint"),
            (Some("a".to_owned()), "Approve tests"),
            (Some("b".to_owned()), "Approve lint"),
        ]
    );

    let original = messages
        .iter()
        .find(|(_, message)| message.body == "Restore the branch")
        .unwrap()
        .0;
    assert!(
        store
            .save_merge(
                "widgets#1",
                &store.merge_progress("widgets#1").unwrap(),
                MergeEffect {
                    retire_handoffs: &["branch"],
                    ..MergeEffect::default()
                },
                13,
            )
            .unwrap()
    );
    assert_eq!(
        store.message(original).unwrap().unwrap().state,
        State::Closed(None)
    );
    assert!(!store.has_merge_handoff("widgets#1", "branch").unwrap());
    assert!(store.has_merge_handoff("widgets#1", "settings").unwrap());
    for (id, message) in &messages {
        if *id != original {
            assert_eq!(store.message(*id).unwrap().as_ref(), Some(message));
        }
    }

    store
        .ensure_merge_handoff("widgets#1", "branch", "The branch vanished again", 14)
        .unwrap();
    store
        .ensure_merge_handoff("widgets#1", "branch", "Duplicate report", 15)
        .unwrap();
    let open = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    assert_eq!(open.len(), messages.len());
    let (fresh, _) = open
        .iter()
        .find(|(_, message)| message.body == "The branch vanished again")
        .unwrap();
    assert_ne!(*fresh, original);
}

fn check_handoffs_retire_only_obsolete_requests(store: &(impl Merges + Messages)) {
    for (project, number, head, check) in [
        ("widgets", 42, "a", "old-head"),
        ("widgets", 42, "b", "lint"),
        ("widgets", 42, "b", "tests"),
        ("widgets", 42, "b", "manual"),
        ("widgets", 43, "b", "other-request"),
        ("other", 42, "b", "other-project"),
    ] {
        store
            .ensure_check_handoff(project, number, head, check, check, 10)
            .unwrap();
    }
    let open = |project| {
        store
            .inbox(Some(project), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
    };
    let messages = open("widgets");
    let id = |body| messages.iter().find(|(_, m)| m.body == body).unwrap().0;
    let state = |id| store.message(id).unwrap().unwrap().state;
    let other_project = open("other")[0].0;
    let unlinked = store
        .record_checks_awaiting_approval("widgets", "b", &["lint".to_owned()], "lint", 11)
        .unwrap();
    let manual = id("manual");
    assert!(matches!(
        store.reply(manual, Replier::Person, None, "no head", 12),
        Err(Error::Message(MessageRefusal::StaleHead))
    ));
    assert!(matches!(
        store.reply_for_head(manual, Replier::Person, None, Some("a"), "stale head", 12),
        Err(Error::Message(MessageRefusal::StaleHead))
    ));
    assert!(matches!(
        store.reply_for_head(
            manual,
            Replier::Coordinator,
            None,
            Some("b"),
            "not a person",
            12
        ),
        Err(Error::Message(MessageRefusal::NotYours))
    ));
    let replied = store
        .reply_for_head(
            manual,
            Replier::Person,
            None,
            Some("b"),
            "approved on Forge",
            12,
        )
        .unwrap();
    assert_eq!(replied.closed, Vec::<MessageId>::new());
    assert_eq!(replied.delivered, None);
    assert_eq!(
        store.message_extras(manual).unwrap().follow_ups,
        ["approved on Forge"]
    );

    store
        .retire_check_handoffs("widgets", 42, Some("b"), None, 13)
        .unwrap();
    assert_eq!(state(id("old-head")), State::Closed(None));
    assert_eq!(state(id("lint")), State::Open);

    let awaiting = ["tests".to_owned(), "manual".to_owned()];
    store
        .retire_check_handoffs("widgets", 42, Some("b"), Some(&awaiting), 14)
        .unwrap();
    assert_eq!(state(id("lint")), State::Closed(None));
    assert_eq!(state(id("tests")), State::Open);
    store
        .ensure_check_handoff("widgets", 42, "b", "manual", "repeat manual", 15)
        .unwrap();
    let still_open = open("widgets");
    assert!(still_open.iter().any(|(id, _)| *id == manual));
    assert!(still_open.iter().all(|(_, m)| m.body != "repeat manual"));

    store
        .ensure_check_handoff("widgets", 42, "b", "lint", "lint again", 16)
        .unwrap();
    let recurring = open("widgets")
        .into_iter()
        .find(|(_, m)| m.body == "lint again")
        .unwrap()
        .0;
    assert_ne!(recurring, id("lint"));

    store
        .retire_check_handoffs("widgets", 42, None, None, 17)
        .unwrap();
    assert_eq!(state(recurring), State::Closed(None));
    assert_eq!(state(id("tests")), State::Closed(None));
    assert_eq!(state(manual), State::Closed(None));
    for untouched in [id("other-request"), other_project, unlinked] {
        assert_eq!(state(untouched), State::Open);
    }
}

fn merge_access(
    store: &impl People,
) -> (
    jidoka_auth::UserId,
    jidoka_auth::UserId,
    jidoka_auth::ProjectId,
) {
    use jidoka_auth::{Access, Account, ProjectId};

    let admins = [("forge".to_owned(), "root".to_owned())];
    let account = |name: &str| Account {
        forge: "forge".to_owned(),
        id: name.to_owned(),
        username: name.to_owned(),
    };
    let project = ProjectId("widgets".to_owned());
    let mut users = None;
    store
        .change_directory(&admins, 1, "set up Project Access", &mut |directory| {
            let admin = directory.forge_sign_in(&account("root"), 1)?;
            directory.invite(admin, "forge", "writer", 100)?;
            let writer = directory.forge_sign_in(&account("writer"), 2)?;
            directory.adopt(admin, &project)?;
            directory.grant(admin, &project, writer, Access::Write)?;
            directory.register_outpost(writer, "o1")?;
            users = Some((admin, writer));
            Ok(())
        })
        .unwrap();
    let (admin, writer) = users.unwrap();
    (admin, writer, project)
}

fn merge_return_advance(store: &impl Store, issue: &str, worker: WorkerId) -> (CourseRow, Advance) {
    let pipeline = jidoka_domain::pipeline::dev();
    let mut course = Course::begin(&pipeline);
    for outcome in ["planned", "done", "approved"] {
        course
            .done(&pipeline, &Outcome(outcome.to_owned()))
            .unwrap();
    }
    let at_merge = CourseRow::of("dev", &pipeline, &course);
    store
        .advance(
            "outpost",
            0,
            Some(&Advance {
                issue: issue.to_owned(),
                course: at_merge.clone(),
                next: None,
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    course
        .merge_done(&pipeline, MergeOutcome::ReturnToDevelopment)
        .unwrap();
    let advance = Advance {
        issue: issue.to_owned(),
        course: CourseRow::of("dev", &pipeline, &course),
        next: Some(("developer".to_owned(), worker)),
        close: false,
        decision: None,
    };
    (at_merge, advance)
}

fn merge_return_and_worker_binding_commit_together(
    store: &(impl Merges + Store + People + Fleet + Messages),
    hostless: bool,
) {
    use jidoka_auth::Access;

    let (admin, writer, project) = merge_access(store);
    let issue = "widgets#1";
    let binding = MergeWorkerBinding {
        worker: worker("w1"),
        outpost: "o1".to_owned(),
        host: (!hostless).then(|| "h1".to_owned()),
        kind: AgentKind::ClaudeCode,
        fast_after: 0,
    };
    let (at_merge, advance) = merge_return_advance(store, issue, binding.worker.clone());
    let note = "Required check lint failed. Fix it and push the updated branch.";
    let effect = || MergeEffect {
        advance: Some(&advance),
        binding: Some(&binding),
        worker_note: Some(note),
        ..MergeEffect::default()
    };
    let inbox = || {
        store
            .inbox(
                Some("widgets"),
                &Inbox::Agent {
                    issue: issue.to_owned(),
                    role: "developer".to_owned(),
                },
                false,
                MessageId(0),
                10,
            )
            .unwrap()
    };
    let next = MergeProgress::default();
    let hosts = [("h1".to_owned(), 1)];
    let available: &[_] = if hostless { &[] } else { &hosts };
    let unavailable: &[_] = if hostless { &hosts } else { &[] };
    store.set_hosts(&binding.outpost, available).unwrap();
    let set_access = |access| {
        store
            .change_directory(&[], 11, "change writer Access", &mut |directory| {
                directory.grant(admin, &project, writer, access)
            })
            .unwrap();
    };

    set_access(Access::Read);
    assert!(!store.save_merge(issue, &next, effect(), 12).unwrap());
    set_access(Access::Write);
    store.set_hosts(&binding.outpost, unavailable).unwrap();
    assert!(!store.save_merge(issue, &next, effect(), 13).unwrap());
    store.set_hosts(&binding.outpost, available).unwrap();
    store
        .save_merge(
            issue,
            &next,
            MergeEffect {
                retire: Some("missing intent"),
                ..effect()
            },
            14,
        )
        .unwrap_err();
    assert_eq!(store.course(issue).unwrap(), Some(at_merge));
    assert_eq!(store.merge_progress(issue).unwrap(), next);
    assert_eq!(store.bound().unwrap(), Vec::<Bound>::new());
    assert_eq!(store.commands_after(0, 10).unwrap(), Vec::<Stored>::new());
    assert_eq!(inbox(), Vec::<(MessageId, Message)>::new());

    assert!(store.save_merge(issue, &next, effect(), 15).unwrap());
    let notes = inbox();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].1.kind, Kind::Reply);
    assert_eq!(notes[0].1.body, note);
    assert_eq!(store.course(issue).unwrap(), Some(advance.course));
    let routed = store.commands_for(&binding.outpost, 0, 10).unwrap();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].worker, binding.worker);
    assert_eq!(
        store.commands_for("o2", 0, 10).unwrap(),
        Vec::<Stored>::new()
    );
    assert_eq!(
        store.routed_to(routed[0].id).unwrap().as_deref(),
        Some(binding.outpost.as_str())
    );
    assert_eq!(
        store.bound().unwrap(),
        [Bound {
            worker: binding.worker,
            outpost: binding.outpost,
            host: binding.host,
        }]
    );
}

fn a_host_must_still_have_room_for_the_returning_worker(
    store: &(impl Merges + Store + People + Fleet),
) {
    merge_access(store);
    let issue = "widgets#1";
    let (at_merge, advance) = merge_return_advance(store, issue, worker("returning"));
    let binding = MergeWorkerBinding {
        worker: worker("returning"),
        outpost: "o1".to_owned(),
        host: Some("h1".to_owned()),
        kind: AgentKind::ClaudeCode,
        fast_after: 5,
    };
    let next = MergeProgress::default();
    let save = |at| {
        store
            .save_merge(
                issue,
                &next,
                MergeEffect {
                    advance: Some(&advance),
                    binding: Some(&binding),
                    ..MergeEffect::default()
                },
                at,
            )
            .unwrap()
    };

    let h1 = [("h1".to_owned(), 1)];
    store.set_hosts("o1", &h1).unwrap();
    let earlier = worker("already working");
    store.place(&key("widgets#2"), earlier.clone(), 10).unwrap();
    store.bind(&earlier, "o1", "h1").unwrap();
    assert!(!save(11));
    store.hear(&earlier, 12, Some(i64::MAX)).unwrap();

    store.set_fault("o1", "h1", Some(13)).unwrap();
    assert!(!save(19));
    store.set_fault("o1", "h1", None).unwrap();
    let vitals = jidoka_factory_store::HostVitals {
        avail_ram_mb: Some(1),
        ..jidoka_factory_store::HostVitals::default()
    };
    store
        .set_hosts_with_vitals("o1", &[("h1".to_owned(), 1, Some(vitals))])
        .unwrap();
    assert!(!save(20));
    assert_eq!(store.course(issue).unwrap(), Some(at_merge));

    store
        .set_hosts_with_vitals("o1", &[("h1".to_owned(), 1, None)])
        .unwrap();
    store.set_fault("o1", "h1", Some(21)).unwrap();
    assert!(save(26));
    assert_eq!(store.course(issue).unwrap(), Some(advance.course));
}

fn a_review_refresh_requires_current_access_and_an_eligible_slot(
    store: &(impl Store + People + Fleet),
) {
    use jidoka_auth::Access;
    use jidoka_factory_store::OutpostPlacement;

    let (admin, writer, project) = merge_access(store);
    let issue = "widgets#1";
    let key = Key {
        issue: issue.to_owned(),
        role: "reviewer".to_owned(),
    };
    let current = worker("old review");
    let replacement = worker("fresh review");
    let pipeline = jidoka_domain::pipeline::dev();
    let mut course = Course::begin(&pipeline);
    for outcome in ["planned", "done"] {
        course
            .done(&pipeline, &Outcome(outcome.to_owned()))
            .unwrap();
    }
    let review = CourseRow::of("dev", &pipeline, &course);
    let advance = Advance {
        issue: issue.to_owned(),
        course: review.clone(),
        next: Some((key.role.clone(), current.clone())),
        close: false,
        decision: None,
    };
    store.advance("o1", 0, Some(&advance), 10).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 1)]).unwrap();
    store.bind(&current, "o1", "h1").unwrap();
    let original = store.commands_for("o1", 0, 10).unwrap().pop().unwrap();
    let kind = AgentKind::Codex;
    let advertised = [kind.name().to_owned()];
    store.set_kinds("o1", &advertised).unwrap();
    let placement = OutpostPlacement {
        outpost: "o1",
        host: None,
        kind,
        fast_after: 0,
    };
    let refresh = |at| store.refresh_worker(&key, &current, &replacement, &review, placement, at);
    let mut stale = CourseRow::of("dev", &pipeline, &Course::begin(&pipeline));
    let refresh_stale = |course: &CourseRow| {
        store.refresh_worker(&key, &current, &replacement, course, placement, 11)
    };
    assert!(!refresh_stale(&stale).unwrap());
    stale.state = CourseState::Completed;
    assert!(!refresh_stale(&stale).unwrap());
    let access = |grant| {
        store
            .change_directory(&[], 11, "change writer Access", &mut |directory| {
                directory.grant(admin, &project, writer, grant)
            })
            .unwrap();
    };
    access(Access::Read);
    assert!(matches!(refresh(12), Err(Error::NoHost)));
    access(Access::Write);
    // Losing Access released the unclaimed Worker's binding.
    store.bind(&current, "o1", "h1").unwrap();
    store.set_fault("o1", "h1", Some(13)).unwrap();
    assert!(matches!(refresh(14), Err(Error::NoHost)));
    store.set_fault("o1", "h1", None).unwrap();
    for kinds in [&[][..], &[AgentKind::ClaudeCode.name().to_owned()][..]] {
        store.set_kinds("o1", kinds).unwrap();
        assert!(matches!(refresh(15), Err(Error::NoHost)));
    }
    let claimed = store.claim("o1", original.id, 16).unwrap().unwrap();
    assert!(claimed.claim.granted);
    assert_eq!(store.commands_for("o1", original.id.0, 10).unwrap(), []);
    assert_eq!(store.worker_standing(&replacement).unwrap(), None);
    assert_eq!(store.course(issue).unwrap().as_ref(), Some(&review));

    store.set_kinds("o1", &advertised).unwrap();
    store
        .set_hosts("o1", &[("h0".to_owned(), 1), ("h1".to_owned(), 1)])
        .unwrap();
    assert!(refresh(17).unwrap());
    assert!(store.bound().unwrap().contains(&Bound {
        worker: replacement.clone(),
        outpost: "o1".to_owned(),
        host: Some("h1".to_owned()),
    }));
    assert!(!refresh(18).unwrap());
    let fresh = store.commands_for("o1", original.id.0, 10).unwrap();
    assert_eq!(fresh[0].worker, replacement);
    assert_eq!(store.routed_to(fresh[0].id).unwrap().as_deref(), Some("o1"));

    store.set_hosts("o1", &[]).unwrap();
    let unassigned = worker("review without a named Host");
    assert!(
        store
            .refresh_worker(&key, &replacement, &unassigned, &review, placement, 19)
            .unwrap()
    );
    assert!(store.bound().unwrap().contains(&Bound {
        worker: unassigned,
        outpost: "o1".to_owned(),
        host: None,
    }));
    assert_eq!(store.course(issue).unwrap(), Some(review));
}

fn guarded_handoffs_require_an_explicit_decision_for_the_bound_head(
    store: &(impl Merges + Messages + Store + People),
) {
    let paths = [".wrq.toml".to_owned()];
    let ensure = |head, body, at| {
        store
            .ensure_guarded_handoff("widgets", "widgets#1", 42, head, &paths, body, at)
            .unwrap()
    };
    let first = ensure("head-a", "Guarded path changed", 10);
    assert_eq!(ensure("head-a", "Different text", 11), first);
    let (_, user, _) = merge_access(store);
    let actor = GuardedActor::User(user);
    store
        .follow_up(first.message, Some(user), "Looks fine", 12)
        .unwrap();
    assert!(matches!(
        store.reply_for_head(
            first.message,
            Replier::Person,
            Some(user),
            Some("head-a"),
            "Approved",
            13,
        ),
        Err(Error::Message(MessageRefusal::NotYours))
    ));
    assert!(matches!(
        store.decide_guarded_handoff_as(first.message, "head-b", &actor, true, 14),
        Err(Error::Message(MessageRefusal::StaleHead))
    ));
    assert_eq!(
        store.message(first.message).unwrap().unwrap().state,
        State::Open
    );
    assert!(
        !store
            .guarded_handoff(first.message)
            .unwrap()
            .unwrap()
            .approved
    );

    let replied = store
        .decide_guarded_handoff_as(first.message, "head-a", &actor, true, 15)
        .unwrap();
    assert_eq!(replied.closed, [first.message]);
    assert!(ensure("head-a", "Guarded path changed", 16).approved);
    let second = ensure("head-b", "Guarded path changed", 17);
    assert_ne!(second.message, first.message);
    store
        .decide_guarded_handoff_as(second.message, "head-b", &actor, false, 18)
        .unwrap();
    assert!(!ensure("head-b", "Guarded path changed", 19).approved);
    assert!(matches!(
        store.decide_guarded_handoff_as(second.message, "head-b", &actor, true, 20),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    assert_eq!(
        kinds(store)
            .iter()
            .filter(|kind| *kind == "guarded_handoff_decided")
            .count(),
        2
    );
}

fn guarded_handoff_approval_does_not_transfer_between_path_sets(
    store: &(impl Merges + Messages + Store + People),
) {
    let (_, user, _) = merge_access(store);
    let actor = GuardedActor::User(user);
    let ensure = |paths: &[String], at| {
        store
            .ensure_guarded_handoff(
                "widgets",
                "widgets#1",
                42,
                "head-a",
                paths,
                "Review Guarded paths",
                at,
            )
            .unwrap()
    };
    let original = [".wrq.toml".to_owned(), "mise.toml".to_owned()];
    let first = ensure(&original, 10);
    store
        .decide_guarded_handoff_as(first.message, "head-a", &actor, true, 11)
        .unwrap();
    let reordered = [
        original[1].clone(),
        original[0].clone(),
        original[1].clone(),
    ];
    assert_eq!(ensure(&reordered, 12).message, first.message);
    assert!(ensure(&original, 13).approved);

    let changed = ensure(&original[..1], 14);
    assert_ne!(changed.message, first.message);
    assert!(!changed.approved);
    let restored = ensure(&original, 15);
    assert_ne!(restored.message, first.message);
    assert!(!restored.approved);
    assert_eq!(restored.paths.as_deref(), Some(original.as_slice()));
    assert_eq!(
        store.message(changed.message).unwrap().unwrap().state,
        State::Closed(None)
    );
    assert!(matches!(
        store.decide_guarded_handoff_as(changed.message, "head-a", &actor, true, 16),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    store
        .decide_guarded_handoff_as(restored.message, "head-a", &actor, true, 17)
        .unwrap();
    store
        .clear_guarded_handoff("widgets", 42, "head-a", 18)
        .unwrap();
    assert!(
        !store
            .guarded_handoff(restored.message)
            .unwrap()
            .unwrap()
            .approved
    );
    let after_clear = ensure(&original, 19);
    assert_ne!(after_clear.message, restored.message);
    assert!(!after_clear.approved);
}

fn displaced_guarded_heads_are_retired_without_a_reply(
    store: &(impl Merges + Messages + Store + People),
) {
    let (_, user, _) = merge_access(store);
    let paths = [".wrq.toml".to_owned()];
    let ensure = |project, number, head| {
        store
            .ensure_guarded_handoff(
                project,
                "widgets#1",
                number,
                head,
                &paths,
                "Review Guarded paths",
                10,
            )
            .unwrap()
    };
    let approved = ensure("widgets", 42, "head-a");
    let actor = GuardedActor::User(user);
    store
        .decide_guarded_handoff_as(approved.message, "head-a", &actor, true, 11)
        .unwrap();
    let approval_state = store.message(approved.message).unwrap().unwrap().state;
    let displaced = ensure("widgets", 42, "head-b");
    let current = ensure("widgets", 42, "head-c");
    let other_number = ensure("widgets", 43, "head-b");
    let other_project = ensure("other", 42, "head-b");

    for at in [12, 13] {
        store
            .retire_guarded_heads("widgets", 42, Some("head-c"), at)
            .unwrap();
    }

    assert_eq!(
        store.message(displaced.message).unwrap().unwrap().state,
        State::Closed(None)
    );
    let approval = store.message(approved.message).unwrap().unwrap();
    assert_eq!(approval.state, approval_state);
    assert!(
        !store
            .guarded_handoff(approved.message)
            .unwrap()
            .unwrap()
            .approved
    );
    for preserved in [current, other_number, other_project] {
        assert_eq!(
            store.message(preserved.message).unwrap().unwrap().state,
            State::Open
        );
    }
    assert_eq!(
        kinds(store)
            .iter()
            .filter(|kind| *kind == "guarded_handoff_superseded")
            .count(),
        2
    );
    let returned = ensure("widgets", 42, "head-a");
    assert_ne!(returned.message, approved.message);
    assert!(!returned.approved);
}

fn guarded_handoffs_recheck_access_and_manager_authorization(
    store: &(impl Merges + Messages + Managers + Store + People),
) {
    use jidoka_auth::Access;

    let (admin, user, project) = merge_access(store);
    let ensure = |head| {
        store
            .ensure_guarded_handoff(
                "widgets",
                "widgets#1",
                42,
                head,
                &[".wrq.toml".to_owned()],
                "Guarded path changed",
                10,
            )
            .unwrap()
    };
    let first = ensure("head-a");
    let second = ensure("head-b");
    let decide = |handoff: &jidoka_factory_store::GuardedHandoff, actor: &GuardedActor, at| {
        store.decide_guarded_handoff_as(handoff.message, &handoff.head, actor, true, at)
    };
    let actor = GuardedActor::User(user);
    let set_access = |access| {
        store
            .change_directory(&[], 11, "change writer Access", &mut |directory| {
                directory.grant(admin, &project, user, access)
            })
            .unwrap();
    };
    set_access(Access::Read);
    assert!(matches!(
        decide(&first, &actor, 12),
        Err(Error::GuardedAccess)
    ));
    set_access(Access::Write);

    let ended = merge_manager(store, &project, user, "ended");
    assert!(store.end_request("ended").unwrap());
    assert!(matches!(
        decide(&first, &ended, 15),
        Err(Error::GuardedManager)
    ));
    let live = merge_manager(store, &project, user, "live");
    assert!(matches!(
        decide(&first, &live, 60_013),
        Err(Error::GuardedManager)
    ));
    assert_eq!(
        store.message(first.message).unwrap().unwrap().state,
        State::Open
    );
    assert!(
        !store
            .guarded_handoff(first.message)
            .unwrap()
            .unwrap()
            .approved
    );
    assert!(
        !kinds(store)
            .iter()
            .any(|kind| matches!(kind.as_str(), "guarded_handoff_decided" | "manager_acted"))
    );

    assert_eq!(decide(&second, &live, 17).unwrap().closed, [second.message]);
    assert!(
        store
            .guarded_handoff(second.message)
            .unwrap()
            .unwrap()
            .approved
    );
    let audited: Vec<_> = store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| {
            matches!(
                event.kind.as_str(),
                "guarded_handoff_decided" | "manager_acted"
            )
        })
        .map(|event| (event.at, event.kind))
        .collect();
    assert_eq!(
        audited,
        [
            (17, "guarded_handoff_decided".to_owned()),
            (17, "manager_acted".to_owned())
        ]
    );
}

fn merge_manager(
    store: &impl Managers,
    project: &jidoka_auth::ProjectId,
    user: jidoka_auth::UserId,
    id: &str,
) -> GuardedActor {
    store
        .open_request(&ManagerRequest {
            id: id.to_owned(),
            outpost: "o1".to_owned(),
            projects: vec![project.0.clone()],
            minutes: 1,
            created: 12,
            consent: Consent::Pending,
            taken: false,
        })
        .unwrap();
    assert!(store.answer_request(id, Some(user), 13).unwrap());
    assert!(store.issue_token(id, "o1", id, 14).unwrap());
    GuardedActor::Manager {
        user,
        outpost: "o1".to_owned(),
        authorization_id: id.to_owned(),
    }
}

fn input_comment(id: u64, revision: &str) -> ForgeInputComment {
    ForgeInputComment {
        id,
        revision: revision.to_owned(),
    }
}

fn open_forge_inputs_keep_an_active_course_scheduled_without_progress(
    store: &(impl Merges + Store),
) {
    let issue = "widgets#1";
    let pipeline = jidoka_domain::pipeline::dev();
    let course = Course::begin(&pipeline);
    let advance = Advance {
        issue: issue.to_owned(),
        course: CourseRow::of("dev", &pipeline, &course),
        next: Some(("planner".to_owned(), worker("planner-1"))),
        close: false,
        decision: None,
    };
    store.advance("outpost", 0, Some(&advance), 9).unwrap();
    assert_eq!(
        store.unfinished_merges("widgets").unwrap(),
        Vec::<String>::new()
    );

    let inbox = Inbox::Agent {
        issue: issue.to_owned(),
        role: "planner".to_owned(),
    };
    for (id, source) in [(1, "issue:1"), (2, "issue:2")] {
        assert!(
            store
                .deliver_forge_input(
                    "widgets",
                    issue,
                    source,
                    &input_comment(id, "original"),
                    &[],
                    std::slice::from_ref(&inbox),
                    "Fix it",
                    10,
                    0,
                )
                .unwrap()
        );
    }
    assert_eq!(store.unfinished_merges("widgets").unwrap(), [issue]);
    assert_eq!(
        store.unfinished_merges("other").unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        store.merge_progress(issue).unwrap(),
        MergeProgress::default()
    );

    store
        .retire_missing_forge_inputs(
            "widgets",
            issue,
            "issue:",
            &std::collections::BTreeMap::new(),
            11,
            0,
        )
        .unwrap();
    assert_eq!(
        store.unfinished_merges("widgets").unwrap(),
        Vec::<String>::new()
    );
}

fn forge_inputs_are_delivered_once_per_agent_role(store: &(impl Merges + Messages)) {
    let agent = Inbox::Agent {
        issue: "widgets#1".to_owned(),
        role: "developer".to_owned(),
    };
    let next_agent = Inbox::Agent {
        issue: "widgets#1".to_owned(),
        role: "reviewer".to_owned(),
    };
    let comment = input_comment(90, "original");
    for (inbox, at, delivered) in [
        (&agent, 7, true),
        (&next_agent, 8, true),
        (&next_agent, 9, false),
    ] {
        assert_eq!(
            store
                .deliver_forge_input(
                    "widgets",
                    "widgets#1",
                    "issue",
                    &comment,
                    &[],
                    std::slice::from_ref(inbox),
                    "Earlier comment",
                    at,
                    0,
                )
                .unwrap(),
            delivered
        );
    }
    for inbox in [&agent, &next_agent] {
        let open = store
            .inbox(Some("widgets"), inbox, true, MessageId(0), 10)
            .unwrap();
        assert_eq!(
            open.iter()
                .map(|(_, m)| m.body.as_str())
                .collect::<Vec<_>>(),
            ["Earlier comment"]
        );
    }

    let edited = input_comment(90, "edited");
    for (at, delivered) in [(10, true), (11, false)] {
        assert_eq!(
            store
                .deliver_forge_input(
                    "widgets",
                    "widgets#1",
                    "issue",
                    &edited,
                    &[],
                    std::slice::from_ref(&next_agent),
                    "Updated comment",
                    at,
                    0,
                )
                .unwrap(),
            delivered
        );
    }
    assert_eq!(
        store
            .inbox(Some("widgets"), &agent, true, MessageId(0), 10)
            .unwrap(),
        Vec::new()
    );
    let open = store
        .inbox(Some("widgets"), &next_agent, true, MessageId(0), 10)
        .unwrap();
    assert_eq!(
        open.iter()
            .map(|(_, m)| m.body.as_str())
            .collect::<Vec<_>>(),
        ["Updated comment"]
    );
}

fn forge_inputs_are_delivered_once_per_source_and_routed_inbox(store: &(impl Merges + Messages)) {
    let issue = "widgets#1";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let comment = input_comment(5, "original");
    store
        .deliver_forge_input(
            "widgets",
            issue,
            "issue",
            &comment,
            &[],
            &[Inbox::Coordinator],
            "Fix it",
            9,
            0,
        )
        .unwrap();
    for (source, body, at, delivered) in [
        ("issue", "Fix it", 10, true),
        ("issue", "Edited", 11, false),
        ("merge:42", "Fix it", 12, true),
    ] {
        assert_eq!(
            store
                .deliver_forge_input(
                    "widgets",
                    issue,
                    source,
                    &comment,
                    &[],
                    &routed,
                    body,
                    at,
                    0,
                )
                .unwrap(),
            delivered
        );
    }
    for inbox in &routed {
        let messages = store
            .inbox(Some("widgets"), inbox, false, MessageId(0), 10)
            .unwrap();
        assert_eq!(
            messages
                .iter()
                .map(|(_, m)| (m.kind, m.body.as_str()))
                .collect::<Vec<_>>(),
            [(Kind::Input, "Fix it"), (Kind::Input, "Fix it")]
        );
    }
}

fn changed_forge_input_coverage_requires_a_new_decision(store: &(impl Merges + Messages + People)) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let source = "issue";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let latest = input_comment(5, "original");
    let earlier = input_comment(19, "original");
    let included = input_comment(90, "original");
    let deliver = |earlier: &[ForgeInputComment], body, at| {
        store
            .deliver_forge_input(
                "widgets", issue, source, &latest, earlier, &routed, body, at, 0,
            )
            .unwrap()
    };
    let inbox = |inbox: &Inbox, open_only| {
        store
            .inbox(Some("widgets"), inbox, open_only, MessageId(0), 10)
            .unwrap()
    };

    let original = "Earlier comment\n\nFix it";
    let refreshed = "Earlier comment\n\nNewly included comment\n\nFix it";
    assert!(deliver(std::slice::from_ref(&earlier), original, 10));
    let old = routed.each_ref().map(|route| inbox(route, true)[0].0);
    assert!(deliver(
        &[included.clone(), earlier.clone(), included.clone()],
        refreshed,
        11
    ));
    let covered = [earlier, included];
    assert!(!deliver(&covered, "Same coverage, edited text", 12));

    let fresh = routed.each_ref().map(|route| {
        let messages = inbox(route, false);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].1.state, State::Closed(None));
        assert_eq!(messages[0].1.body, original);
        assert_eq!(messages[1].1.state, State::Open);
        assert_eq!(messages[1].1.body, refreshed);
        (messages[0].0, messages[1].0)
    });
    let actor = GuardedActor::User(writer);
    for ((previous, current), expected) in fresh.into_iter().zip(old) {
        assert_eq!(previous, expected);
        assert_ne!(previous, current);
    }
    assert!(matches!(
        store.resolve_forge_input(old[0], &actor, 13),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    for comment in std::iter::once(&latest).chain(&covered) {
        assert!(!store.forge_input_resolved(issue, source, comment).unwrap());
    }

    store.resolve_forge_input(fresh[0].1, &actor, 14).unwrap();
    for comment in std::iter::once(&latest).chain(&covered) {
        assert!(store.forge_input_resolved(issue, source, comment).unwrap());
    }
    assert!(!deliver(&[], "Already resolved", 15));
    for route in &routed {
        assert_eq!(inbox(route, true), Vec::new());
    }
}

fn open_projected_forge_inputs(store: &impl Messages, body: &str) -> [MessageId; 2] {
    [Inbox::Human, Inbox::Coordinator].map(|inbox| {
        let open = store
            .inbox(Some("widgets"), &inbox, true, MessageId(0), 10)
            .unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1.kind, Kind::Input);
        assert_eq!(open[0].1.body, body);
        open[0].0
    })
}

fn editing_the_latest_forge_input_replaces_the_snapshot(store: &(impl Merges + Messages + People)) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let source = "issue";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let original = input_comment(5, "original");
    let edited = input_comment(5, "edited");
    let deliver = |comment: &ForgeInputComment, body, at| {
        store
            .deliver_forge_input("widgets", issue, source, comment, &[], &routed, body, at, 0)
            .unwrap()
    };

    assert!(deliver(&original, "Fix it", 10));
    let old = open_projected_forge_inputs(store, "Fix it");
    assert!(deliver(&edited, "Fix the retry", 11));
    let fresh = open_projected_forge_inputs(store, "Fix the retry");
    for id in old {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            State::Closed(None)
        );
    }

    let actor = GuardedActor::User(writer);
    assert!(matches!(
        store.resolve_forge_input(old[0], &actor, 12),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    assert!(!store.forge_input_resolved(issue, source, &edited).unwrap());
    store.resolve_forge_input(fresh[0], &actor, 13).unwrap();
    assert!(store.forge_input_resolved(issue, source, &edited).unwrap());
    assert!(
        !store
            .forge_input_resolved(issue, source, &original)
            .unwrap()
    );
}

fn editing_a_resolved_forge_input_requires_a_new_decision(
    store: &(impl Merges + Messages + People),
) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let source = "merge:42";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let original = input_comment(5, "original");
    let edited = input_comment(5, "edited");
    let deliver = |comment: &ForgeInputComment, body, at| {
        store
            .deliver_forge_input("widgets", issue, source, comment, &[], &routed, body, at, 0)
            .unwrap()
    };

    assert!(deliver(&original, "Fix it", 10));
    let old = open_projected_forge_inputs(store, "Fix it");
    let actor = GuardedActor::User(writer);
    store.resolve_forge_input(old[0], &actor, 11).unwrap();
    assert!(
        store
            .forge_input_resolved(issue, source, &original)
            .unwrap()
    );
    assert!(!store.forge_input_resolved(issue, source, &edited).unwrap());
    assert!(!deliver(&original, "Fix it", 12));

    assert!(deliver(&edited, "Fix the retry", 13));
    let fresh = open_projected_forge_inputs(store, "Fix the retry");
    assert!(!store.forge_input_resolved(issue, source, &edited).unwrap());
    store.resolve_forge_input(fresh[0], &actor, 14).unwrap();
    assert!(
        store
            .forge_input_resolved(issue, source, &original)
            .unwrap()
    );
    assert!(store.forge_input_resolved(issue, source, &edited).unwrap());
}

fn editing_earlier_text_and_appending_retires_the_prior_snapshot(
    store: &(impl Merges + Messages + People),
) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let source = "issue";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let earlier = input_comment(90, "initial");
    let edited = input_comment(90, "edited");
    let latest = input_comment(5, "initial");
    let appended = input_comment(12, "initial");
    let deliver = |comment: &ForgeInputComment, earlier: &[ForgeInputComment], body, at| {
        store
            .deliver_forge_input(
                "widgets", issue, source, comment, earlier, &routed, body, at, 0,
            )
            .unwrap()
    };
    assert!(deliver(
        &latest,
        std::slice::from_ref(&earlier),
        "Original A, B",
        10
    ));
    let old = open_projected_forge_inputs(store, "Original A, B");
    assert!(deliver(
        &appended,
        &[edited.clone(), latest],
        "Edited A, B, C",
        11
    ));
    let fresh = open_projected_forge_inputs(store, "Edited A, B, C");
    for id in old {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            State::Closed(None)
        );
    }
    let actor = GuardedActor::User(writer);
    assert!(matches!(
        store.resolve_forge_input(old[0], &actor, 12),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    assert!(!store.forge_input_resolved(issue, source, &edited).unwrap());
    store.resolve_forge_input(fresh[0], &actor, 13).unwrap();
    assert!(store.forge_input_resolved(issue, source, &edited).unwrap());
    assert!(!store.forge_input_resolved(issue, source, &earlier).unwrap());
}

fn deleted_input_is_retired_only_within_its_observed_scope(store: &(impl Merges + Messages)) {
    let issue = "widgets#1";
    let latest = input_comment(5, "present");
    let missing = input_comment(90, "deleted");
    let request = "mr:7:code:t1";
    let other_request = "mr:70:code:t1";
    let issue_source = "issue:1";
    let deliver = |source, coverage: &[ForgeInputComment], body| {
        assert!(
            store
                .deliver_forge_input(
                    "widgets",
                    issue,
                    source,
                    &latest,
                    coverage,
                    &[Inbox::Human],
                    body,
                    10,
                    0,
                )
                .unwrap()
        );
    };
    deliver(
        request,
        std::slice::from_ref(&missing),
        "Removed earlier text",
    );
    deliver(other_request, &[], "A different merge request");
    deliver(issue_source, &[], "Unobserved Issue");
    let observed = [(request.to_owned(), [latest.id].into())].into();
    store
        .retire_missing_forge_inputs("widgets", issue, "mr:7:", &observed, 11, 0)
        .unwrap();
    let open = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
    };
    assert_eq!(
        open()
            .iter()
            .map(|(_, m)| m.body.as_str())
            .collect::<Vec<_>>(),
        ["A different merge request", "Unobserved Issue"]
    );

    assert!(!store.forge_input_resolved(issue, request, &latest).unwrap());
    deliver(request, &[], "Latest text only");
    store
        .retire_missing_forge_inputs(
            "widgets",
            issue,
            "mr:7:",
            &std::collections::BTreeMap::new(),
            12,
            0,
        )
        .unwrap();
    assert_eq!(
        open()
            .iter()
            .map(|(_, m)| m.body.as_str())
            .collect::<Vec<_>>(),
        ["A different merge request", "Unobserved Issue"]
    );
}

fn editing_an_earlier_forge_input_replaces_the_snapshot(store: &(impl Merges + Messages + People)) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let source = "issue";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let latest = input_comment(5, "original");
    let earlier = input_comment(90, "original");
    let edited = input_comment(90, "edited");
    let deliver = |earlier: &ForgeInputComment, body, at| {
        store
            .deliver_forge_input(
                "widgets",
                issue,
                source,
                &latest,
                std::slice::from_ref(earlier),
                &routed,
                body,
                at,
                0,
            )
            .unwrap()
    };

    assert!(deliver(&earlier, "Handle failures\n\nFix it", 10));
    let old = open_projected_forge_inputs(store, "Handle failures\n\nFix it");
    assert!(deliver(&edited, "Handle timeouts\n\nFix it", 11));
    let fresh = open_projected_forge_inputs(store, "Handle timeouts\n\nFix it");
    for id in old {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            State::Closed(None)
        );
    }

    let actor = GuardedActor::User(writer);
    assert!(matches!(
        store.resolve_forge_input(old[0], &actor, 12),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    for comment in [&latest, &earlier, &edited] {
        assert!(!store.forge_input_resolved(issue, source, comment).unwrap());
    }
    store.resolve_forge_input(fresh[0], &actor, 13).unwrap();
    assert!(store.forge_input_resolved(issue, source, &latest).unwrap());
    assert!(store.forge_input_resolved(issue, source, &edited).unwrap());
    assert!(!store.forge_input_resolved(issue, source, &earlier).unwrap());
}

fn resolving_a_forge_input_covers_earlier_comments_in_its_source(
    store: &(impl Merges + Messages + People),
) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let agent_inboxes = ["developer", "reviewer"].map(|role| Inbox::Agent {
        issue: issue.to_owned(),
        role: role.to_owned(),
    });
    let routed = [Inbox::Human, Inbox::Coordinator];
    let latest = input_comment(5, "original");
    let earlier = input_comment(90, "original");
    for (source, comment, covered, inboxes, body, at) in [
        (
            "issue",
            &earlier,
            &[][..],
            &agent_inboxes[..],
            "Earlier comment",
            7,
        ),
        (
            "issue",
            &latest,
            std::slice::from_ref(&earlier),
            &routed[..],
            "Earlier comment\n\nFix it",
            10,
        ),
        (
            "merge:42",
            &latest,
            &[][..],
            &routed[..],
            "Separate input",
            12,
        ),
    ] {
        store
            .deliver_forge_input(
                "widgets", issue, source, comment, covered, inboxes, body, at, 0,
            )
            .unwrap();
    }
    let human = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let message = human[0].0;
    assert!(matches!(
        store.reply(message, Replier::Person, Some(writer), "Fixed", 13),
        Err(Error::Message(_))
    ));
    assert!(matches!(
        store.resolve_forge_input(message, &GuardedActor::User(jidoka_auth::UserId(99)), 14),
        Err(Error::GuardedAccess)
    ));
    assert!(!store.forge_input_resolved(issue, "issue", &latest).unwrap());
    store
        .resolve_forge_input(message, &GuardedActor::User(writer), 15)
        .unwrap();
    assert!(store.forge_input_resolved(issue, "issue", &latest).unwrap());
    assert!(
        store
            .forge_input_resolved(issue, "issue", &earlier)
            .unwrap()
    );
    for inbox in &agent_inboxes {
        assert_eq!(
            store
                .inbox(Some("widgets"), inbox, true, MessageId(0), 10)
                .unwrap(),
            Vec::<(MessageId, Message)>::new()
        );
    }
    assert!(
        !store
            .forge_input_resolved(issue, "merge:42", &latest)
            .unwrap()
    );
}

fn native_forge_resolution_closes_inputs_without_a_factory_decision(
    store: &(impl Merges + Messages + People + Store),
) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let routed = [Inbox::Human, Inbox::Coordinator];
    let first = input_comment(5, "original");
    let latest = input_comment(6, "original");
    for (source, at) in [("issue", 10), ("merge:42", 12)] {
        store
            .deliver_forge_input(
                "widgets",
                issue,
                source,
                &first,
                &[],
                &routed,
                "Fix it",
                at,
                0,
            )
            .unwrap();
    }
    let human = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    store
        .resolve_forge_input(human[0].0, &GuardedActor::User(writer), 15)
        .unwrap();
    store
        .deliver_forge_input(
            "widgets",
            issue,
            "issue",
            &latest,
            &[],
            &routed,
            "Still failing",
            16,
            0,
        )
        .unwrap();
    assert!(!store.forge_input_resolved(issue, "issue", &latest).unwrap());
    for inbox in &routed {
        let open = store
            .inbox(Some("widgets"), inbox, true, MessageId(0), 10)
            .unwrap();
        assert_eq!(open[0].1.body, "Fix it");
        assert_eq!(open[1].1.body, "Still failing");
        assert_eq!(open.len(), 2);
    }

    for at in [17, 18] {
        store
            .resolve_native_forge_input("widgets", issue, "issue", &[5, 6], at, 0)
            .unwrap();
    }
    for inbox in &routed {
        let messages = store
            .inbox(Some("widgets"), inbox, false, MessageId(0), 10)
            .unwrap();
        assert!(matches!(
            &messages[0].1.state,
            State::Closed(Some((Replier::Person, _)))
        ));
        assert_eq!(messages[1].1.state, State::Open);
        assert_eq!(messages[2].1.state, State::Closed(None));
    }
    assert!(!store.forge_input_resolved(issue, "issue", &latest).unwrap());
    let events = kinds(store);
    assert_eq!(
        events
            .iter()
            .filter(|kind| *kind == "input_resolved")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|kind| *kind == "input_resolved_on_forge")
            .count(),
        1
    );
    assert!(
        store
            .deliver_forge_input(
                "widgets",
                issue,
                "issue",
                &latest,
                &[first],
                &routed,
                "Reopened on Forge",
                19,
                0,
            )
            .unwrap()
    );
}

fn withdrawing_forge_inputs_redacts_only_linked_copies(
    store: &(impl Merges + Messages + People + Store),
) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let resolved = input_comment(5, "resolved");
    let still_open = input_comment(6, "unresolved");
    let routed = [
        Inbox::Human,
        Inbox::Coordinator,
        Inbox::Agent {
            issue: issue.to_owned(),
            role: "developer".to_owned(),
        },
        Inbox::Outpost("o1".to_owned()),
    ];
    let actor = GuardedActor::User(writer);
    let inbox = |project, destination, awaiting_only| {
        store
            .inbox(Some(project), destination, awaiting_only, MessageId(0), 20)
            .unwrap()
    };

    let deliver = |source, comment, body, at| {
        store
            .deliver_forge_input("widgets", issue, source, comment, &[], &routed, body, at, 0)
            .unwrap()
    };
    deliver("issue:1", &resolved, "Closed issue comment", 16);
    let closed = inbox("widgets", &Inbox::Human, true)[0].0;
    store.resolve_forge_input(closed, &actor, 17).unwrap();
    let resolution = store.message(closed).unwrap().unwrap().state;
    for (source, body) in [
        ("issue:1", "Open issue comment"),
        ("mr:42:code:t1", "Open MR comment"),
    ] {
        deliver(source, &still_open, body, 18);
    }
    for (project, issue, body) in [
        ("other", issue, "Other Project"),
        ("widgets", "widgets#2", "Other issue"),
    ] {
        store
            .deliver_forge_input(
                project,
                issue,
                "issue:1",
                &input_comment(7, "unchanged"),
                &[],
                &[Inbox::Human],
                body,
                19,
                0,
            )
            .unwrap();
    }
    store
        .send_input("widgets", Inbox::Human, "Unlinked input", 20)
        .unwrap();

    store.withdraw_forge_inputs("widgets", issue, 21).unwrap();
    let epoch = store.forge_input_epoch(issue).unwrap();
    let events = kinds(store);
    store.withdraw_forge_inputs("widgets", issue, 22).unwrap();
    assert!(store.forge_input_epoch(issue).unwrap() > epoch);
    assert_eq!(kinds(store), events);

    let closed_copy = store.message(closed).unwrap().unwrap();
    assert_eq!(closed_copy.state, resolution);
    assert_ne!(closed_copy.body, "Closed issue comment");
    assert!(
        store
            .forge_input_resolved(issue, "issue:1", &resolved)
            .unwrap()
    );
    assert!(
        !store
            .forge_input_resolved(issue, "issue:1", &still_open)
            .unwrap()
    );
    for destination in &routed {
        let history = inbox("widgets", destination, false);
        for (id, message) in &history[..3] {
            assert_eq!(message.body, closed_copy.body);
            assert_ne!(message.state, State::Open);
            assert_eq!(store.message(*id).unwrap().as_ref(), Some(message));
        }
    }
    for (project, bodies) in [
        ("widgets", &["Other issue", "Unlinked input"][..]),
        ("other", &["Other Project"][..]),
    ] {
        assert_eq!(
            inbox(project, &Inbox::Human, true)
                .iter()
                .map(|(_, message)| message.body.as_str())
                .collect::<Vec<_>>(),
            bodies
        );
    }
}

fn public_forge_inputs_are_delivered_again_after_withdrawal(
    store: &(impl Merges + Messages + People),
) {
    let (_, writer, _) = merge_access(store);
    let issue = "widgets#1";
    let source = "mr:42:code:t1";
    let comment = input_comment(5, "original");
    let deliver = |body, at, epoch| {
        store
            .deliver_forge_input(
                "widgets",
                issue,
                source,
                &comment,
                &[],
                &[Inbox::Human, Inbox::Coordinator],
                body,
                at,
                epoch,
            )
            .unwrap()
    };

    let epoch = store.forge_input_epoch(issue).unwrap();
    assert!(deliver("@former-name: Fix it", 16, epoch));
    let old = open_projected_forge_inputs(store, "@former-name: Fix it");
    store.withdraw_forge_inputs("widgets", issue, 17).unwrap();
    let actor = GuardedActor::User(writer);
    assert!(matches!(
        store.resolve_forge_input(old[0], &actor, 18),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    let epoch = store.forge_input_epoch(issue).unwrap();
    assert!(deliver("@current-name: Fix it", 19, epoch));
    let fresh = open_projected_forge_inputs(store, "@current-name: Fix it");
    for (old, fresh) in old.into_iter().zip(fresh) {
        assert_ne!(old, fresh);
        let history = store.message(old).unwrap().unwrap();
        assert_eq!(history.state, State::Closed(None));
        assert_ne!(history.body, "@former-name: Fix it");
        assert_ne!(history.body, "@current-name: Fix it");
    }
    assert!(matches!(
        store.resolve_forge_input(old[0], &actor, 20),
        Err(Error::Message(MessageRefusal::NotOpen))
    ));
    store.resolve_forge_input(fresh[0], &actor, 21).unwrap();
    assert!(store.forge_input_resolved(issue, source, &comment).unwrap());
}

fn a_withdrawal_fences_older_forge_input_snapshots(store: &(impl Merges + Messages + Store)) {
    let project = "widgets";
    let issue = "widgets#1";
    let source = "issue:1";
    let comment = input_comment(5, "original");
    let deliver = |body, at, epoch| {
        store.deliver_forge_input(
            project,
            issue,
            source,
            &comment,
            &[],
            &[Inbox::Human, Inbox::Coordinator],
            body,
            at,
            epoch,
        )
    };
    let stale = store.forge_input_epoch(issue).unwrap();
    assert_eq!(stale, 0);

    store.withdraw_forge_inputs(project, issue, 10).unwrap();
    assert_eq!(kinds(store), Vec::<String>::new());
    assert!(matches!(
        deliver("Stale text", 11, stale),
        Err(Error::StaleForgeInputSnapshot)
    ));

    let epoch = store.forge_input_epoch(issue).unwrap();
    assert!(epoch > stale);
    assert!(deliver("Public text", 12, epoch).unwrap());
    let present = std::collections::BTreeMap::new();
    assert!(matches!(
        store.retire_missing_forge_inputs(project, issue, "issue:", &present, 13, stale),
        Err(Error::StaleForgeInputSnapshot)
    ));
    assert!(matches!(
        store.resolve_native_forge_input(project, issue, source, &[comment.id], 14, stale),
        Err(Error::StaleForgeInputSnapshot)
    ));

    open_projected_forge_inputs(store, "Public text");
    assert_eq!(kinds(store), ["message_sent", "message_sent"]);
}

fn a_directory_change_fences_older_forge_input_snapshots(
    store: &(impl Merges + Messages + People),
) {
    use jidoka_auth::Access;

    let (admin, writer, project) = merge_access(store);
    let issue = "widgets#1";
    let stale = store.forge_input_epoch(issue).unwrap();
    store
        .change_directory(&[], 10, "revoke write Access", &mut |directory| {
            directory.grant(admin, &project, writer, Access::Read)
        })
        .unwrap();
    let comment = input_comment(5, "original");
    assert!(matches!(
        store.deliver_forge_input(
            "widgets",
            issue,
            "issue:1",
            &comment,
            &[],
            &[Inbox::Human],
            "Stale text",
            11,
            stale
        ),
        Err(Error::StaleForgeInputSnapshot)
    ));
    assert!(matches!(
        store.resolve_native_forge_input("widgets", issue, "issue:1", &[comment.id], 12, stale),
        Err(Error::StaleForgeInputSnapshot)
    ));
    assert_eq!(
        store
            .inbox(Some("widgets"), &Inbox::Human, false, MessageId(0), 20)
            .unwrap(),
        Vec::new()
    );
}

fn accepted_heads_belong_to_individual_visits(store: &impl jidoka_factory_store::Findings) {
    use jidoka_factory_store::{AcceptedHead, FindingsCommit};

    let issue = "widgets#1";
    let pipeline = jidoka_domain::pipeline::dev();
    let mut course = Course::begin(&pipeline);
    course
        .done(&pipeline, &Outcome("planned".to_owned()))
        .unwrap();
    let mut accept = |outcome: &str, head: &AcceptedHead| {
        course
            .done(&pipeline, &Outcome(outcome.to_owned()))
            .unwrap();
        let advance = Advance {
            issue: issue.to_owned(),
            course: CourseRow::of("dev", &pipeline, &course),
            next: None,
            close: false,
            decision: None,
        };
        let findings = FindingsCommit {
            accepted_head: Some(head.clone()),
            ..FindingsCommit::default()
        };
        store
            .advance_with_findings("outpost", 0, Some(&advance), Some(&findings), None, 10)
            .unwrap();
    };
    let developed = AcceptedHead {
        sha: "development-head".to_owned(),
        tree: "tree".to_owned(),
        evidence: vec!["job-1".to_owned(), "job-2".to_owned()],
    };
    let reviewed = AcceptedHead {
        sha: "rebased-head".to_owned(),
        ..developed.clone()
    };
    accept("done", &developed);
    accept("approved", &reviewed);
    assert_eq!(store.accepted_head(issue, 1).unwrap(), None);
    assert_eq!(store.accepted_head(issue, 2).unwrap(), Some(developed));
    assert_eq!(store.accepted_head(issue, 3).unwrap(), Some(reviewed));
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
        accepted_head: None,
        post_merge_actions: actions,
        dispute_escalations: vec![("p".to_owned(), "Dispute limit reached".to_owned())],
    };
    store.accept_events("o1", &[event(1)]).unwrap();
    assert!(
        store
            .advance_with_findings("o1", 1, Some(&adv), Some(&commit), None, 20)
            .unwrap()
    );
    assert_eq!(store.driven("o1").unwrap(), 1);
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
