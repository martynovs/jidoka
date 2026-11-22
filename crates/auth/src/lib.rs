//! Who a User is and what they may do ([access](../../../docs/access.md), [ADR 0012](../../../docs/adr/0012-people-authenticate-with-passkeys-and-the-factory-approves-each-manager.md)):
//! the invitation bound to a Forge account at the first sign-in, the passkeys that take over from it, the drop that reopens it, and the
//! Access a User has in a Project. It decides; checking a Forge's answer or a passkey's signature is the shell's, which hands this the result.

use std::collections::{BTreeMap, BTreeSet};

/// What a User may do in one Project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// Read the Project, its human Inbox included.
    Read,
    /// Act on it: answer a Handoff or an Escalation.
    Write,
    /// Add invited Users to it and grant them Access.
    Admin,
}

/// A User of the Factory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UserId(pub u64);

/// A Project, by the Factory's id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProjectId(pub String);

/// An account on a Forge as that Forge proved it: the id is immutable, the username can be renamed or freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The Forge, by the name the Factory's configuration gives it.
    pub forge: String,
    /// The immutable id (the OIDC subject or the numeric id).
    pub id: String,
    /// The username at the time of the sign-in.
    pub username: String,
}

/// Why a call is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The account is not invited, or its invitation expired.
    NotInvited,
    /// The User has a passkey: the Forge sign-in is closed to them.
    ForgeSignInClosed,
    /// Only a Factory admin may do this.
    NotFactoryAdmin,
    /// Only an admin of the Project may do this.
    NotProjectAdmin,
    /// The credential already belongs to a User.
    PasskeyTaken,
    /// The Project was adopted already: only its admin adds Users to it.
    AlreadyAdopted,
    /// There is no such User.
    NoSuchUser,
}

#[derive(Debug, Clone)]
struct User {
    account: Account,
    factory_admin: bool,
    passkeys: BTreeSet<Vec<u8>>,
}

#[derive(Debug, Clone)]
struct Invitation {
    forge: String,
    username: String,
    expires_at: i64,
}

/// What changed, for the Events the shell records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A User's passkeys were dropped, by an admin or by the person who runs the deployment (`None`).
    PasskeysDropped {
        /// Whose.
        user: UserId,
        /// By whom.
        by: Option<UserId>,
    },
}

/// The Users, their invitations and their Access.
#[derive(Debug, Default)]
pub struct Directory {
    users: BTreeMap<UserId, User>,
    invitations: Vec<Invitation>,
    admin_names: Vec<(String, String)>,
    /// The configured names that an account has signed in as: a name is bound to its first account like an invitation.
    claimed_names: BTreeSet<(String, String)>,
    projects: BTreeMap<ProjectId, BTreeMap<UserId, Access>>,
    next: u64,
}

impl Directory {
    /// A directory whose Factory admins are named in the deployment configuration, by Forge and username: they need no invitation.
    #[must_use]
    pub fn new(factory_admins: &[(&str, &str)]) -> Self {
        Self {
            admin_names: factory_admins
                .iter()
                .map(|(forge, username)| ((*forge).to_owned(), (*username).to_owned()))
                .collect(),
            ..Self::default()
        }
    }

    /// A Factory admin invites a person, named by Forge and username; the invitation expires at `expires_at`.
    ///
    /// # Errors
    /// [`Refusal::NotFactoryAdmin`] when `by` is not one.
    pub fn invite(
        &mut self,
        by: UserId,
        forge: &str,
        username: &str,
        expires_at: i64,
    ) -> Result<(), Refusal> {
        if !self.users.get(&by).is_some_and(|user| user.factory_admin) {
            return Err(Refusal::NotFactoryAdmin);
        }
        self.invitations.push(Invitation {
            forge: forge.to_owned(),
            username: username.to_owned(),
            expires_at,
        });
        Ok(())
    }

    /// The first sign-in by a Forge account, `now` being the time in milliseconds. A known account (by its immutable id) is the same User
    /// again, unless they have a passkey; an invited one becomes a User, its invitation bound to the id and used up; a Factory admin named in
    /// the configuration becomes one without an invitation.
    ///
    /// # Errors
    /// [`Refusal::ForgeSignInClosed`] for a User who has a passkey, [`Refusal::NotInvited`] for an account that is not invited.
    pub fn forge_sign_in(&mut self, account: &Account, now: i64) -> Result<UserId, Refusal> {
        if let Some((id, user)) = self
            .users
            .iter()
            .find(|(_, user)| user.account.forge == account.forge && user.account.id == account.id)
        {
            return if user.passkeys.is_empty() {
                Ok(*id)
            } else {
                Err(Refusal::ForgeSignInClosed)
            };
        }
        let key = (account.forge.clone(), account.username.clone());
        let named = !self.claimed_names.contains(&key)
            && self
                .admin_names
                .iter()
                .any(|(forge, username)| *forge == account.forge && *username == account.username);
        let invited = self.invitations.iter().position(|invitation| {
            invitation.forge == account.forge
                && invitation.username == account.username
                && invitation.expires_at > now
        });
        if !named {
            let Some(position) = invited else {
                return Err(Refusal::NotInvited);
            };
            self.invitations.remove(position);
        }
        if named {
            self.claimed_names.insert(key);
        }
        self.next += 1;
        let id = UserId(self.next);
        self.users.insert(
            id,
            User {
                account: account.clone(),
                factory_admin: named,
                passkeys: BTreeSet::new(),
            },
        );
        Ok(id)
    }

