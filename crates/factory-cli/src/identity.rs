//! The Factory's identity on the link to the Outposts: a key whose public half is the endpoint id that they dial. It is made at the first
//! start and kept in the store, sealed like every secret, so that the id stays the same as long as the database does.

use anyhow::{Context as _, Result};
use jidoka_factory_store::Registry;
use jidoka_secrets::{Secret, Vault};
use jidoka_transport::SecretKey;

/// The name of the secret that is the key of the link: the context it is sealed for.
pub const NAME: &str = "factory/node_key";

/// The key of the link, made and kept at the first call and read at every other.
///
/// # Errors
/// When the store fails, or what it holds is not a key or does not open (the seed it was sealed under was dropped).
pub fn node_key<S: Registry>(store: &S, vault: &Vault) -> Result<SecretKey> {
    if store.secret(NAME)?.is_none() {
        let fresh = SecretKey::generate();
        let made = vault.seal(NAME, &Secret::new(&hex(&fresh.to_bytes())))?;
        // Another Factory that makes one at the same time wins, or this one does: the key is the one that was kept.
        store.keep_secret(NAME, &made)?;
    }
    let sealed = store
        .secret(NAME)?
        .context("the key of the link was kept and is gone")?;
    let text = vault.open(NAME, &sealed)?;
    let bytes = unhex(text.expose()).context("what is kept as the key of the link is not a key")?;
    Ok(SecretKey::from_bytes(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let digits: Vec<u8> = text
        .chars()
        .map(|digit| {
            digit
                .to_digit(16)
                .and_then(|value| u8::try_from(value).ok())
        })
        .collect::<Option<_>>()?;
    if digits.len() != 64 {
        return None;
    }
    let mut bytes = [0_u8; 32];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
        *byte = (pair.first()? << 4) | pair.get(1)?;
    }
    Some(bytes)
}
