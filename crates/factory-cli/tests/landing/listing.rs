use super::*;
use jidoka_domain::intent::{IntentKind, VisibleId};
use jidoka_factory_store::MergeEffect;

#[test]
fn a_broken_intent_index_reports_reconciliation_trouble_even_with_no_listed_issues() {
    let db = LegacyCourseDb::new("broken-intents");
    let store = db.open();
    rusqlite::Connection::open(db.0.join("factory.db"))
        .unwrap()
        .execute_batch("DROP TABLE forge_intents")
        .unwrap();
    let world = Arc::new(Mutex::new(World {
        open: false,
        ..World::default()
    }));
    let (_, troubles) = poller(&store, &world).poll();
    assert!(
        troubles.iter().any(|trouble| trouble.project == "widgets"
            && trouble.what.contains("merge reconciliation")
            && trouble.what.contains("forge_intents")),
        "{troubles:?}"
    );
    assert_eq!(world.lock().unwrap().opened, 0);
}

#[test]
fn a_migrated_worker_merge_step_needs_a_human_not_a_new_draft() {
    let db = LegacyCourseDb::new("worker-merge");
    rusqlite::Connection::open(db.0.join("factory.db"))
        .unwrap()
        .execute_batch(
            "DELETE FROM course_visits;
            UPDATE courses SET state = 'at', step = 'merge';
            UPDATE pipeline_steps SET step = 'merge', role = 'merger';
            UPDATE pipeline_routes SET step = 'merge', outcome = 'merged';",
        )
        .unwrap();
    let store = db.open();
    let world = Arc::new(Mutex::new(World::default()));
    poll_clean(&poller(&store, &world));
    assert!(store.has_merge_handoff(ISSUE, "legacy-merge-step").unwrap());
    assert_eq!(world.lock().unwrap().opened, 0);
}

#[test]
fn a_merge_visit_waits_for_the_branch_before_opening_a_draft() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    let published = world.lock().unwrap().published.take();
    poll_clean(&poller);
    assert!(
        store
            .merge_progress(ISSUE)
            .unwrap()
            .wait
            .unwrap()
            .contains("published issue branch")
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    world.lock().unwrap().published = published;
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().opened, 1);
}

#[test]
fn a_draft_intent_for_another_branch_is_never_sent() {
    let (store, world, poller) = setup();
    store
        .record_intent(&ForgeIntent {
            id: format!("draft-mr:{ISSUE}"),
            project: "widgets".to_owned(),
            target: "another-issue".to_owned(),
            kind: IntentKind::OpenMergeRequest,
            visible_id: VisibleId::from_u32(19),
            body: serde_json::json!({"base_branch":"main", "title":"Other", "body":"Other issue"})
                .to_string(),
            decided_at: 4,
            completed_at: None,
        })
        .unwrap();
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("different issue branch")),
        "{troubles:?}"
    );
    assert_eq!(world.lock().unwrap().opened, 0);
    assert_eq!(store.pending_intents("widgets").unwrap().len(), 1);
}

#[test]
fn a_recorded_request_whose_source_changed_cannot_be_marked_ready() {
    let (store, world, poller) = setup();
    poll_clean(&poller);
    set_course(&store, &["planned", "done"], HEAD);
    "other".clone_into(&mut world.lock().unwrap().mr.as_mut().unwrap().head_branch);
    poll_clean(&poller);
    assert!(
        store
            .has_merge_handoff(ISSUE, "wrong-source-branch")
            .unwrap()
    );
    assert!(world.lock().unwrap().mr.as_ref().unwrap().draft);
}

#[test]
fn closing_an_issue_during_input_observation_prevents_marking_ready() {
    let (store, world, poller) = setup();
    poll_clean(&poller);
    set_course(&store, &["planned", "done"], HEAD);
    world.lock().unwrap().close_issue_on_input_scan = true;
    poll_clean(&poller);
    assert!(store.has_merge_handoff(ISSUE, "closed-issue").unwrap());
    assert!(world.lock().unwrap().mr.as_ref().unwrap().draft);
    world.lock().unwrap().open = true;
    poll_clean(&poller);
    assert!(!world.lock().unwrap().mr.as_ref().unwrap().draft);
}

fn competing_wait(store: &Arc<Sqlite>) -> Box<dyn FnOnce() + Send> {
    let store = Arc::clone(store);
    Box::new(move || {
        let mut progress = store.merge_progress(ISSUE).unwrap();
        progress.wait = Some("another poll is reconciling".to_owned());
        assert!(
            store
                .save_merge(ISSUE, &progress, MergeEffect::default(), 5)
                .unwrap()
        );
    })
}

