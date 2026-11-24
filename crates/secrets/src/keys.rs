use std::collections::BTreeMap;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::Error;
use crate::secret::Secret;

/// Where the key-encryption key comes from. A data key is wrapped under a named key and bound to a context (the row it protects), and is
/// unwrapped with the same two; `current` names the key new data keys are wrapped under. The calls block, as the store's do.
pub trait Keys: Send + Sync {
    /// The name of the key that new data keys are wrapped under.
    fn current(&self) -> &str;

    /// Wrap a data key under the key `key`, bound to `context`.
    ///
    /// # Errors
    /// [`Error::UnknownKey`] when the Factory has no such key.
    fn wrap(&self, key: &str, data_key: &[u8], context: &[u8]) -> Result<Vec<u8>, Error>;

    /// The data key that `wrapped` holds, which was wrapped under `key` for `context`.
    ///
    /// # Errors
    /// [`Error::UnknownKey`] when the Factory has no such key, [`Error::Unsealed`] when the wrapped key is not one for this context.
    fn unwrap(
        &self,
        key: &str,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, Error>;
}

/// Key-encryption keys derived from seeds that the deployment gives in its environment: the first seed is the current key, and the others
/// are the keys that earlier secrets were sealed under, kept until they are all sealed under the current one. A seed is the secret of the
/// deployment, so it is at least 32 random bytes in text; a seed that is easy to guess makes every key made from it easy to guess.
pub struct Seed {
    current: String,
    keys: BTreeMap<String, Zeroizing<[u8; 32]>>,
}

const NONCE: usize = 12;
const SALT: &[u8] = b"jidoka secrets: key-encryption key";

impl Seed {
    /// The keys of these seeds, the first being the current one.
    ///
    /// # Errors
    /// [`Error::EmptySeed`] when a seed says nothing or there is none.
    pub fn new(seeds: &[Secret]) -> Result<Self, Error> {
        let mut keys = BTreeMap::new();
        let mut current = None;
        for seed in seeds {
            let text = seed.expose().trim();
            if text.is_empty() {
                return Err(Error::EmptySeed);
            }
            let mut key = Zeroizing::new([0_u8; 32]);
            Hkdf::<Sha256>::new(Some(SALT), text.as_bytes())
                .expand(b"aes-256-gcm", key.as_mut_slice())
                .map_err(|_unused| Error::EmptySeed)?;
            let name = name_of(key.as_slice());
            current.get_or_insert_with(|| name.clone());
            keys.insert(name, key);
        }
        Ok(Self {
            current: current.ok_or(Error::EmptySeed)?,
            keys,
        })
    }

    fn cipher(&self, key: &str) -> Result<Aes256Gcm, Error> {
        let key = self
            .keys
            .get(key)
            .ok_or_else(|| Error::UnknownKey(key.to_owned()))?;
        Aes256Gcm::new_from_slice(key.as_slice()).map_err(|_unused| Error::Unsealed)
    }
}

/// What names a key: the start of the hash of the key, so that the name says which seed without being of use to anyone who has it.
fn name_of(key: &[u8]) -> String {
    Sha256::digest(key)
        .iter()
        .take(8)
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

impl Keys for Seed {
    fn current(&self) -> &str {
        &self.current
    }

    fn wrap(&self, key: &str, data_key: &[u8], context: &[u8]) -> Result<Vec<u8>, Error> {
        let cipher = self.cipher(key)?;
        let mut nonce = [0_u8; NONCE];
        getrandom::fill(&mut nonce).map_err(|error| Error::NoRandomness(error.to_string()))?;
        let sealed = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: data_key,
                    aad: context,
                },
            )
            .map_err(|_unused| Error::Unsealed)?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    fn unwrap(
        &self,
        key: &str,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let cipher = self.cipher(key)?;
        let (nonce, sealed) = wrapped.split_at_checked(NONCE).ok_or(Error::Unsealed)?;
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: sealed,
                    aad: context,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_unused| Error::Unsealed)
    }
}
