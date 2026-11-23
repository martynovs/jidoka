//! The replay of `specs/signin`: executions of the Quint model run against `jidoka_auth::SignInBook`, the state compared after each step.
//! `just quint` runs it.

use std::collections::BTreeMap;

use anyhow::{Result, bail, ensure};
use jidoka_auth::{Lifetime, Method, SignInBook, SignInId, UserId};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

/// What the model says: two ticks unused, four alive.
const LIFE: Lifetime = Lifetime {
    idle: 2,
    absolute: 4,
};

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    user: u64,
    method: String,
    created: i64,
    last_seen: i64,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Observed {
    rows: BTreeMap<String, Row>,
    now: i64,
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
                            user: row.user.0,
                            method: match row.method {
                                Method::Forge => "forge",
                                Method::Passkey => "passkey",
                            }
                            .to_owned(),
                            created: row.created,
                            last_seen: row.last_seen,
                        },
                    )
                })
                .collect(),
            now: driver.now,
        })
    }
}

#[derive(Default)]
struct Replay {
    book: SignInBook,
    now: i64,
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
            issue(name: String, user: u64, method: String) => {
                let method = if method == "forge" { Method::Forge } else { Method::Passkey };
                if let Err(refusal) = self.book.issue(SignInId(name), UserId(user), method, self.now) {
                    bail!("the model made a sign-in that the code refuses: {refusal:?}");
                }
            },
            lookUp(name: String) => {
                self.book.look_up(&SignInId(name), self.now, LIFE);
            },
            end(name: String) => {
                ensure!(self.book.end(&SignInId(name)), "the model ended a sign-in that is not there");
            },
            dropPasskeys(user: u64) => {
                self.book.end_all(UserId(user));
            },
            sweep => {
                self.book.sweep(self.now, LIFE);
            },
            tick => self.now += 1,
            stop => {},
        })
    }
}

#[quint_run(
    spec = "../../specs/signin/signin.qnt",
    max_samples = 300,
    max_steps = 30
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn sign_ins_run_as_their_model() -> impl Driver {
    Replay::default()
}
