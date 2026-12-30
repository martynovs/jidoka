//! The port of passkeys ([sign-in research](../../../mdbook/research/README.md#sign-in)): the registration of an authenticator and the sign-in with one,
//! each a challenge the Factory sends and an answer the browser gives. What the answer proves (the origin, the challenge, the signature, user
//! verification, the counter) is on the other side of the port; this crate keeps whose credential it is, once.

/// Why a passkey ceremony is not completed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasskeyFailure {
    /// The answer fails a check: another origin or challenge, a signature that is not the key's, no user verification, a counter that went back.
    Refused(String),
    /// The answer, the state or a record is not what the port reads.
    Unreadable(String),
}

/// A credential that was registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    /// The credential's id, which belongs to one User.
    pub credential: Vec<u8>,
    /// What the Factory keeps of it to verify a sign-in: the public key, the counter and flags, as text the port reads back.
    pub record: String,
}

/// A credential that signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asserted {
    /// The credential's id.
    pub credential: Vec<u8>,
    /// Its record with the counter and flags the sign-in changed, when it changed them.
    pub record: Option<String>,
}

/// What the Factory sends the browser, and keeps for the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ceremony {
    /// The challenge, as JSON for `navigator.credentials`.
    pub challenge: String,
    /// What the Factory keeps for the answer, as text the port reads back.
    pub state: String,
}

/// Passkeys, for the Factory at one origin.
pub trait Passkeys: Send + Sync {
    /// A User registers an authenticator. `existing` are the ids of those they have: an authenticator that has one of them is refused.
    ///
    /// # Errors
    /// [`PasskeyFailure`] when the ceremony cannot begin.
    fn start_registration(
        &self,
        user: u64,
        username: &str,
        existing: &[Vec<u8>],
    ) -> Result<Ceremony, PasskeyFailure>;

    /// The browser answers the registration.
    ///
    /// # Errors
    /// [`PasskeyFailure`] when the answer is refused or cannot be read.
    fn finish_registration(&self, answer: &str, state: &str) -> Result<Registered, PasskeyFailure>;

    /// A person signs in with one of `records`, those of the User they name.
    ///
    /// # Errors
    /// [`PasskeyFailure`] when the ceremony cannot begin.
    fn start_sign_in(&self, records: &[String]) -> Result<Ceremony, PasskeyFailure>;

    /// The browser answers the sign-in: which of `records` it is, and the record as the sign-in changed it.
    ///
    /// # Errors
    /// [`PasskeyFailure`] when the answer is refused or cannot be read.
    fn finish_sign_in(
        &self,
        answer: &str,
        state: &str,
        records: &[String],
    ) -> Result<Asserted, PasskeyFailure>;
}
