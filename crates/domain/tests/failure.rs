//! Failures of `jidoka_domain::failure`, case by case.

use jidoka_domain::failure::{
    Concern, FailureId, Failures, Refusal, Reported, Resolution, Standing, Subject, Thing,
    concerned,
};
use jidoka_domain::message::Inbox;

fn subject(thing: Thing, name: &str) -> Subject {
    Subject {
        thing,
        name: name.to_owned(),
        outpost: (thing == Thing::Host).then(|| "o1".to_owned()),
        seen_by: None,
    }
}

fn names(projects: &[&str]) -> Vec<String> {
    projects.iter().map(|name| (*name).to_owned()).collect()
}

fn concern(project: Option<&str>, inbox: Inbox) -> Concern {
    Concern {
        project: project.map(str::to_owned),
        inbox,
    }
}

#[test]
fn events_of_one_kind_on_one_subject_join_the_one_open_failure() {
    let mut failures = Failures::default();
    let host = subject(Thing::Host, "h1");
    let first = failures.report("disk_full", &host);
    assert_eq!(
        first,
        Reported {
            id: FailureId(1),
            opened: true
        }
    );
    assert_eq!(
        failures.report("disk_full", &host),
        Reported {
            id: FailureId(1),
            opened: false
        },
        "many Events, one Failure"
    );
    assert_eq!(failures.all()[&FailureId(1)].events, 2);
    // Two Hosts are two Failures, and a crash and a silence of one Worker are two.
    assert_eq!(
        failures.report("disk_full", &subject(Thing::Host, "h2")).id,
        FailureId(2)
    );
    let worker = subject(Thing::Worker, "w1");
    assert_ne!(
        failures.report("crash", &worker).id,
        failures.report("silent", &worker).id
    );
    // The same name on another Outpost is another Host.
    let elsewhere = Subject {
        outpost: Some("o2".to_owned()),
        ..host.clone()
    };
    assert_eq!(failures.report("disk_full", &elsewhere).id, FailureId(5));
    assert_eq!(failures.open_of("disk_full", &host), Some(FailureId(1)));
    assert_eq!(failures.open_of("silent", &host), None);
}

#[test]
fn a_resolved_failure_stays_closed_and_a_later_event_starts_another() {
    let mut failures = Failures::default();
    let worker = subject(Thing::Worker, "w1");
    let id = failures.report("silent", &worker).id;
    failures.resolve(id, Resolution::Replaced).unwrap();
    assert_eq!(
        failures.all()[&id].standing,
        Standing::Resolved(Resolution::Replaced)
    );
    assert_eq!(
        failures.resolve(id, Resolution::Closed),
        Err(Refusal::NotOpen)
    );
    let again = failures.report("silent", &worker);
    assert!(again.opened);
    assert_ne!(again.id, id);
    assert_eq!(
        failures.all()[&id].events,
        1,
        "the closed one took no more Events"
    );
    assert_eq!(
        failures.resolve(FailureId(9), Resolution::Cleared),
        Err(Refusal::NoSuchFailure)
    );
}

#[test]
fn only_a_worker_is_resolved_by_replacing_it_or_by_a_person() {
    let mut failures = Failures::default();
    for thing in [Thing::Host, Thing::Outpost, Thing::Forge] {
        let id = failures.report("down", &subject(thing, "x")).id;
        assert_eq!(
            failures.resolve(id, Resolution::Replaced),
            Err(Refusal::OnlyCleared)
        );
        assert_eq!(
            failures.resolve(id, Resolution::Closed),
            Err(Refusal::OnlyCleared)
        );
        failures.resolve(id, Resolution::Cleared).unwrap();
    }
    for (thing, how) in [
        (Thing::Worker, Resolution::Cleared),
        (Thing::Worker, Resolution::Replaced),
        (Thing::Worker, Resolution::Closed),
        (Thing::Coordinator, Resolution::Closed),
    ] {
        let id = failures.report("silent", &subject(thing, "w")).id;
        failures.resolve(id, how).unwrap();
        failures.resolve(id, how).unwrap_err();
    }
}

#[test]
fn a_failure_that_was_stored_goes_on_where_it_stood() {
    let mut failures = Failures::default();
    failures.report("crash", &subject(Thing::Worker, "w1"));
    let restored = Failures::restore(failures.all().clone(), failures.next_id());
    assert_eq!(restored, failures);
    let mut restored = restored;
    assert_eq!(
        restored.report("crash", &subject(Thing::Worker, "w2")).id,
        FailureId(2)
    );
}

#[test]
fn a_host_or_an_outpost_tells_the_outposts_inbox_and_informs_the_coordinators_of_the_projects_it_affects()
 {
    for thing in [Thing::Host, Thing::Outpost] {
        assert_eq!(
            concerned(&subject(thing, "o1"), &names(&["a", "b"])),
            [
                concern(None, Inbox::Outpost("o1".to_owned())),
                concern(Some("a"), Inbox::Coordinator),
                concern(Some("b"), Inbox::Coordinator),
            ]
        );
    }
    // A fault only one Project can fix, such as its mise file, tells that Project's people too.
    let seen = Subject {
        seen_by: Some("c".to_owned()),
        ..subject(Thing::Host, "o1")
    };
    assert_eq!(
        concerned(&seen, &names(&["a"])),
        [
            concern(None, Inbox::Outpost("o1".to_owned())),
            concern(Some("a"), Inbox::Coordinator),
            concern(Some("c"), Inbox::Coordinator),
            concern(Some("c"), Inbox::Human),
        ]
    );
    let affected = concerned(&seen, &names(&["c"]));
    assert_eq!(
        affected.len(),
        3,
        "a Project that is affected and sees it is told once each"
    );
}

#[test]
fn a_forge_tells_the_human_inbox_and_the_coordinator_of_each_project_that_it_affects() {
    assert_eq!(
        concerned(&subject(Thing::Forge, "forge"), &names(&["a", "b"])),
        [
            concern(Some("a"), Inbox::Human),
            concern(Some("a"), Inbox::Coordinator),
            concern(Some("b"), Inbox::Human),
            concern(Some("b"), Inbox::Coordinator),
        ]
    );
    // One Project's own Failure of a Forge is that Project's alone.
    let one = Subject {
        seen_by: Some("b".to_owned()),
        ..subject(Thing::Forge, "forge")
    };
    assert_eq!(
        concerned(&one, &names(&["a", "b"])),
        [
            concern(Some("b"), Inbox::Human),
            concern(Some("b"), Inbox::Coordinator)
        ]
    );
}

#[test]
fn a_worker_tells_its_coordinator_and_the_people_but_a_coordinators_tells_the_people_only() {
    assert_eq!(
        concerned(&subject(Thing::Worker, "w1"), &names(&["a"])),
        [
            concern(Some("a"), Inbox::Coordinator),
            concern(Some("a"), Inbox::Human)
        ]
    );
    assert_eq!(
        concerned(&subject(Thing::Coordinator, "c1"), &names(&["a"])),
        [concern(Some("a"), Inbox::Human)]
    );
}
