//! The replay of `specs/failure`: executions of the Quint model run against `jidoka_domain::failure`, the state compared after each step.
//! `just quint` runs it.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use jidoka_domain::failure::{FailureId, Failures, Resolution, Standing, Subject, Thing};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Fault {
    kind: String,
    subject: String,
    events: u64,
    open: bool,
    how: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    fs: BTreeMap<u64, Fault>,
    next_id: u64,
}

/// The model's subjects: `h1/o1` and `h1/o2` are Hosts of one name on two Outposts, `w1` a Worker.
fn subject_of(name: &str) -> Subject {
    let (thing, name, outpost) = match name.split_once('/') {
        Some((host, outpost)) => (Thing::Host, host, Some(outpost.to_owned())),
        None => (Thing::Worker, name, None),
    };
    Subject {
        thing,
        name: name.to_owned(),
        outpost,
        seen_by: None,
    }
}

/// The subject as the model spells it.
fn spelled(subject: &Subject) -> String {
    subject.outpost.as_ref().map_or_else(
        || subject.name.clone(),
        |outpost| format!("{}/{outpost}", subject.name),
    )
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            fs: driver
                .failures
                .all()
                .iter()
                .map(|(id, failure)| {
                    let how = match failure.standing {
                        Standing::Open => "none",
                        Standing::Resolved(Resolution::Cleared) => "cleared",
                        Standing::Resolved(Resolution::Replaced) => "replaced",
                        Standing::Resolved(Resolution::Closed) => "closed",
                    };
                    (
                        id.0,
                        Fault {
                            kind: failure.kind.clone(),
                            subject: spelled(&failure.subject),
                            events: failure.events,
                            open: failure.standing == Standing::Open,
                            how: how.to_owned(),
                        },
                    )
                })
                .collect(),
            next_id: driver.failures.next_id().0,
        })
    }
}

#[derive(Default)]
struct Replay {
    failures: Failures,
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
            init => *self = Self::default(),
            stop => {},
            report(kind: String, subject: String) => {
                self.failures.report(&kind, &subject_of(&subject));
            },
            resolve(id: u64, how: String) => {
                let how = match how.as_str() {
                    "cleared" => Resolution::Cleared,
                    "replaced" => Resolution::Replaced,
                    _ => Resolution::Closed,
                };
                if let Err(refusal) = self.failures.resolve(FailureId(id), how) {
                    bail!("the model resolved what the code refuses: {refusal:?}");
                }
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/failure/failure.qnt",
    max_samples = 200,
    max_steps = 25
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_failures_run_as_their_model() -> impl Driver {
    Replay::default()
}
