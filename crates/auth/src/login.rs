//! The port of the first sign-in by a Forge account ([sign-in research](../../../docs/research/sign-in.md)): what the Factory asks of a Forge,
//! with the checking of its answer (the state, the issuer, the nonce, the code exchange) on the other side of it. This crate decides what the
//! account it is told of may do; whether the Forge said it is the adapter's.

use crate::Account;

/// What one attempt to sign in keeps between the redirect to the Forge and the redirect back: random, one browser's, used once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    /// Echoed by the Forge on the way back, so that the way back is the browser's own.
    pub state: String,
    /// Echoed in the ID token of an `OpenID` Connect Forge.
    pub nonce: String,
    /// The secret half of the PKCE challenge.
    pub verifier: String,
}

/// Why a Forge did not say who a code is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginFailure {
    /// The Forge refused the code, or an answer that fails a check: a wrong issuer, audience, nonce or time.
    Refused(String),
    /// The Forge could not be reached.
    Unreachable(String),
    /// The Forge answered with what the Factory cannot read.
    Unreadable(String),
}

/// The Forges a person may sign in with, and what a sign-in at one of them takes.
pub trait ForgeLogin: Send + Sync {
    /// The Forges, by the name the configuration gives each and its kind.
    fn forges(&self) -> Vec<(String, String)>;

    /// Where the browser goes to sign in at `forge`, which sends it back to `redirect_uri`; `None` for a Forge there is none of.
    fn authorize_url(&self, forge: &str, redirect_uri: &str, attempt: &Attempt) -> Option<String>;

    /// The account that the Forge says `code` stands for, for this attempt.
    ///
    /// # Errors
    /// [`LoginFailure`] when the Forge does not say.
    fn identify(
        &self,
        forge: &str,
        redirect_uri: &str,
        code: &str,
        attempt: &Attempt,
    ) -> Result<Account, LoginFailure>;
}
