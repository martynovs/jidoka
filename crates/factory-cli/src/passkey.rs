//! Passkeys ([sign-in research](../../../mdbook/research/README.md#sign-in)): a signed-in User registers an authenticator, and a person signs in with
//! one. Each is a ceremony of two requests that the Factory binds to each other: the first keeps what the port needs for the answer as a
//! pending record that only the browser of the cookie can take, once, before it ends; the second takes it.

use std::sync::Arc;

use jidoka_auth::{Method, PasskeyFailure, Passkeys, Pending, UserId};
use jidoka_factory_store::{Error, Pendings, People, SignIns};
use serde_json::{Value, json};

use crate::clock;
use crate::cookie::{self, CEREMONY_LIFE};

const REGISTRATION: &str = "passkey-registration";
const SIGN_IN: &str = "passkey-sign-in";
const CONSENT: &str = "passkey-consent";

/// The browser is asked to touch an authenticator, and holds the ceremony.
#[derive(Debug, PartialEq, Eq)]
pub struct Started {
    /// The options for `navigator.credentials`, as JSON text.
    pub challenge: String,
    /// The cookie that names the ceremony.
    pub set_cookie: String,
}

/// Why a ceremony does not go on.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The ceremony is not one to complete, in words a person may be told.
    Refused(String),
    /// The Factory could not do it: its store or the port failed.
    Failed(String),
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Self::Failed(error.to_string())
    }
}

fn refused(why: &str) -> Refusal {
    Refusal::Refused(why.to_owned())
}

/// What the port says when an answer fails: the person is told it was not accepted, and the log keeps the reason.
fn answered(failure: &PasskeyFailure) -> Refusal {
    tracing::warn!(?failure, "a passkey ceremony was not completed");
    match failure {
        PasskeyFailure::Refused(_) => refused("the passkey was not accepted"),
        PasskeyFailure::Unreadable(_) => refused("the answer was not understood"),
    }
}

/// What the first request of a ceremony kept.
struct Kept {
    user: UserId,
    state: String,
    request: Option<String>,
}

/// Passkeys, over the store and the port to the authenticators' protocol.
pub struct Passkey<S> {
    store: Arc<S>,
    relying: Arc<dyn Passkeys>,
    admins: Arc<Vec<(String, String)>>,
}

impl<S: People + Pendings + SignIns> Passkey<S> {
    /// The ceremonies, with the Factory admins the configuration names.
    #[must_use]
    pub fn new(
        store: Arc<S>,
        relying: Arc<dyn Passkeys>,
        admins: Arc<Vec<(String, String)>>,
    ) -> Self {
        Self {
            store,
            relying,
            admins,
        }
    }

    /// The ceremony is kept for the browser that will answer it, and the browser is asked.
    fn keep(
        &self,
        kind: &str,
        user: UserId,
        request: Option<&str>,
        ceremony: jidoka_auth::Ceremony,
    ) -> Result<Started, Refusal> {
        let value = cookie::new_value().map_err(Refusal::Failed)?;
        self.store.keep_pending(
            &cookie::pending_id_of(&value),
            &Pending {
                kind: kind.to_owned(),
                payload: json!({"user": user.0, "state": ceremony.state, "request": request})
                    .to_string(),
                expires: clock::now_ms() + CEREMONY_LIFE,
            },
        )?;
        Ok(Started {
            challenge: ceremony.challenge,
            set_cookie: cookie::set_ceremony(&value),
        })
    }

    /// What the first request kept, taken: the User it was for and the state of the port. What the browser holds is used up whatever comes of it.
    fn take(&self, kind: &str, ceremony: Option<&str>) -> Result<Kept, Refusal> {
        let taken = match ceremony {
            Some(value) => {
                self.store
                    .take_pending(&cookie::pending_id_of(value), kind, clock::now_ms())?
            }
            None => None,
        };
        let kept: Value = taken
            .and_then(|payload| serde_json::from_str(&payload).ok())
            .ok_or_else(|| refused("this browser did not begin it, or it took too long"))?;
        let user = kept.get("user").and_then(Value::as_u64);
        let state = kept.get("state").and_then(Value::as_str);
        match (user, state) {
            (Some(user), Some(state)) => Ok(Kept {
                user: UserId(user),
                state: state.to_owned(),
                request: kept
                    .get("request")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }),
            _ => Err(refused("the ceremony was not one")),
        }
    }

    /// A signed-in User begins to register an authenticator.
    ///
    /// # Errors
    /// [`Refusal::Refused`] when the directory has no such User, [`Refusal::Failed`] when the store or the port fails.
    pub fn start_registration(&self, user: UserId) -> Result<Started, Refusal> {
        let directory = self.store.directory(&self.admins)?;
        let listed = directory
            .users()
            .into_iter()
            .find(|listed| listed.id == user)
            .ok_or_else(|| refused("there is no such User"))?;
        let existing: Vec<Vec<u8>> = listed.passkeys.into_iter().collect();
        let ceremony = self
            .relying
            .start_registration(user.0, &listed.account.username, &existing)
            .map_err(|failure| Refusal::Failed(format!("{failure:?}")))?;
        self.keep(REGISTRATION, user, None, ceremony)
    }

