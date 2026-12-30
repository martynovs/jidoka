//! The port of the first sign-in by a Forge account ([sign-in research](../../../mdbook/research/README.md#sign-in)): what the Factory asks of a Forge,
//! with the checking of its answer (the state, the issuer, the nonce, the code exchange) on the other side of it. This crate decides what the
//! account it is told of may do; whether the Forge said it is the adapter's.

use url::Url;

use crate::Account;

/// The canonical address of a Forge instance or API. A path is part of the address.
#[must_use]
pub fn forge_endpoint(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim_end_matches('/')).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    // A dot segment at the end can introduce a trailing slash during parsing.
    if url.path().len() > 1 && url.path().ends_with('/') {
        Url::parse(url.as_str().trim_end_matches('/')).ok()
    } else {
        Some(url)
    }
}

/// Where a GitHub access token is exchanged for the account it identifies.
#[must_use]
pub fn github_api(api: Option<&str>) -> &str {
    api.unwrap_or("https://api.github.com")
}

/// The endpoint whose accounts a sign-in Forge identifies, not necessarily its browser address.
#[must_use]
pub fn forge_identity_endpoint(kind: &str, url: &str, api: Option<&str>) -> Option<Url> {
    forge_endpoint(match kind {
        "github" => github_api(api),
        "forgejo" | "gitea" | "gitlab" => url,
        _ => return None,
    })
}

#[test]
fn an_unknown_forge_kind_cannot_claim_a_known_identity_endpoint() {
    let api = "https://api.github.com";
    assert_eq!(forge_identity_endpoint("unknown", api, Some(api)), None);
}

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

    /// The account that the Forge says `code` stands for, for this attempt sent to `authorized_at`.
    ///
    /// # Errors
    /// [`LoginFailure`] when the Forge does not say.
    fn identify(
        &self,
        forge: &str,
        redirect_uri: &str,
        code: &str,
        attempt: &Attempt,
        authorized_at: &str,
    ) -> Result<Account, LoginFailure>;
}