#[test]
fn a_stale_draft_reply_cannot_overwrite_progress_and_recovers_without_a_second_write() {
    let (store, world, poller) = setup();
    world.lock().unwrap().before_request_reply = Some(competing_wait(&store));
    let (_, troubles) = poller.poll();
    assert!(
        troubles.iter().any(|trouble| trouble
            .what
            .contains("another poll updated the merge request")),
        "{troubles:?}"
    );
    let progress = store.merge_progress(ISSUE).unwrap();
    assert_eq!(
        progress.wait.as_deref(),
        Some("another poll is reconciling")
    );
    assert!(progress.number.is_none());
    poll_clean(&poller);
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, Some(7));
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    assert_eq!(world.lock().unwrap().opened, 1);
}

#[test]
fn a_different_request_number_is_not_a_merge_candidate() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().wrong_request_number = true;
    let (_, troubles) = poller.poll();
    assert!(
        troubles.iter().any(|trouble| trouble
            .what
            .contains("Forge returned a different merge request")),
        "{troubles:?}"
    );
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, Some(7));
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn an_intent_for_a_different_request_cannot_authorize_dispatch() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    let mut progress = store.merge_progress(ISSUE).unwrap();
    let intent = ForgeIntent {
        id: "land:other".to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::Merge,
        target: "8".to_owned(),
        visible_id: VisibleId::from_u32(3),
        body: serde_json::json!({"expected_head_sha": HEAD, "base_branch": "main", "base": BASE, "method": "squash", "visit": 3}).to_string(),
        decided_at: 4,
        completed_at: None,
    };
    progress.intent = Some(intent.id.clone());
    assert!(
        store
            .save_merge(
                ISSUE,
                &progress,
                MergeEffect {
                    record: Some(&intent),
                    ..MergeEffect::default()
                },
                4
            )
            .unwrap()
    );
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("targets a different merge request")),
        "{troubles:?}"
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_retargeted_open_request_retires_only_the_current_unconfirmed_intent() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().pending_native_merge = true;
    poll_clean(&poller);
    let intent = store.merge_progress(ISSUE).unwrap().intent.unwrap();
    {
        let mut forge = world.lock().unwrap();
        "release".clone_into(&mut forge.mr.as_mut().unwrap().base_branch);
        forge.before_request_reply = Some(competing_wait(&store));
    }
    let (_, troubles) = poller.poll();
    assert!(
        troubles.iter().any(|trouble| trouble
            .what
            .contains("another poll updated the merge Intent")),
        "{troubles:?}"
    );
    assert_eq!(store.merge_progress(ISSUE).unwrap().intent, Some(intent));
    poll_clean(&poller);
    assert!(store.merge_progress(ISSUE).unwrap().intent.is_none());
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    assert!(
        store
            .has_merge_handoff(ISSUE, "wrong-default-branch")
            .unwrap()
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn an_open_snapshot_after_a_receipt_waits_instead_of_resending() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().lose_merge_observation = true;
    assert!(!poller.poll().1.is_empty());
    world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Open;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.receipt);
    assert!(progress.wait.unwrap().contains("Forge accepted the merge"));
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn duplicate_confidential_entries_override_a_shared_listing_and_report_lookup_failure_once() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().pending_native_merge = true;
    poll_clean(&poller);
    {
        let mut forge = world.lock().unwrap();
        forge.conflicting_listing = true;
        forge.lose_request_detail = true;
    }
    let (_, troubles) = poller.poll();
    assert_eq!(troubles.len(), 1, "{troubles:?}");
    assert!(
        troubles
            .first()
            .unwrap()
            .what
            .contains("cannot read recorded merge request")
    );
    world.lock().unwrap().lose_request_detail = false;
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(store.pending_intents("widgets").unwrap().len(), 1);
}

#[test]
fn pending_checks_and_required_rebase_still_apply_with_an_invalid_merge_method() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    {
        let mut forge = world.lock().unwrap();
        forge.merge_settings = Some("ci_mode = 'forge'\nmerge_method = 'unrecognized'");
        forge.required = CheckConclusion::Pending;
    }
    poll_clean(&poller);
    assert!(store.merge_progress(ISSUE).unwrap().check_wait.is_some());
    world.lock().unwrap().up_to_date = false;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.check_wait.is_none());
    assert_eq!(
        progress.returns.first().unwrap().reasons,
        [jidoka_domain::merge::STALE_BRANCH_REASON]
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}
