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
    /// The Outpost is registered already: its endpoint id has one owner.
    AlreadyRegistered,
    /// There is no such Outpost.
    NoSuchOutpost,
    /// Only the Outpost's owner and the Factory admins may do this.
    NotOwnerOrAdmin,
}

#[derive(Debug, Clone)]
struct User {
    account: Account,
    /// Whether the User was named a Factory admin by the configuration when they first signed in. They are one while the configuration names
    /// them still, so that removing the entry removes the role.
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

/// A User as the directory holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Their number.
    pub id: UserId,
    /// The Forge account they first signed in with.
    pub account: Account,
    /// Whether the deployment named them a Factory admin when they first signed in: they are one only while it still does
    /// ([`Directory::is_factory_admin`]).
    pub factory_admin: bool,
    /// Their passkeys' credentials.
    pub passkeys: BTreeSet<Vec<u8>>,
}

/// Everything a [`Directory`] holds that is not the deployment's configuration, as a store keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// The Users, in the order of their numbers.
    pub users: Vec<Listed>,
    /// The invitations not used up, in the order they were made, as Forge, username and the time they expire.
    pub invitations: Vec<(String, String, i64)>,
    /// The configured admin names that an account has signed in as.
    pub claimed: BTreeSet<(String, String)>,
    /// The Access that Users were granted in each Project that was adopted.
    pub grants: BTreeMap<ProjectId, BTreeMap<UserId, Access>>,
    /// The Outposts that were registered and their owners.
    pub outposts: BTreeMap<String, UserId>,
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
    /// The Outposts that were registered, by endpoint id, and the User who owns each.
    outposts: BTreeMap<String, UserId>,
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

    /// What the directory holds, to be kept by a store.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            users: self.users(),
            invitations: self.invitations(),
            claimed: self.claimed_names.clone(),
            grants: self.projects.clone(),
            outposts: self.outposts.clone(),
        }
    }

    /// A directory as a store kept it, with the Factory admins that the deployment's configuration names, by Forge and username.
    #[must_use]
    pub fn restore(snapshot: Snapshot, factory_admins: &[(String, String)]) -> Self {
        let next = snapshot
            .users
            .iter()
            .map(|user| user.id.0)
            .max()
            .unwrap_or(0);
        Self {
            users: snapshot
                .users
                .into_iter()
                .map(|user| {
                    (
                        user.id,
                        User {
                            account: user.account,
                            factory_admin: user.factory_admin,
                            passkeys: user.passkeys,
                        },
                    )
                })
                .collect(),
            invitations: snapshot
                .invitations
                .into_iter()
                .map(|(forge, username, expires_at)| Invitation {
                    forge,
                    username,
                    expires_at,
                })
                .collect(),
            admin_names: factory_admins.to_vec(),
            claimed_names: snapshot.claimed,
            projects: snapshot.grants,
            outposts: snapshot.outposts,
            next,
        }
    }

    /// The Users.
    #[must_use]
    pub fn users(&self) -> Vec<Listed> {
        self.users
            .iter()
            .map(|(id, user)| Listed {
                id: *id,
                account: user.account.clone(),
                factory_admin: user.factory_admin,
                passkeys: user.passkeys.clone(),
            })
            .collect()
    }

    /// The invitations not used up, as Forge, username and the time they expire.
    #[must_use]
    pub fn invitations(&self) -> Vec<(String, String, i64)> {
        self.invitations
            .iter()
            .map(|invitation| {
                (
                    invitation.forge.clone(),
                    invitation.username.clone(),
                    invitation.expires_at,
                )
            })
            .collect()
    }

    /// The configured admin names that an account has signed in as, by Forge and username.
    #[must_use]
    pub fn claimed(&self) -> &BTreeSet<(String, String)> {
        &self.claimed_names
    }

    /// The Access that Users were granted in each Project that was adopted.
    #[must_use]
    pub fn grants(&self) -> &BTreeMap<ProjectId, BTreeMap<UserId, Access>> {
        &self.projects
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
        if !self.is_factory_admin(by) {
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
        if !self.is_factory_admin(by) {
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

    /// Whether a User is a Factory admin: the configuration named them at their first sign-in and names them still.
    #[must_use]
    pub fn is_factory_admin(&self, user: UserId) -> bool {
        self.users.get(&user).is_some_and(|found| {
            found.factory_admin
                && self.admin_names.iter().any(|(forge, username)| {
                    *forge == found.account.forge && *username == found.account.username
                })
        })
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
        match (granted, self.is_factory_admin(user)) {
            (Some(access), _) => Some(access),
            (None, true) => Some(Access::Read),
            (None, false) => None,
        }
    }

    /// A User registers an Outpost's endpoint id and becomes its owner.
    ///
    /// # Errors
    /// [`Refusal::NoSuchUser`] or [`Refusal::AlreadyRegistered`].
    pub fn register_outpost(&mut self, user: UserId, outpost: &str) -> Result<(), Refusal> {
        if !self.users.contains_key(&user) {
            return Err(Refusal::NoSuchUser);
        }
        if self.outposts.contains_key(outpost) {
            return Err(Refusal::AlreadyRegistered);
        }
        self.outposts.insert(outpost.to_owned(), user);
        Ok(())
    }

    /// The Outpost's owner, or a Factory admin, removes its registration, which ends its access.
    ///
    /// # Errors
    /// [`Refusal::NoSuchOutpost`] or [`Refusal::NotOwnerOrAdmin`].
    pub fn remove_outpost(&mut self, by: UserId, outpost: &str) -> Result<(), Refusal> {
        if !self.outposts.contains_key(outpost) {
            return Err(Refusal::NoSuchOutpost);
        }
        if !self.may_act_on_outpost(by, outpost) {
            return Err(Refusal::NotOwnerOrAdmin);
        }
        self.outposts.remove(outpost);
        Ok(())
    }

    /// The Outposts that were registered and their owners.
    #[must_use]
    pub fn outposts(&self) -> &BTreeMap<String, UserId> {
        &self.outposts
    }

    /// Whether the Factory accepts a connection from this endpoint id.
    #[must_use]
    pub fn accepts(&self, outpost: &str) -> bool {
        self.outposts.contains_key(outpost)
    }

    /// Whether the Factory routes the work of a Project to an Outpost: only if its owner has write or admin Access to the Project, so that an
    /// owner who loses it stops being sent new work.
    #[must_use]
    pub fn routes(&self, outpost: &str, project: &ProjectId) -> bool {
        self.outposts
            .get(outpost)
            .is_some_and(|owner| self.may(*owner, project, Access::Write))
    }

    /// Whether a User may read and act on the Inbox of a registered Outpost, the faults of its Hosts and of itself: its owner and the Factory
    /// admins.
    #[must_use]
    pub fn may_act_on_outpost(&self, user: UserId, outpost: &str) -> bool {
        self.outposts
            .get(outpost)
            .is_some_and(|owner| *owner == user || self.is_factory_admin(user))
    }

    /// Whether a User may read a Project and its human Inbox.
    #[must_use]
    pub fn may_read(&self, user: UserId, project: &ProjectId) -> bool {
        self.may(user, project, Access::Read)
    }

    /// Whether a User, or their Manager, may answer a Handoff or an Escalation in the human Inbox of a Project.
    #[must_use]
    pub fn may_answer(&self, user: UserId, project: &ProjectId) -> bool {
        self.may(user, project, Access::Write)
    }

    /// Whether a User may do what `needed` says in a Project.
    #[must_use]
    pub fn may(&self, user: UserId, project: &ProjectId, needed: Access) -> bool {
        self.access(user, project)
            .is_some_and(|access| access >= needed)
    }
}
