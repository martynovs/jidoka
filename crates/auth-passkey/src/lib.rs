//! Passkeys on `webauthn-rs` ([sign-in research](../../../mdbook/research/README.md#sign-in)): the registration of an authenticator and the sign-in with
//! one, behind `jidoka_auth::Passkeys`. The Factory is the Relying Party at one origin. User verification is required and attestation is `none`.
//! What the Factory keeps is a record per credential, as JSON, and the state of a ceremony as JSON, both of `webauthn-rs`'s own types.

use jidoka_auth::{Asserted, Ceremony, PasskeyFailure, Passkeys, Registered};
use url::Url;
use webauthn_rs::prelude::{
    CredentialID, Passkey, PasskeyAuthentication, PasskeyRegistration, PublicKeyCredential,
    RegisterPublicKeyCredential, Uuid, Webauthn, WebauthnBuilder,
};

/// What a user handle is made of: opaque, with no name in it. The User's number is the rest.
const HANDLE: u64 = 0x6a69_646f_6b61_7061;

/// The Factory as the Relying Party of its origin.
pub struct Relying {
    webauthn: Webauthn,
}

impl Relying {
    /// The Relying Party for the Factory served at `origin`, whose host is the Relying Party's id: a passkey is bound to it, so a Factory that
    /// moves to another host leaves its passkeys behind.
    ///
    /// # Errors
    /// What is wrong with the origin.
    pub fn new(origin: &str, name: &str) -> Result<Self, String> {
        let url = Url::parse(origin).map_err(|error| format!("{origin}: {error}"))?;
        let id = url
            .host_str()
            .ok_or_else(|| format!("{origin}: no host"))?
            .to_owned();
        let webauthn = WebauthnBuilder::new(&id, &url)
            .map_err(|error| format!("{origin}: {error}"))?
            .rp_name(name)
            .build()
            .map_err(|error| format!("{origin}: {error}"))?;
        Ok(Self { webauthn })
    }
}

fn unreadable(what: &str, error: impl std::fmt::Display) -> PasskeyFailure {
    PasskeyFailure::Unreadable(format!("{what}: {error}"))
}

fn refused(error: impl std::fmt::Display) -> PasskeyFailure {
    PasskeyFailure::Refused(error.to_string())
}

fn passkeys(records: &[String]) -> Result<Vec<Passkey>, PasskeyFailure> {
    records
        .iter()
        .map(|record| serde_json::from_str(record).map_err(|error| unreadable("a record", error)))
        .collect()
}

impl Passkeys for Relying {
    fn start_registration(
        &self,
        user: u64,
        username: &str,
        existing: &[Vec<u8>],
    ) -> Result<Ceremony, PasskeyFailure> {
        let exclude: Vec<CredentialID> = existing.to_vec();
        let (challenge, state) = self
            .webauthn
            .start_passkey_registration(
                Uuid::from_u64_pair(HANDLE, user),
                username,
                username,
                (!exclude.is_empty()).then_some(exclude),
            )
            .map_err(refused)?;
        Ok(Ceremony {
            challenge: serde_json::to_string(&challenge)
                .map_err(|error| unreadable("the challenge", error))?,
            state: serde_json::to_string(&state).map_err(|error| unreadable("the state", error))?,
        })
    }

    fn finish_registration(&self, answer: &str, state: &str) -> Result<Registered, PasskeyFailure> {
        let answer: RegisterPublicKeyCredential =
            serde_json::from_str(answer).map_err(|error| unreadable("the answer", error))?;
        let state: PasskeyRegistration =
            serde_json::from_str(state).map_err(|error| unreadable("the state", error))?;
        let passkey = self
            .webauthn
            .finish_passkey_registration(&answer, &state)
            .map_err(refused)?;
        Ok(Registered {
            credential: passkey.cred_id().clone(),
            record: serde_json::to_string(&passkey)
                .map_err(|error| unreadable("the record", error))?,
        })
    }

    fn start_sign_in(&self, records: &[String]) -> Result<Ceremony, PasskeyFailure> {
        if records.is_empty() {
            return Err(refused("there is no passkey to sign in with"));
        }
        let (challenge, state) = self
            .webauthn
            .start_passkey_authentication(&passkeys(records)?)
            .map_err(refused)?;
        Ok(Ceremony {
            challenge: serde_json::to_string(&challenge)
                .map_err(|error| unreadable("the challenge", error))?,
            state: serde_json::to_string(&state).map_err(|error| unreadable("the state", error))?,
        })
    }

    fn finish_sign_in(
        &self,
        answer: &str,
        state: &str,
        records: &[String],
    ) -> Result<Asserted, PasskeyFailure> {
        let answer: PublicKeyCredential =
            serde_json::from_str(answer).map_err(|error| unreadable("the answer", error))?;
        let state: PasskeyAuthentication =
            serde_json::from_str(state).map_err(|error| unreadable("the state", error))?;
        // A counter that went back, a signature that is not the key's and the rest are refused here.
        let result = self
            .webauthn
            .finish_passkey_authentication(&answer, &state)
            .map_err(refused)?;
        let mut passkeys = passkeys(records)?;
        let record = passkeys
            .iter_mut()
            .find(|passkey| passkey.cred_id() == result.cred_id())
            .ok_or_else(|| refused("the credential is not one of this User's"))?;
        let changed = record.update_credential(&result).unwrap_or(false);
        Ok(Asserted {
            credential: result.cred_id().clone(),
            record: if changed {
                Some(
                    serde_json::to_string(record)
                        .map_err(|error| unreadable("the record", error))?,
                )
            } else {
                None
            },
        })
    }
}
