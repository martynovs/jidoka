//! The Command lifecycle of `jidoka_domain::command`, case by case.

use std::collections::BTreeSet;

use jidoka_domain::command::{
    Claim, CommandId, Factory, Outcome, Outpost, Refusal, Status, WorkerId,
};

fn worker(name: &str) -> WorkerId {
    WorkerId(name.to_owned())
}

fn set(names: &[&str]) -> BTreeSet<WorkerId> {
    names.iter().map(|name| worker(name)).collect()
}

#[test]
fn the_first_worker_is_placed_with_command_one() {
    let mut factory = Factory::default();
    assert_eq!(factory.place(worker("w1")), Ok(CommandId(1)));
    assert_eq!(factory.current(), Some(&worker("w1")));
    assert_eq!(factory.next_id(), CommandId(2));
    assert_eq!(factory.commands()[&CommandId(1)].status, Status::Offered);
}

#[test]
fn a_second_placement_is_refused() {
    let mut factory = Factory::default();
    factory.place(worker("w1")).unwrap();
    assert_eq!(factory.place(worker("w2")), Err(Refusal::HasCurrent));
}

#[test]
fn a_superseded_worker_is_never_placed_again() {
    let mut factory = Factory::default();
    factory.place(worker("w1")).unwrap();
    factory.supersede(worker("w2")).unwrap();
    assert_eq!(factory.supersede(worker("w1")), Err(Refusal::WasSuperseded));
    let mut other = Factory::default();
    other.place(worker("w1")).unwrap();
    other.supersede(worker("w2")).unwrap();
    assert_eq!(other.superseded(), &set(&["w1"]));
}

#[test]
fn a_replacement_needs_a_current_worker_that_is_another() {
    let mut factory = Factory::default();
    assert_eq!(factory.supersede(worker("w1")), Err(Refusal::NoCurrent));
    factory.place(worker("w1")).unwrap();
    assert_eq!(factory.supersede(worker("w1")), Err(Refusal::IsCurrent));
}

#[test]
fn superseding_voids_the_unclaimed_commands_of_the_old_worker() {
    let mut factory = Factory::default();
    factory.place(worker("w1")).unwrap();
    assert_eq!(factory.supersede(worker("w2")), Ok(CommandId(2)));
    assert_eq!(factory.commands()[&CommandId(1)].status, Status::Voided);
    assert_eq!(factory.commands()[&CommandId(2)].status, Status::Offered);
    assert_eq!(factory.current(), Some(&worker("w2")));
}

#[test]
fn a_claim_of_the_current_workers_command_is_granted_and_granted_again() {
    let mut factory = Factory::default();
    factory.place(worker("w1")).unwrap();
    let first = factory.claim(CommandId(1)).unwrap();
    assert!(first.granted);
    assert_eq!(first.worker, worker("w1"));
    assert_eq!(factory.commands()[&CommandId(1)].status, Status::Claimed);
    assert_eq!(factory.claim(CommandId(1)), Some(first));
}

#[test]
fn a_claim_for_a_voided_command_or_a_superseded_worker_is_refused() {
    let mut factory = Factory::default();
    factory.place(worker("w1")).unwrap();
    factory.claim(CommandId(1)).unwrap();
    factory.supersede(worker("w2")).unwrap();
    assert!(
        !factory.claim(CommandId(1)).unwrap().granted,
        "claimed, but its Worker is not current"
    );
    let mut voided = Factory::default();
    voided.place(worker("w1")).unwrap();
    voided.supersede(worker("w2")).unwrap();
    assert!(!voided.claim(CommandId(1)).unwrap().granted);
    assert_eq!(voided.commands()[&CommandId(1)].status, Status::Voided);
}

#[test]
fn a_claim_for_no_command_is_none() {
    assert_eq!(Factory::default().claim(CommandId(7)), None);
}

fn granted(id: u64, name: &str) -> Claim {
    Claim {
        id: CommandId(id),
        worker: worker(name),
        granted: true,
    }
}

