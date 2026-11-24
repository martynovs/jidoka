//! The secrets the Factory holds ([ADR 0010](../../../docs/adr/0010-secrets-are-envelope-encrypted.md)): each is encrypted in its row with a
//! data key of its own, and the data keys are encrypted by a key-encryption key that is never stored with them. Where that key comes from is
//! [`Keys`]: a seed in an environment variable ([`Seed`]) today; `OpenBao`'s Transit engine and AWS KMS later, each as one more [`Keys`], since
//! each encrypts and decrypts a data key under a named key bound to a context, which is all the Factory asks of one.

mod error;
mod keys;
mod secret;
mod vault;

pub use error::Error;
pub use keys::{Keys, Seed};
pub use secret::Secret;
pub use vault::{Sealed, Vault};
