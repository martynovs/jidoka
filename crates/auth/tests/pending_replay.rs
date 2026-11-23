//! The replay of `specs/pending`: executions of the Quint model run against `jidoka_auth::PendingBook`, the state compared after each step.
//! `just quint` runs it.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use jidoka_auth::{Pending, PendingBook, PendingId};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

/// What the model says: a record lasts two ticks.
const TTL: i64 = 2;

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Row {
    kind: String,
    made: i64,
    expires: i64,
    serial: u64,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    rows: BTreeMap<String, Row>,
    now: i64,
    next_serial: u64,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            rows: driver
                .book
                .rows()
                .iter()
                .map(|(id, row)| {
                    (
                        id.0.clone(),
                        Row {
                            kind: row.kind.clone(),
                            made: row.expires - TTL,
                            expires: row.expires,
                            serial: row.payload.parse().unwrap_or_default(),
                        },
                    )
                })
                .collect(),
            now: driver.now,
            next_serial: driver.next_serial,
        })
    }
}

struct Replay {
    book: PendingBook,
    now: i64,
    /// The number of the record the model makes next: the code keeps it as the record's payload.
    next_serial: u64,
}

impl Default for Replay {
    fn default() -> Self {
        Self {
            book: PendingBook::default(),
            now: 0,
            next_serial: 1,
        }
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
            init => *self = Self::default(),
            keep(name: String, kind: String) => {
                let pending = Pending { kind, payload: self.next_serial.to_string(), expires: self.now + TTL };
                self.next_serial += 1;
                if let Err(refusal) = self.book.put(PendingId(name), pending) {
                    bail!("the model kept a record that the code refuses: {refusal:?}");
                }
            },
            take(name: String, kind: String) => {
                self.book.take(&PendingId(name), &kind, self.now);
            },
            sweep => {
                self.book.sweep(self.now);
            },
            tick => self.now += 1,
            stop => {},
        })
    }
}

#[quint_run(
    spec = "../../specs/pending/pending.qnt",
    max_samples = 300,
    max_steps = 30
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn pending_records_run_as_their_model() -> impl Driver {
    Replay::default()
}