    /// Register a passkey of a User, who signed in by the Forge or by another passkey.
    ///
    /// # Errors
    /// [`Refusal::NoSuchUser`].
    pub fn register_passkey(&mut self, user: UserId, credential: &[u8]) -> Result<(), Refusal> {
        if self
            .users
            .iter()
            .any(|(id, other)| *id != user && other.passkeys.contains(credential))
        {
            return Err(Refusal::PasskeyTaken);
        }
        self.users
            .get_mut(&user)
            .ok_or(Refusal::NoSuchUser)?
            .passkeys
            .insert(credential.to_vec());
        Ok(())
    }

    /// Who a passkey belongs to, once the shell has verified its signature.
    #[must_use]
    pub fn passkey_user(&self, credential: &[u8]) -> Option<UserId> {
        self.users
            .iter()
            .find(|(_, user)| user.passkeys.contains(credential))
            .map(|(id, _)| *id)
    }

    /// A Factory admin drops a User's passkeys, which opens the Forge sign-in again for that User.
    ///
    /// # Errors
    /// [`Refusal::NotFactoryAdmin`] or [`Refusal::NoSuchUser`].
    pub fn drop_passkeys(&mut self, by: UserId, user: UserId) -> Result<Change, Refusal> {
        if !self.users.get(&by).is_some_and(|admin| admin.factory_admin) {
            return Err(Refusal::NotFactoryAdmin);
        }
        self.clear(user, Some(by))
    }

    /// The person who runs the deployment drops a User's passkeys with the Factory's command, which has no sign-in of its own.
    ///
    /// # Errors
    /// [`Refusal::NoSuchUser`].
    pub fn operator_drop_passkeys(&mut self, user: UserId) -> Result<Change, Refusal> {
        self.clear(user, None)
    }

    fn clear(&mut self, user: UserId, by: Option<UserId>) -> Result<Change, Refusal> {
        self.users
            .get_mut(&user)
            .ok_or(Refusal::NoSuchUser)?
            .passkeys
            .clear();
        Ok(Change::PasskeysDropped { user, by })
    }

    /// A User adopts a Project: they become its first admin.
    ///
    /// # Errors
    /// [`Refusal::NoSuchUser`].
    pub fn adopt(&mut self, user: UserId, project: &ProjectId) -> Result<(), Refusal> {
        if !self.users.contains_key(&user) {
            return Err(Refusal::NoSuchUser);
        }
        if self.projects.contains_key(project) {
            return Err(Refusal::AlreadyAdopted);
        }
        self.projects
            .entry(project.clone())
            .or_default()
            .insert(user, Access::Admin);
        Ok(())
    }

    /// An admin of a Project grants a User Access to it.
    ///
    /// # Errors
    /// [`Refusal::NotProjectAdmin`] or [`Refusal::NoSuchUser`].
    pub fn grant(
        &mut self,
        by: UserId,
        project: &ProjectId,
        user: UserId,
        access: Access,
    ) -> Result<(), Refusal> {
        if self.access(by, project) != Some(Access::Admin) {
            return Err(Refusal::NotProjectAdmin);
        }
        if !self.users.contains_key(&user) {
            return Err(Refusal::NoSuchUser);
        }
        self.projects
            .entry(project.clone())
            .or_default()
            .insert(user, access);
        Ok(())
    }

    /// What a User may do in a Project: what they were granted, and at least read for a Factory admin, who is not an admin of a Project by
    /// that alone.
    #[must_use]
    pub fn access(&self, user: UserId, project: &ProjectId) -> Option<Access> {
        let granted = self
            .projects
            .get(project)
            .and_then(|grants| grants.get(&user))
            .copied();
        let factory_admin = self
            .users
            .get(&user)
            .is_some_and(|found| found.factory_admin);
        match (granted, factory_admin) {
            (Some(access), _) => Some(access),
            (None, true) => Some(Access::Read),
            (None, false) => None,
        }
    }

    /// Whether a User may do what `needed` says in a Project.
    #[must_use]
    pub fn may(&self, user: UserId, project: &ProjectId, needed: Access) -> bool {
        self.access(user, project)
            .is_some_and(|access| access >= needed)
    }
}
