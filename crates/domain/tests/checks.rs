//! Unit tests for `jidoka_domain::checks`.

use std::collections::BTreeSet;

use jidoka_domain::checks::{Conclusion, Run, Seen, Verdict, judge};

fn run(name: &str, id: u64, conclusion: Conclusion) -> Run {
    Run {
        name: name.to_owned(),
        id,
        conclusion,
    }
}

fn names(of: &[&str]) -> BTreeSet<String> {
    of.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_passing_rerun_supersedes_an_older_failure_whatever_the_order() {
    let required = names(&["test"]);
    let runs = [
        run("test", 2, Conclusion::Success),
        run("test", 1, Conclusion::Failure),
    ];
    assert_eq!(judge(&runs, &required), Verdict::Passed);
    let runs = [
        run("test", 1, Conclusion::Failure),
        run("test", 2, Conclusion::Success),
    ];
    assert_eq!(judge(&runs, &required), Verdict::Passed);
}

#[test]
fn a_newer_failure_supersedes_an_older_pass() {
    let runs = [
        run("test", 1, Conclusion::Success),
        run("test", 2, Conclusion::Failure),
    ];
    assert_eq!(
        judge(&runs, &names(&["test"])),
        Verdict::Failed(names(&["test"]))
    );
}

#[test]
fn only_the_rerun_check_is_superseded() {
    let runs = [
        run("lint", 1, Conclusion::Failure),
        run("test", 2, Conclusion::Cancelled),
        run("lint", 3, Conclusion::Success),
    ];
    assert_eq!(
        judge(&runs, &names(&["lint", "test"])),
        Verdict::Failed(names(&["test"]))
    );
}

#[test]
fn timed_out_is_a_failure() {
    let runs = [run("test", 1, Conclusion::TimedOut)];
    assert_eq!(
        judge(&runs, &names(&["test"])),
        Verdict::Failed(names(&["test"]))
    );
}

#[test]
fn action_required_beats_a_failure_and_is_no_pass() {
    let runs = [
        run("lint", 1, Conclusion::Failure),
        run("test", 2, Conclusion::ActionRequired),
    ];
    assert_eq!(
        judge(&runs, &names(&["lint", "test"])),
        Verdict::AwaitingApproval(names(&["test"]))
    );
}

#[test]
fn what_has_not_passed_is_pending_never_passed() {
    let required = names(&["a", "b", "c", "d", "e"]);
    let runs = [
        run("a", 1, Conclusion::Neutral),
        run("b", 2, Conclusion::Skipped),
        run("c", 3, Conclusion::Pending),
        run("d", 4, Conclusion::Success),
    ];
    assert_eq!(
        judge(&runs, &required),
        Verdict::Pending(names(&["a", "b", "c", "e"]))
    );
}

#[test]
fn a_check_that_is_not_required_is_not_judged() {
    let runs = [
        run("test", 1, Conclusion::Success),
        run("extra", 2, Conclusion::Failure),
    ];
    assert_eq!(judge(&runs, &names(&["test"])), Verdict::Passed);
}

#[test]
fn a_failure_is_fresh_once_per_head_and_name() {
    let mut seen = Seen::default();
    assert_eq!(seen.fresh("h1", &names(&["test"])), names(&["test"]));
    seen.keep("h1", names(&["test"]));
    assert_eq!(seen.fresh("h1", &names(&["test"])), names(&[]));
    assert_eq!(
        seen.fresh("h1", &names(&["lint", "test"])),
        names(&["lint"])
    );
    assert_eq!(seen.fresh("h2", &names(&["test"])), names(&["test"]));
}

#[test]
fn a_failure_that_was_not_kept_is_fresh_again() {
    let mut seen = Seen::default();
    seen.keep("h1", names(&["test"]));
    assert_eq!(
        seen.fresh("h1", &names(&["lint", "test"])),
        names(&["lint"])
    );
    assert_eq!(
        seen.fresh("h1", &names(&["lint", "test"])),
        names(&["lint"])
    );
}

#[test]
fn a_failure_is_fresh_again_after_a_green_rerun_fails_again() {
    let mut seen = Seen::default();
    seen.keep("h1", names(&["test"]));
    seen.keep("h1", names(&[]));
    assert_eq!(seen.fresh("h1", &names(&["test"])), names(&["test"]));
}
