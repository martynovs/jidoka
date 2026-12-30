//! What is begun and finished in two requests ([sign-in research](../../../mdbook/research/README.md#sign-in)): a Forge sign-in is begun by a redirect
//! and finished by the Forge's redirect back, a passkey ceremony by a challenge and its answer. What the first request keeps for the second is
//! used once and before it expires, and a use that finds it expired or of another kind uses nothing up for the one it is not for.

use std::collections::BTreeMap;

/// What names a pending record: the hash of the cookie's value, which the shell makes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PendingId(pub String);

/// A pending record: what it is for, what it keeps, and when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// What it is for: `forge-sign-in`, `passkey-registration` and so on.
    pub kind: String,
    /// What the first request kept, as text the shell reads back.
    pub payload: String,
    /// When it ends, in milliseconds since the epoch.
    pub expires: i64,
}

/// Why the book refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A record of that name exists.
    NameTaken,
}

/// The pending records of the Factory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingBook {
    rows: BTreeMap<PendingId, Pending>,
}

impl PendingBook {
    /// The book as it was stored.
    #[must_use]
    pub fn restore(rows: BTreeMap<PendingId, Pending>) -> Self {
        Self { rows }
    }

    /// Every record, expired or not.
    #[must_use]
    pub fn rows(&self) -> &BTreeMap<PendingId, Pending> {
        &self.rows
    }

    /// A first request keeps something for a second.
    ///
    /// # Errors
    /// [`Refusal::NameTaken`].
    pub fn put(&mut self, id: PendingId, pending: Pending) -> Result<(), Refusal> {
        if self.rows.contains_key(&id) {
            return Err(Refusal::NameTaken);
        }
        self.rows.insert(id, pending);
        Ok(())
    }

    /// A second request takes what the first kept: it is the payload if the record is of this `kind` and has not ended at `now`, and the
    /// record is gone either way. A record of another kind is left where it is, for the request it is for.
    pub fn take(&mut self, id: &PendingId, kind: &str, now: i64) -> Option<String> {
        if self.rows.get(id)?.kind != kind {
            return None;
        }
        let pending = self.rows.remove(id)?;
        (now < pending.expires).then_some(pending.payload)
    }

    /// The records that have ended at `now` are removed. How many.
    pub fn sweep(&mut self, now: i64) -> usize {
        let before = self.rows.len();
        self.rows.retain(|_, pending| now < pending.expires);
        before - self.rows.len()
    }
}