    /// The authenticator answers: the passkey is the User's, with the record that verifies it, in one transaction.
    ///
    /// # Errors
    /// [`Refusal::Refused`] when the ceremony is not this User's or the answer is not accepted, or the credential is another User's;
    /// [`Refusal::Failed`] when the store fails.
    pub fn finish_registration(
        &self,
        user: UserId,
        ceremony: Option<&str>,
        answer: &str,
    ) -> Result<(), Refusal> {
        let Kept {
            user: began, state, ..
        } = self.take(REGISTRATION, ceremony)?;
        if began != user {
            return Err(refused("this ceremony was begun by another User"));
        }
        let registered = self
            .relying
            .finish_registration(answer, &state)
            .map_err(|failure| answered(&failure))?;
        self.store
            .register_passkey(
                &self.admins,
                clock::now_ms(),
                user,
                &registered.credential,
                &registered.record,
            )
            .map_err(|error| match error {
                Error::Access(jidoka_auth::Refusal::PasskeyTaken) => {
                    refused("this authenticator is already registered")
                }
                other => Refusal::from(other),
            })
    }

    /// A person begins to sign in with a passkey of the account they name.
    ///
    /// # Errors
    /// [`Refusal::Refused`] when the account is no User's or has no passkey, [`Refusal::Failed`] when the store or the port fails.
    pub fn start_sign_in(&self, forge: &str, username: &str) -> Result<Started, Refusal> {
        let directory = self.store.directory(&self.admins)?;
        let none = || refused("this account has no passkey");
        let user = directory
            .users()
            .into_iter()
            .find(|listed| listed.account.forge == forge && listed.account.username == username)
            .ok_or_else(none)?
            .id;
        let records: Vec<String> = self
            .store
            .passkey_records(user)?
            .into_iter()
            .map(|(_, record)| record)
            .collect();
        if records.is_empty() {
            return Err(none());
        }
        let ceremony = self
            .relying
            .start_sign_in(&records)
            .map_err(|failure| Refusal::Failed(format!("{failure:?}")))?;
        self.keep(SIGN_IN, user, None, ceremony)
    }

    /// The authenticator answers: if the passkey is one of the User the ceremony was begun for and it verifies, the browser is signed in, and
    /// the record that the sign-in changed is kept. Returns the cookie of the sign-in.
    ///
    /// # Errors
    /// [`Refusal::Refused`] when the ceremony is not this browser's or the answer is not accepted, [`Refusal::Failed`] when the store fails.
    pub fn finish_sign_in(&self, ceremony: Option<&str>, answer: &str) -> Result<String, Refusal> {
        let Kept { user, state, .. } = self.take(SIGN_IN, ceremony)?;
        self.verify(user, &state, answer)?;
        let value = cookie::new_value().map_err(Refusal::Failed)?;
        self.store.sign_in(
            &cookie::id_of(&value),
            user,
            Method::Passkey,
            clock::now_ms(),
        )?;
        Ok(cookie::set(&value))
    }

    /// The answer of an authenticator is one of the User's passkeys and verifies, and the record that it changed is kept.
    fn verify(&self, user: UserId, state: &str, answer: &str) -> Result<(), Refusal> {
        let records = self.store.passkey_records(user)?;
        let texts: Vec<String> = records.iter().map(|(_, text)| text.clone()).collect();
        let asserted = self
            .relying
            .finish_sign_in(answer, state, &texts)
            .map_err(|failure| answered(&failure))?;
        // The credential that answered is one of the User's, whatever the port says it verified.
        if !records
            .iter()
            .any(|(credential, _)| *credential == asserted.credential)
        {
            tracing::warn!(
                user = user.0,
                "a passkey adapter named a credential that was not offered"
            );
            return Err(refused("the passkey was not accepted"));
        }
        if let Some(record) = asserted.record {
            self.store
                .update_passkey_record(&asserted.credential, &record)?;
        }
        Ok(())
    }

    /// The owner of an Outpost begins to approve the authorization of a Manager that it asked for: a tap of a passkey of theirs, kept for
    /// that request and for their browser.
    ///
    /// # Errors
    /// [`Refusal::Refused`] when the User has no passkey, [`Refusal::Failed`] when the store or the port fails.
    pub fn start_consent(&self, user: UserId, request: &str) -> Result<Started, Refusal> {
        let records: Vec<String> = self
            .store
            .passkey_records(user)?
            .into_iter()
            .map(|(_, record)| record)
            .collect();
        if records.is_empty() {
            return Err(refused("approving needs a passkey, and this User has none"));
        }
        let ceremony = self
            .relying
            .start_sign_in(&records)
            .map_err(|failure| Refusal::Failed(format!("{failure:?}")))?;
        self.keep(CONSENT, user, Some(request), ceremony)
    }

    /// The authenticator answers: the tap is the User's passkey, and it was begun by this User, in this browser, for this request. It
    /// approves nothing else.
    ///
    /// # Errors
    /// [`Refusal::Refused`] when the ceremony is not this browser's, this User's or this request's, or the answer is not accepted;
    /// [`Refusal::Failed`] when the store fails.
    pub fn finish_consent(
        &self,
        user: UserId,
        request: &str,
        ceremony: Option<&str>,
        answer: &str,
    ) -> Result<(), Refusal> {
        let kept = self.take(CONSENT, ceremony)?;
        if kept.user != user || kept.request.as_deref() != Some(request) {
            return Err(refused("this tap was not asked for this request"));
        }
        self.verify(user, &kept.state, answer)
    }
}
