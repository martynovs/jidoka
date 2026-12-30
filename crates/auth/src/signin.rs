//! The sign-ins of the UI API ([access](../../../mdbook/access/users.md#invitations-and-first-sign-in), [sign-in research](../../../mdbook/research/README.md#sign-in)): what a cookie names. A
//! sign-in is made by a Forge sign-in or a passkey, ends when it has been idle or alive too long or when it is ended, and every sign-in of a User
//! ends when their passkeys are dropped. The cookie's value is the shell's; this holds the SHA-256 of it, as opaque text.

use std::collections::BTreeMap;

use crate::UserId;

/// What names a sign-in: the hash of the cookie's value, which the shell makes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SignInId(pub String);

/// How a sign-in was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// By the Forge account, before the User has a passkey.
    Forge,
    /// By a passkey.
    Passkey,
}

/// How long a sign-in lives, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetime {
    /// How long it may go unused.
    pub idle: i64,
    /// How long it may live whatever its use.
    pub absolute: i64,
}

/// A sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    /// Whose it is.
    pub user: UserId,
    /// How it was made.
    pub method: Method,
    /// When it was made.
    pub created: i64,
    /// When it was last used.
    pub last_seen: i64,
}

impl SignIn {
    /// Whether it is alive at `now`: used within the idle time and made within the absolute time.
    #[must_use]
    pub fn alive(&self, now: i64, life: Lifetime) -> bool {
        now - self.last_seen < life.idle && now - self.created < life.absolute
    }
}

/// Why the book refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A sign-in of that name exists: a name is never made twice.
    NameTaken,
}

/// The sign-ins of the Factory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SignInBook {
    rows: BTreeMap<SignInId, SignIn>,
}

impl SignInBook {
    /// The book as it was stored.
    #[must_use]
    pub fn restore(rows: BTreeMap<SignInId, SignIn>) -> Self {
        Self { rows }
    }

    /// Every sign-in, expired or not.
    #[must_use]
    pub fn rows(&self) -> &BTreeMap<SignInId, SignIn> {
        &self.rows
    }

    /// A User signed in at `now`.
    ///
    /// # Errors
    /// [`Refusal::NameTaken`].
    pub fn issue(
        &mut self,
        id: SignInId,
        user: UserId,
        method: Method,
        now: i64,
    ) -> Result<(), Refusal> {
        if self.rows.contains_key(&id) {
            return Err(Refusal::NameTaken);
        }
        self.rows.insert(
            id,
            SignIn {
                user,
                method,
                created: now,
                last_seen: now,
            },
        );
        Ok(())
    }

    /// The User a name stands for at `now`, if its sign-in is alive: it was used, so its idle time starts again. A sign-in that is not alive
    /// is gone, and a name once gone is no one's.
    pub fn look_up(&mut self, id: &SignInId, now: i64, life: Lifetime) -> Option<UserId> {
        let alive = self.rows.get(id)?.alive(now, life);
        if !alive {
            self.rows.remove(id);
            return None;
        }
        let row = self.rows.get_mut(id)?;
        row.last_seen = now;
        Some(row.user)
    }

    /// A sign-in is ended, by the person or by the Factory. Whether it was there.
    pub fn end(&mut self, id: &SignInId) -> bool {
        self.rows.remove(id).is_some()
    }

    /// Every sign-in of a User is ended, as when their passkeys are dropped. How many.
    pub fn end_all(&mut self, user: UserId) -> usize {
        let before = self.rows.len();
        self.rows.retain(|_, row| row.user != user);
        before - self.rows.len()
    }

    /// The sign-ins that are no longer alive at `now` are removed. How many.
    pub fn sweep(&mut self, now: i64, life: Lifetime) -> usize {
        let before = self.rows.len();
        self.rows.retain(|_, row| row.alive(now, life));
        before - self.rows.len()
    }
}

/// The Users whose passkeys the change from `before` to `after` dropped: those who had a passkey that they no longer have.
#[must_use]
pub fn passkeys_dropped(before: &crate::Snapshot, after: &crate::Snapshot) -> Vec<UserId> {
    before
        .users
        .iter()
        .filter(|was| {
            after
                .users
                .iter()
                .find(|now| now.id == was.id)
                .is_some_and(|now| !was.passkeys.is_subset(&now.passkeys))
        })
        .map(|was| was.id)
        .collect()
}
