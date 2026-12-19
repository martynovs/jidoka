//! Shared Subscription quota reports and advertised Outpost model capabilities.

use std::collections::BTreeMap;

use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};

use crate::Error;

/// Shared Subscription quota reports and advertised `(Host, Agent kind, model, Subscription)` capabilities.
pub trait Quotas: Send + Sync {
    /// Replace the capabilities advertised by `outpost`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_capabilities(&self, outpost: &str, capabilities: &[Capability]) -> Result<(), Error>;

    /// All currently advertised capabilities across all Outposts.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn capabilities(&self) -> Result<Vec<Capability>, Error>;

    /// Record real quota reports; each Subscription row is updated when `reported_at_ms` is at least as recent as the stored report.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn upsert_quotas(&self, reports: &[QuotaReport]) -> Result<(), Error>;

    /// Current shared quota reports keyed by [`SubscriptionId`].
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn quotas(&self) -> Result<BTreeMap<SubscriptionId, QuotaReport>, Error>;
}
