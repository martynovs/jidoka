//! The Outpost's identity on the link: a key whose public half is the endpoint id that a User registers. It is made at the first start and
//! kept in the Outpost's own store, sealed, so that the id stays the same as long as the database does.

use anyhow::{Context as _, Result};
use jidoka_outpost_store::Secrets;
use jidoka_secrets::{Secret, Vault};
use jidoka_transport::{SecretKey, key_from_hex, key_to_hex};

/// The name of the secret that is the key of the link: the context it is sealed for.
pub const NAME: &str = "outpost/node_key";

/// The key of the link, made and kept at the first call and read at every other.
///
/// # Errors
/// When the store fails, or what it holds is not a key or does not open (the seed it was sealed under is not one of those given).
pub fn node_key<S: Secrets>(store: &S, vault: &Vault) -> Result<SecretKey> {
    if store.secret(NAME)?.is_none() {
        let made = vault.seal(NAME, &Secret::new(&key_to_hex(&SecretKey::generate())))?;
        // Another Outpost on the same database that makes one at the same time wins, or this one does: the key is the one that was kept.
        store.keep_secret(NAME, &made)?;
    }
    let sealed = store
        .secret(NAME)?
        .context("the key of the link was kept and is gone")?;
    let text = vault.open(NAME, &sealed)?;
    key_from_hex(text.expose()).context("what is kept as the key of the link is not a key")
}
