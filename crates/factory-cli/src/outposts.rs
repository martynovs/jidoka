//! The Outposts that the Factory serves: those that a User registered in the UI, which the Directory keeps. What reads them on every
//! connection, every pass and every request reads a copy that is kept up to date, so that none of them waits for the database.

use std::collections::BTreeSet;
use std::sync::{Arc, PoisonError, RwLock};

use jidoka_factory_store::{Admins, Error, People};

/// The ids of the registered Outposts, shared.
#[derive(Clone, Default)]
pub struct Outposts(Arc<RwLock<BTreeSet<String>>>);

impl Outposts {
    /// These Outposts and no others, whatever the Directory says.
    #[must_use]
    pub fn fixed(ids: impl IntoIterator<Item = String>) -> Self {
        Self(Arc::new(RwLock::new(ids.into_iter().collect())))
    }

    /// The ids, in order.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Whether an endpoint id is a registered Outpost's.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }

    /// Admit a newly enrolled Outpost immediately without waiting for the next Directory refresh.
    pub fn insert(&self, id: String) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id);
    }

    /// Make the copy say what the Directory says now. Blocking: the store is.
    ///
    /// # Errors
    /// [`Error`] when the store fails: the copy is as it was.
    pub fn refresh<S: People>(&self, store: &S, admins: &Admins) -> Result<(), Error> {
        let registered: BTreeSet<String> = store
            .directory(admins)?
            .outposts()
            .keys()
            .cloned()
            .collect();
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = registered;
        Ok(())
    }
}
