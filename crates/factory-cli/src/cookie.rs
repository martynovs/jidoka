//! The cookie of the UI API ([sign-in research](../../../docs/research/sign-in.md)): a random 256-bit value that only the browser holds, whose
//! SHA-256 names the sign-in in the store, so that a read of the store gives no cookie. `__Host-` makes the browser refuse it from another
//! origin or path, `Secure`, `HttpOnly` and `SameSite=Strict` keep it from scripts and cross-site requests.

use std::sync::Arc;

use jidoka_auth::{Lifetime, SignInId};
use jidoka_factory_store::SignIns;
use sha2::{Digest as _, Sha256};

use crate::clock;
use crate::ui::{CallerFuture, Callers};

/// The name of the cookie.
pub const NAME: &str = "__Host-signin";

/// How long a sign-in lives: unused for half an hour, or a day whatever its use.
pub const LIFETIME: Lifetime = Lifetime {
    idle: 30 * 60 * 1000,
    absolute: 24 * 60 * 60 * 1000,
};

/// Bytes as lower-case hexadecimal digits.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

/// A new cookie value: 256 bits from the system's random source, as 64 hexadecimal digits.
///
/// # Errors
/// What the random source says when it fails.
pub fn new_value() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(hex(&bytes))
}

/// What names the sign-in of a cookie's value: its SHA-256, as hexadecimal digits.
#[must_use]
pub fn id_of(value: &str) -> SignInId {
    let digest = Sha256::digest(value.as_bytes());
    SignInId(hex(&digest))
}

/// The `Set-Cookie` text that gives a browser the value.
#[must_use]
pub fn set(value: &str) -> String {
    format!(
        "{NAME}={value}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        LIFETIME.absolute / 1000
    )
}

/// The `Set-Cookie` text that takes the cookie from a browser.
#[must_use]
pub fn clear() -> String {
    format!("{NAME}=; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
}

/// The value of the cookie that a request carries: a cookie of exactly this name, whichever `Cookie` header it is in.
#[must_use]
pub fn value_of(headers: &http::HeaderMap) -> Option<String> {
    headers
        .get_all(http::header::COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, value)| *name == NAME && !value.is_empty())
        .map(|(_, value)| value.to_owned())
}

/// The sign-in of the cookie a request carries, as the store keeps it: a request is from the User of a sign-in that is alive, and uses it.
pub struct CookieCallers<S> {
    store: Arc<S>,
}

impl<S: SignIns + 'static> CookieCallers<S> {
    /// Callers known by the sign-ins of `store`.
    #[must_use]
    pub fn new(store: Arc<S>) -> Self {
        Self { store }
    }
}

impl<S: SignIns + 'static> Callers for CookieCallers<S> {
    fn user<'a>(&'a self, request: &'a http::request::Parts) -> CallerFuture<'a> {
        let Some(value) = value_of(&request.headers) else {
            return Box::pin(std::future::ready(None));
        };
        let store = Arc::clone(&self.store);
        Box::pin(async move {
            let id = id_of(&value);
            let found = tokio::task::spawn_blocking(move || {
                store.look_up_sign_in(&id, clock::now_ms(), LIFETIME)
            })
            .await;
            // A store that fails, or a task that does not finish, names no one: the request is not served as anyone's.
            found.ok().and_then(Result::ok).flatten()
        })
    }
}

/// Whether a request that may change something comes from the Factory's own pages. A browser says where a request comes from, and a request
/// that another site made carries the cookie too: `Sec-Fetch-Site` must say `same-origin` (or `none`, a person's own navigation), and where a
/// browser sends no such header, `Origin` must be the Factory's `origin`. A request that says neither is not a browser's, which sends the
/// cookie of no one else's making. Safe methods change nothing and pass.
#[must_use]
pub fn from_our_pages(
    method: &http::Method,
    headers: &http::HeaderMap,
    origin: Option<&str>,
) -> bool {
    if matches!(
        *method,
        http::Method::GET | http::Method::HEAD | http::Method::OPTIONS
    ) {
        return true;
    }
    if let Some(site) = headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
    {
        return site == "same-origin" || site == "none";
    }
    match headers.get(http::header::ORIGIN) {
        None => true,
        Some(sent) => origin.is_some_and(|own| sent.to_str().is_ok_and(|sent| sent == own)),
    }
}
