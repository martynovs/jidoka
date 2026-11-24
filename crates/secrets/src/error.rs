/// Why a secret could not be sealed or opened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The secret was wrapped by a key that this Factory does not have: a seed that was dropped from the environment too early.
    #[error("the key {0} is not one this Factory has")]
    UnknownKey(String),
    /// What was sealed did not open: it was changed, it was moved from the row it was sealed for, or its key is not the one it was sealed with.
    #[error("a secret did not open: it was changed, or it is not of this row")]
    Unsealed,
    /// A seed says nothing, so every key made from it would be the same.
    #[error("a seed of the key-encryption key is empty")]
    EmptySeed,
    /// The system gave no random bytes.
    #[error("the system gave no random bytes: {0}")]
    NoRandomness(String),
}
