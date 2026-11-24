use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use zeroize::Zeroizing;

use crate::error::Error;
use crate::keys::Keys;
use crate::secret::Secret;

/// A secret as the database keeps it: encrypted under a data key of its own, which is wrapped under a key-encryption key that the row names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// The key-encryption key the data key is wrapped under.
    pub key: String,
    /// The data key, wrapped.
    pub wrapped: Vec<u8>,
    /// The nonce of the encryption of the secret.
    pub nonce: Vec<u8>,
    /// The secret, encrypted.
    pub ciphertext: Vec<u8>,
    /// What the API may show of it: the last four characters, or nothing for a secret too short to show any of.
    pub last_four: String,
}

/// Seals and opens secrets with the keys it is given.
pub struct Vault {
    keys: Arc<dyn Keys>,
}

impl Vault {
    /// A vault over `keys`.
    #[must_use]
    pub fn new(keys: Arc<dyn Keys>) -> Self {
        Self { keys }
    }

    /// The name of the key-encryption key that new secrets are sealed under.
    #[must_use]
    pub fn current(&self) -> &str {
        self.keys.current()
    }

    /// Seal a secret for the row `context` names, under a data key made for it. What is sealed opens only for the same context.
    ///
    /// # Errors
    /// [`Error::NoRandomness`] when the system gives no random bytes, or what the keys say.
    pub fn seal(&self, context: &str, secret: &Secret) -> Result<Sealed, Error> {
        let mut data_key = Zeroizing::new([0_u8; 32]);
        random(data_key.as_mut_slice())?;
        let mut nonce = [0_u8; 12];
        random(&mut nonce)?;
        let ciphertext = Aes256Gcm::new_from_slice(data_key.as_slice())
            .map_err(|_unused| Error::Unsealed)?
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: secret.expose().as_bytes(),
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_unused| Error::Unsealed)?;
        let key = self.keys.current().to_owned();
        let wrapped = self
            .keys
            .wrap(&key, data_key.as_slice(), context.as_bytes())?;
        Ok(Sealed {
            key,
            wrapped,
            nonce: nonce.to_vec(),
            ciphertext,
            last_four: last_four(secret.expose()),
        })
    }

    /// The secret that `sealed` holds, for the row `context` names.
    ///
    /// # Errors
    /// [`Error::UnknownKey`] when the Factory has not the key it was wrapped under, [`Error::Unsealed`] when it was changed or is not of this
    /// row.
    pub fn open(&self, context: &str, sealed: &Sealed) -> Result<Secret, Error> {
        if sealed.nonce.len() != 12 {
            return Err(Error::Unsealed);
        }
        let data_key = self
            .keys
            .unwrap(&sealed.key, &sealed.wrapped, context.as_bytes())?;
        let plain = Aes256Gcm::new_from_slice(&data_key)
            .map_err(|_unused| Error::Unsealed)?
            .decrypt(
                Nonce::from_slice(&sealed.nonce),
                Payload {
                    msg: &sealed.ciphertext,
                    aad: context.as_bytes(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_unused| Error::Unsealed)?;
        let text = std::str::from_utf8(&plain).map_err(|_unused| Error::Unsealed)?;
        Ok(Secret::new(text))
    }

    /// The same secret with its data key wrapped under the current key-encryption key, which is how a key is rotated: the secret itself is
    /// not decrypted or encrypted again, and what was sealed under the current key is returned as it is.
    ///
    /// # Errors
    /// What [`Vault::open`] says of the data key.
    pub fn rewrap(&self, context: &str, sealed: &Sealed) -> Result<Sealed, Error> {
        if sealed.key == self.keys.current() {
            return Ok(sealed.clone());
        }
        let data_key = self
            .keys
            .unwrap(&sealed.key, &sealed.wrapped, context.as_bytes())?;
        let key = self.keys.current().to_owned();
        let wrapped = self.keys.wrap(&key, &data_key, context.as_bytes())?;
        Ok(Sealed {
            key,
            wrapped,
            ..sealed.clone()
        })
    }
}

fn random(bytes: &mut [u8]) -> Result<(), Error> {
    getrandom::fill(bytes).map_err(|error| Error::NoRandomness(error.to_string()))
}

/// The last four characters of a secret that is long enough to show them of: shorter, nothing.
fn last_four(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() < 12 {
        return String::new();
    }
    chars.iter().skip(chars.len() - 4).collect()
}
