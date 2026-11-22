//! The replay of `specs/course`: executions of the Quint model run against the Factory's driver over a real store, the state compared after
//! each step. `just quint` runs it.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;

use anyhow::Result;
use jidoka_domain::pipeline::State as CourseState;
use jidoka_factory_cli::drive::{Driver as FactoryDriver, from_json, worker_for};
use jidoka_factory_store::{Event, Issue, Store, WorkerId};
use jidoka_factory_store_sqlite::Sqlite;
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

const ISSUE: &str = "p#1";
/// The Role of each Step of `dev`, in the order of the Steps: the model numbers Roles as it numbers Steps.
const ROLES: [&str; 4] = ["planner", "developer", "reviewer", "merger"];
const STEPS: [&str; 4] = ["plan", "develop", "review", "merge"];
/// The outcomes of the Pipeline, numbered as the model numbers them: a Step has only its own, and the others are named to be refused.
const OUTCOMES: [&str; 5] = ["planned", "done", "approved", "changes_requested", "merged"];

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Observed {
    at: i64,
    visits: i64,
    c0: i64,
    c1: i64,
    c2: i64,
    c3: i64,
}

struct Replay {
    store: Arc<Sqlite>,
    driver: FactoryDriver<Sqlite>,
    seq: u64,
}

impl Default for Replay {
    fn default() -> Self {
        let store = Arc::new(Sqlite::memory().unwrap());
        store
            .adopt_issue(
                &Issue {
                    project: "p".to_owned(),
                    number: 1,
                    title: "t".to_owned(),
                },
                "triage",
                WorkerId("triage-p-1".to_owned()),
                1,
            )
            .unwrap();
        store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
        Self {
            driver: FactoryDriver::new(Arc::clone(&store), vec!["o1".to_owned()]),
            store,
            seq: 0,
        }
    }
}

impl Replay {
    /// An Outpost reports that an Agent said it is done, and the Factory looks at it.
    fn say_done(&mut self, worker: &str, outcome: &str) {
        self.seq += 1;
        let body = serde_json::json!({"worker": worker, "outcome": outcome}).to_string();
        self.store
            .accept_events(
                "o1",
                &[Event {
                    seq: self.seq,
                    at: 1,
                    kind: "agent_done".to_owned(),
                    body,
                }],
            )
            .unwrap();
        let (_, failure) = self.driver.pass();
        assert!(failure.is_none(), "{failure:?}");
    }

    /// The Step the Course stands at, numbered as the model numbers it, and 4 for a completed Course.
    fn at(&self) -> usize {
        let row = self.store.course(ISSUE).unwrap().unwrap();
        match from_json(&row.state).unwrap().state() {
            CourseState::At(step) => STEPS.iter().position(|name| *name == step.0).unwrap(),
            CourseState::Completed => 4,
            // No Step of `dev` is optional, so this is a state the model does not have: it must not match.
            CourseState::Deciding(_) => 99,
        }
    }

    /// The id of the current Worker of the Role of a Step.
    fn current_worker(&self, step: usize) -> String {
        let visit = self.current(step);
        worker_for(ISSUE, ROLES[step], usize::try_from(visit).unwrap()).0
    }

    /// The number of the visit of the current Worker of a Role, or -1 when it has none.
    fn current(&self, role: usize) -> i64 {
        self.store
            .commands_after(0, 1000)
            .unwrap()
            .into_iter()
            .filter(|command| command.key.role == ROLES[role])
            .filter(|command| {
                self.store
                    .worker_standing(&command.worker)
                    .unwrap()
                    .is_some_and(|(_, current)| current)
            })
            .map(|command| {
                // The visit is the middle part of the id: `{role}-{visit}-{hash}`.
                command.worker.0.split('-').nth(1).unwrap().parse().unwrap()
            })
            .next()
            .unwrap_or(-1)
    }
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        let row = driver.store.course(ISSUE)?.unwrap();
        Ok(Self {
            at: i64::try_from(driver.at())?,
            visits: i64::try_from(from_json(&row.state).unwrap().visits().len())?,
            c0: driver.current(0),
            c1: driver.current(1),
            c2: driver.current(2),
            c3: driver.current(3),
        })
    }
}

impl Driver for Replay {
    type State = Observed;

    fn config() -> Config {
        Config {
            state: &["s"],
            nondet: &[],
        }
    }

    fn step(&mut self, step: &Step) -> quint_connect::Result {
        switch!(step {
            init => {
                *self = Self::default();
                // Triage names the Pipeline: the Course begins at its first Step.
                self.say_done("triage-p-1", "dev");
            },
            advance(outcome: u64) => {
                // The Worker of the Step the Course stands at says done.
                let at = self.at();
                let worker = self.current_worker(at);
                self.say_done(&worker, OUTCOMES[usize::try_from(outcome)?]);
            },
            wild(role: u64, w: u64, outcome: u64) => {
                let worker = worker_for(ISSUE, ROLES[usize::try_from(role)?], usize::try_from(w)?);
                self.say_done(&worker.0, OUTCOMES[usize::try_from(outcome)?]);
            },
            stop => {},
            lateTriage(outcome: u64) => {
                // The outcomes of the Pipeline, or the name of the Pipeline once more.
                let named = OUTCOMES.get(usize::try_from(outcome)?).copied().unwrap_or("dev");
                self.say_done("triage-p-1", named);
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/course/course.qnt",
    max_samples = 300,
    max_steps = 30
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_course_runs_as_its_model() -> impl Driver {
    Replay::default()
}
