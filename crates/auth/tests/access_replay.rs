//! The replay of `specs/access`: executions of the Quint model run against `jidoka_auth::Directory`, the state compared after each step.
//! `just quint` runs it.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use jidoka_auth::{Access, Account, Directory, ProjectId, UserId};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

/// The Forge of the model, whose accounts have their name for their id and their username.
const FORGE: &str = "f";

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Known {
    name: String,
    admin: bool,
    keys: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
struct Invitation {
    name: String,
    expires: i64,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
struct UserIn {
    u: u64,
    p: String,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
struct OutpostFor {
    o: String,
    p: String,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
struct UserOn {
    u: u64,
    o: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Observed {
    users: BTreeMap<u64, Known>,
    invites: BTreeSet<Invitation>,
    claimed: BTreeSet<String>,
    grants: BTreeMap<String, BTreeMap<u64, String>>,
    owners: BTreeMap<String, u64>,
    now: i64,
    reads: BTreeSet<UserIn>,
    writes: BTreeSet<UserIn>,
    routed: BTreeSet<OutpostFor>,
    acts: BTreeSet<UserOn>,
}

/// The Users, Projects and Outposts that the model has.
const USERS: [u64; 3] = [1, 2, 3];
const PROJECTS: [&str; 2] = ["p1", "p2"];
const OUTPOSTS: [&str; 2] = ["o1", "o2"];

fn level(access: Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write => "write",
        Access::Admin => "admin",
    }
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            users: driver
                .directory
                .users()
                .into_iter()
                .map(|user| {
                    (
                        user.id.0,
                        Known {
                            name: user.account.username,
                            admin: driver.directory.is_factory_admin(user.id),
                            keys: user
                                .passkeys
                                .iter()
                                .map(|key| String::from_utf8_lossy(key).into_owned())
                                .collect(),
                        },
                    )
                })
                .collect(),
            invites: driver
                .directory
                .invitations()
                .into_iter()
                .map(|(_, name, expires)| Invitation { name, expires })
                .collect(),
            claimed: driver
                .directory
                .claimed()
                .iter()
                .map(|(_, name)| name.clone())
                .collect(),
            grants: driver
                .directory
                .grants()
                .iter()
                .map(|(project, grants)| {
                    (
                        project.0.clone(),
                        grants
                            .iter()
                            .map(|(user, access)| (user.0, level(*access).to_owned()))
                            .collect(),
                    )
                })
                .collect(),
            owners: driver
                .directory
                .outposts()
                .iter()
                .map(|(outpost, owner)| (outpost.clone(), owner.0))
                .collect(),
            now: driver.now,
            reads: driver.pairs(Directory::may_read),
            writes: driver.pairs(Directory::may_answer),
            routed: OUTPOSTS
                .iter()
                .flat_map(|outpost| PROJECTS.iter().map(move |project| (*outpost, *project)))
                .filter(|(outpost, project)| {
                    driver
                        .directory
                        .routes(outpost, &ProjectId((*project).to_owned()))
                })
                .map(|(outpost, project)| OutpostFor {
                    o: outpost.to_owned(),
                    p: project.to_owned(),
                })
                .collect(),
            acts: USERS
                .iter()
                .flat_map(|user| OUTPOSTS.iter().map(move |outpost| (*user, *outpost)))
                .filter(|(user, outpost)| {
                    driver.directory.may_act_on_outpost(UserId(*user), outpost)
                })
                .map(|(user, outpost)| UserOn {
                    u: user,
                    o: outpost.to_owned(),
                })
                .collect(),
        })
    }
}

struct Replay {
    directory: Directory,
    now: i64,
}

impl Default for Replay {
    fn default() -> Self {
        Self {
            directory: Directory::new(&[(FORGE, "adm")]),
            now: 0,
        }
    }
}

impl Replay {
    /// The Users that exist and the Projects of the model for which `allowed` holds.
    fn pairs(&self, allowed: fn(&Directory, UserId, &ProjectId) -> bool) -> BTreeSet<UserIn> {
        let existing: BTreeSet<u64> = self
            .directory
            .users()
            .iter()
            .map(|user| user.id.0)
            .collect();
        USERS
            .iter()
            .filter(|user| existing.contains(user))
            .flat_map(|user| PROJECTS.iter().map(move |project| (*user, *project)))
            .filter(|(user, project)| {
                allowed(
                    &self.directory,
                    UserId(*user),
                    &ProjectId((*project).to_owned()),
                )
            })
            .map(|(user, project)| UserIn {
                u: user,
                p: project.to_owned(),
            })
            .collect()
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
        // What a store keeps is the whole of what the directory holds: every step runs on a directory that was kept and read back.
        self.directory = Directory::restore(
            self.directory.snapshot(),
            &[(FORGE.to_owned(), "adm".to_owned())],
        );
        switch!(step {
            init => *self = Self::default(),
            invite(by: u64, name: String) => {
                // An invitation lasts two ticks, as the model says.
                if let Err(refusal) = self.directory.invite(UserId(by), FORGE, &name, self.now + 2) {
                    bail!("the model invited where the code refuses: {refusal:?}");
                }
            },
            signIn(name: String) => {
                let account = Account { forge: FORGE.to_owned(), id: name.clone(), username: name };
                if let Err(refusal) = self.directory.forge_sign_in(&account, self.now) {
                    bail!("the model signed in where the code refuses: {refusal:?}");
                }
            },
            registerPasskey(u: u64, key: String) => {
                if let Err(refusal) = self.directory.register_passkey(UserId(u), key.as_bytes()) {
                    bail!("the model registered a passkey where the code refuses: {refusal:?}");
                }
            },
            dropPasskeys(by: u64, u: u64) => {
                if let Err(refusal) = self.directory.drop_passkeys(UserId(by), UserId(u)) {
                    bail!("the model dropped passkeys where the code refuses: {refusal:?}");
                }
            },
            adopt(u: u64, p: String) => {
                if let Err(refusal) = self.directory.adopt(UserId(u), &ProjectId(p)) {
                    bail!("the model adopted where the code refuses: {refusal:?}");
                }
            },
            grant(by: u64, p: String, u: u64, level: String) => {
                let access = match level.as_str() {
                    "read" => Access::Read,
                    "write" => Access::Write,
                    _ => Access::Admin,
                };
                if let Err(refusal) = self.directory.grant(UserId(by), &ProjectId(p), UserId(u), access) {
                    bail!("the model granted where the code refuses: {refusal:?}");
                }
            },
            registerOutpost(u: u64, o: String) => {
                if let Err(refusal) = self.directory.register_outpost(UserId(u), &o) {
                    bail!("the model registered an Outpost where the code refuses: {refusal:?}");
                }
            },
            removeOutpost(by: u64, o: String) => {
                if let Err(refusal) = self.directory.remove_outpost(UserId(by), &o) {
                    bail!("the model removed an Outpost where the code refuses: {refusal:?}");
                }
            },
            tick => self.now += 1,
            stop => {},
        })
    }
}

#[quint_run(
    spec = "../../specs/access/access.qnt",
    max_samples = 300,
    max_steps = 30
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn access_runs_as_its_model() -> impl Driver {
    Replay::default()
}
