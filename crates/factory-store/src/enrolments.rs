//! One-time hashed Outpost enrolment codes ([ADR 0019](../../../docs/adr/0019-an-outpost-is-enrolled-with-a-one-time-code.md))
//! and Outpost Event stream epoch resets for database-loss recovery.

use jidoka_auth::UserId;

use crate::{Admins, Error};

/// A pending Outpost enrolment code (never carrying the secret or its hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolment {
    /// Opaque identifier used to list or cancel this code.
    pub id: String,
    /// The User who created this code and will own the enrolled Outpost.
    pub owner: UserId,
    /// When the code was created, in milliseconds since the Unix epoch.
    pub created_at: i64,
    /// When the code expires, in milliseconds since the Unix epoch.
    pub expires_at: i64,
}

/// Why an enrolment redemption was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrolRefusal {
    /// No enrolment code matched the presented hash.
    Invalid,
    /// The matched code is past its expiry time.
    Expired,
    /// The matched code was already redeemed.
    Spent,
    /// The matched code was cancelled.
    Cancelled,
    /// The calling Outpost's endpoint id is already registered.
    AlreadyRegistered,
}

impl EnrolRefusal {
    /// Short `snake_case` reason recorded in `enrolment_refused` Events.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Expired => "expired",
            Self::Spent => "spent",
            Self::Cancelled => "cancelled",
            Self::AlreadyRegistered => "already_registered",
        }
    }
}

/// Outcome of attempting to cancel a pending enrolment code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelEnrolment {
    /// The pending code was cancelled.
    Cancelled,
    /// No pending code of that id exists.
    NotFound,
    /// The caller is neither the code's owner nor a Factory admin.
    Forbidden,
}

/// Constant-time equality of a stored digest slice against a 32-byte candidate digest.
#[must_use]
pub fn ct_eq_32(stored: &[u8], candidate: &[u8; 32]) -> bool {
    if stored.len() != 32 {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in stored.iter().zip(candidate.iter()) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

/// The Event stream key for an Outpost at `epoch`: epoch 0 uses `outpost` directly (backwards-compatible),
/// and re-registered epochs use `<outpost>#<epoch>`.
#[must_use]
pub fn stream_key(outpost: &str, epoch: u64) -> String {
    if epoch == 0 {
        outpost.to_owned()
    } else {
        format!("{outpost}#{epoch}")
    }
}

/// Store operations for one-time Outpost enrolment codes and Event stream resets.
pub trait Enrolments: Send + Sync {
    /// Persist a newly minted enrolment code (storing only `code_hash`) and append an `enrolment_made` Event.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn create_enrolment(
        &self,
        id: &str,
        owner: UserId,
        code_hash: &[u8; 32],
        at: i64,
        expires_at: i64,
    ) -> Result<(), Error>;

    /// List pending (unspent, uncancelled, unexpired at `at`) enrolment codes, marking newly expired codes with `enrolment_expired` once.
    /// When `owner` is `Some(u)`, returns only codes owned by `u`; when `None`, returns all pending codes.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn list_enrolments(&self, owner: Option<UserId>, at: i64) -> Result<Vec<Enrolment>, Error>;

    /// Cancel a pending enrolment code if `actor` owns it or `is_admin` is true, recording `enrolment_cancelled`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn cancel_enrolment(
        &self,
        id: &str,
        actor: UserId,
        is_admin: bool,
        at: i64,
    ) -> Result<CancelEnrolment, Error>;

    /// Atomically redeem a code matching `code_hash` (in constant time) for `outpost`: marks the code spent, registers `outpost`
    /// in the Directory under the code's owner, and records `enrolment_redeemed`. On refusal, records `enrolment_refused` (and
    /// `enrolment_expired` once if expired) with zero code material.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn redeem_enrolment(
        &self,
        admins: &Admins,
        outpost: &str,
        code_hash: &[u8; 32],
        at: i64,
    ) -> Result<Result<UserId, EnrolRefusal>, Error>;

    /// Record a refused enrolment attempt (such as malformed format or rate limit) with zero code material.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_enrolment_refusal(&self, outpost: &str, reason: &str, at: i64) -> Result<(), Error>;

    /// Count `enrolment_refused` Events with `at >= since`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn count_enrolment_refusals(&self, since: i64) -> Result<u32, Error>;

    /// Increment an Outpost's Event stream epoch so its next `held` returns `0` while keeping prior Events as history.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn reregister_outpost(&self, outpost: &str, at: i64) -> Result<u64, Error>;
}
