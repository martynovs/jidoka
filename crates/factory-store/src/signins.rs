//! The sign-ins of the UI API, kept by the same store as the rest of its state: a change is the rules of `jidoka_auth::SignInBook` applied to
//! the sign-in it concerns, and a sign-in made or ended is an Event. The sign-ins of a User whose passkeys a change of the directory dropped end
//! in that change's transaction.

use jidoka_auth::{Lifetime, Method, SignIn, SignInId, UserId};

use crate::Error;

/// The sign-ins.
pub trait SignIns: Send + Sync {
    /// A User signed in, by the Forge or a passkey, as the cookie `id` names.
    ///
    /// # Errors
    /// [`Error::SignIn`] when the name is taken, [`Error::Storage`] when the database fails.
    fn sign_in(&self, id: &SignInId, user: UserId, method: Method, at: i64) -> Result<(), Error>;

    /// The User a cookie names at `at`, if its sign-in is alive: it is used, so its idle time starts again. One that is not alive is removed.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn look_up_sign_in(
        &self,
        id: &SignInId,
        at: i64,
        life: Lifetime,
    ) -> Result<Option<UserId>, Error>;

    /// A sign-in ended by the person. Whether it was there.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn sign_out(&self, id: &SignInId, at: i64) -> Result<bool, Error>;

    /// The sign-ins that are no longer alive at `at` are removed. How many.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn sweep_sign_ins(&self, at: i64, life: Lifetime) -> Result<usize, Error>;

    /// The sign-ins of a User, as they stand, expired or not.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn sign_ins_of(&self, user: UserId) -> Result<Vec<(SignInId, SignIn)>, Error>;
}

/// A sign-in as a table keeps it: the hash that names it, the User's number, `forge` or `passkey`, and two times.
pub type SignInRow = (String, u64, String, i64, i64);

/// A sign-in as a row.
#[must_use]
pub fn sign_in_row(id: &SignInId, sign_in: &SignIn) -> SignInRow {
    let method = match sign_in.method {
        Method::Forge => "forge",
        Method::Passkey => "passkey",
    };
    (
        id.0.clone(),
        sign_in.user.0,
        method.to_owned(),
        sign_in.created,
        sign_in.last_seen,
    )
}

/// A sign-in from a row.
///
/// # Errors
/// What is wrong with the row.
pub fn sign_in_of(row: SignInRow) -> Result<(SignInId, SignIn), String> {
    let (id, user, method, created, last_seen) = row;
    let method = match method.as_str() {
        "forge" => Method::Forge,
        "passkey" => Method::Passkey,
        other => return Err(format!("a sign-in made by {other:?}")),
    };
    Ok((
        SignInId(id),
        SignIn {
            user: UserId(user),
            method,
            created,
            last_seen,
        },
    ))
}
