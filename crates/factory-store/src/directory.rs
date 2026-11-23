//! The Factory's Users and what they may do, kept by the same store as the rest of its state: a change is the rules of `jidoka_auth::Directory`
//! applied to the directory as the store holds it, and what it changed is written with one Event in one transaction, so that Access survives a
//! restart and two Factories on one database see one directory.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_auth::{Access, Account, Listed, ProjectId, UserId};
pub use jidoka_auth::{Directory, Snapshot};

use crate::Error;

pub use jidoka_auth::Refusal as AccessRefusal;

/// What the deployment's configuration names: the Factory admins, by Forge and username.
pub type Admins = [(String, String)];

/// The directory of Users.
pub trait People: Send + Sync {
    /// The directory as the store holds it, with the Factory admins the configuration names.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or holds what is not a directory.
    fn directory(&self, admins: &Admins) -> Result<Directory, Error>;

    /// Apply `change` to the directory as the store holds it and keep the result with an Event saying `what` was done, all in one transaction. A
    /// change that the rules refuse keeps nothing.
    ///
    /// # Errors
    /// [`Error::Access`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn change_directory(
        &self,
        admins: &Admins,
        at: i64,
        what: &str,
        change: &mut dyn FnMut(&mut Directory) -> Result<(), AccessRefusal>,
    ) -> Result<(), Error>;

    /// A User registers a passkey: the directory takes the credential, and the store keeps `record`, what verifies a sign-in with it, in the
    /// same transaction, so that a credential the directory holds always has a record.
    ///
    /// # Errors
    /// [`Error::Access`] when the rules refuse (a credential another User has), [`Error::Storage`] when the database fails.
    fn register_passkey(
        &self,
        admins: &Admins,
        at: i64,
        user: UserId,
        credential: &[u8],
        record: &str,
    ) -> Result<(), Error>;

    /// The records of the passkeys a User has, by credential: a record whose credential the directory dropped is not among them.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn passkey_records(&self, user: UserId) -> Result<Vec<(Vec<u8>, String)>, Error>;

    /// A sign-in changed the record of a credential (its counter). No Event is written: it is a step of the sign-in.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn update_passkey_record(&self, credential: &[u8], record: &str) -> Result<(), Error>;
}

/// A directory as tables keep it: only text, numbers and flags, one list for each table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DirectoryRows {
    /// The Users: number, Forge, the account's immutable id, username and whether a Factory admin.
    pub users: Vec<(u64, String, String, String, bool)>,
    /// The passkeys: the User's number and the credential.
    pub passkeys: Vec<(u64, Vec<u8>)>,
    /// The invitations in the order they were made: Forge, username and the time they expire.
    pub invitations: Vec<(String, String, i64)>,
    /// The configured admin names that an account has signed in as: Forge and username.
    pub claimed: Vec<(String, String)>,
    /// The grants: the Project, the User's number and `read`, `write` or `admin`.
    pub grants: Vec<(String, u64, String)>,
    /// The registered Outposts: the endpoint id and the owner's number.
    pub outposts: Vec<(String, u64)>,
}

fn level(access: Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write => "write",
        Access::Admin => "admin",
    }
}

impl From<&Snapshot> for DirectoryRows {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            users: snapshot
                .users
                .iter()
                .map(|user| {
                    (
                        user.id.0,
                        user.account.forge.clone(),
                        user.account.id.clone(),
                        user.account.username.clone(),
                        user.factory_admin,
                    )
                })
                .collect(),
            passkeys: snapshot
                .users
                .iter()
                .flat_map(|user| user.passkeys.iter().map(|key| (user.id.0, key.clone())))
                .collect(),
            invitations: snapshot.invitations.clone(),
            claimed: snapshot.claimed.iter().cloned().collect(),
            grants: snapshot
                .grants
                .iter()
                .flat_map(|(project, grants)| {
                    grants.iter().map(|(user, access)| {
                        (project.0.clone(), user.0, level(*access).to_owned())
                    })
                })
                .collect(),
            outposts: snapshot
                .outposts
                .iter()
                .map(|(outpost, owner)| (outpost.clone(), owner.0))
                .collect(),
        }
    }
}

fn access_of(name: &str) -> Result<Access, String> {
    match name {
        "read" => Ok(Access::Read),
        "write" => Ok(Access::Write),
        "admin" => Ok(Access::Admin),
        other => Err(format!("a grant of {other:?}")),
    }
}

impl TryFrom<DirectoryRows> for Snapshot {
    type Error = String;

    fn try_from(rows: DirectoryRows) -> Result<Self, String> {
        let mut passkeys: BTreeMap<u64, BTreeSet<Vec<u8>>> = BTreeMap::new();
        for (user, credential) in rows.passkeys {
            passkeys.entry(user).or_default().insert(credential);
        }
        let users: Vec<Listed> = rows
            .users
            .into_iter()
            .map(|(id, forge, account_id, username, factory_admin)| Listed {
                id: UserId(id),
                account: Account {
                    forge,
                    id: account_id,
                    username,
                },
                factory_admin,
                passkeys: passkeys.remove(&id).unwrap_or_default(),
            })
            .collect();
        if let Some(stray) = passkeys.keys().next() {
            return Err(format!("a passkey of the User {stray}, who is not one"));
        }
        let mut grants: BTreeMap<ProjectId, BTreeMap<UserId, Access>> = BTreeMap::new();
        for (project, user, access) in rows.grants {
            grants
                .entry(ProjectId(project))
                .or_default()
                .insert(UserId(user), access_of(&access)?);
        }
        Ok(Self {
            users,
            invitations: rows.invitations,
            claimed: rows.claimed.into_iter().collect(),
            grants,
            outposts: rows
                .outposts
                .into_iter()
                .map(|(outpost, owner)| (outpost, UserId(owner)))
                .collect(),
        })
    }
}