#[test]
fn an_outpost_asks_only_for_what_it_knows_and_has_not_applied() {
    let mut outpost = Outpost::default();
    assert!(!outpost.wants_claim(CommandId(1)));
    outpost.read([CommandId(1)]);
    assert!(outpost.wants_claim(CommandId(1)));
    assert_eq!(outpost.known(), &BTreeSet::from([CommandId(1)]));
    assert_eq!(outpost.receive(&granted(1, "w1")), Outcome::Started);
    assert!(!outpost.wants_claim(CommandId(1)));
    assert_eq!(outpost.applied(), &BTreeSet::from([CommandId(1)]));
    assert_eq!(outpost.agents(), &set(&["w1"]));
}

#[test]
fn a_repeated_grant_starts_nothing() {
    let mut outpost = Outpost::default();
    assert_eq!(outpost.receive(&granted(1, "w1")), Outcome::Started);
    assert_eq!(outpost.receive(&granted(1, "w1")), Outcome::Duplicate);
}

#[test]
fn a_refusal_starts_nothing() {
    let mut outpost = Outpost::default();
    let refused = Claim {
        granted: false,
        ..granted(1, "w1")
    };
    assert_eq!(outpost.receive(&refused), Outcome::Refused);
    assert!(outpost.agents().is_empty());
    assert!(outpost.applied().is_empty());
}

#[test]
fn reconciling_stops_the_agents_of_superseded_workers_and_records_them() {
    let mut outpost = Outpost::default();
    outpost.receive(&granted(1, "w1"));
    outpost.receive(&granted(2, "w2"));
    let stopped = outpost.reconcile(&set(&["w1"]));
    assert_eq!(stopped, set(&["w1"]));
    assert_eq!(outpost.agents(), &set(&["w2"]));
    assert_eq!(outpost.seen(), &set(&["w1"]));
    assert!(outpost.reconcile(&set(&["w1"])).is_empty());
}

#[test]
fn a_grant_that_arrives_after_the_record_is_not_applied() {
    let mut outpost = Outpost::default();
    outpost.reconcile(&set(&["w1"]));
    assert_eq!(outpost.receive(&granted(1, "w1")), Outcome::Superseded);
    assert!(outpost.agents().is_empty());
}

#[test]
fn a_stored_record_restores_to_the_same_machines() {
    let mut factory = Factory::default();
    factory.place(worker("w1")).unwrap();
    factory.supersede(worker("w2")).unwrap();
    factory.claim(CommandId(2)).unwrap();
    let restored = Factory::restore(
        factory.current().cloned(),
        factory.superseded().clone(),
        factory.commands().clone(),
        factory.next_id(),
    );
    assert_eq!(restored, factory);

    let mut outpost = Outpost::default();
    outpost.read([CommandId(1), CommandId(2)]);
    outpost.receive(&granted(2, "w2"));
    outpost.reconcile(&set(&["w1"]));
    let restored = Outpost::restore(
        outpost.known().clone(),
        outpost.applied().clone(),
        outpost.seen().clone(),
        outpost.agents().clone(),
    );
    assert_eq!(restored, outpost);
}

#[test]
fn closing_the_current_worker_supersedes_it_with_no_replacement_and_voids_its_unclaimed_commands() {
    let mut factory = Factory::default();
    assert_eq!(factory.close(), Err(Refusal::NoCurrent));
    let first = factory.place(worker("w1")).unwrap();
    factory.claim(first).unwrap();
    let second = factory.supersede(worker("w2")).unwrap();
    factory.close().unwrap();
    assert_eq!(factory.current(), None);
    assert_eq!(factory.superseded(), &set(&["w1", "w2"]));
    assert_eq!(factory.commands()[&first].status, Status::Claimed);
    assert_eq!(factory.commands()[&second].status, Status::Voided);
    assert!(
        !factory.claim(second).unwrap().granted,
        "a closed Worker's Command is refused"
    );
    assert_eq!(factory.close(), Err(Refusal::NoCurrent));
    assert_eq!(
        factory.place(worker("w2")),
        Err(Refusal::WasSuperseded),
        "a Worker never comes back"
    );
    factory.place(worker("w3")).unwrap();
}
