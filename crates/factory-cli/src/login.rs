//! The first sign-in by a Forge account ([access](../../../mdbook/access/users.md#invitations-and-first-sign-in), [sign-in research](../../../mdbook/research/README.md#sign-in)): the browser is
//! sent to the Forge with an attempt that only it holds, the Forge sends it back with a code, and if the Forge says the code is an account that
//! is invited, or is a Factory admin the configuration names, and has no passkey yet, the account is a User and is signed in.

use std::sync::Arc;

use jidoka_auth::{Attempt, ForgeLogin, LoginFailure, Method, Pending};
use jidoka_factory_store::{Error, Pendings, People, SignIns};
use serde_json::{Value, json};

use crate::clock;
use crate::cookie::{self, ATTEMPT_LIFE};

/// What an attempt is for, in the store.
const KIND: &str = "forge-sign-in";

/// Where the browser is sent when it is signed in.
const HOME: &str = "/";

/// The browser is sent to the Forge, and holds the attempt.
#[derive(Debug, PartialEq, Eq)]
pub struct Started {
    /// The Forge's authorization page.
    pub location: String,
    /// The cookie that names the attempt.
    pub set_cookie: String,
}

/// The browser is signed in.
#[derive(Debug, PartialEq, Eq)]
pub struct Finished {
    /// The Factory's own page.
    pub location: String,
    /// The cookie of the sign-in.
    pub set_cookie: String,
}

/// Why a sign-in does not go on.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// There is no such Forge.
    NoSuchForge,
    /// The attempt, the Forge or the account does not make a User, in words a person may be told.
    Refused(String),
    /// The Factory could not do it: its store failed.
    Failed(String),
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The first sign-in, over the store and the port to the Forges.
pub struct Login<S> {
    store: Arc<S>,
    forges: Arc<dyn ForgeLogin>,
    origin: String,
    admins: Arc<Vec<(String, String)>>,
}

impl<S: People + Pendings + SignIns> Login<S> {
    /// The sign-in at the Forges, for the Factory served at `origin`, with the Factory admins the configuration names.
    #[must_use]
    pub fn new(
        store: Arc<S>,
        forges: Arc<dyn ForgeLogin>,
        origin: &str,
        admins: Arc<Vec<(String, String)>>,
    ) -> Self {
        Self {
            store,
            forges,
            origin: origin.trim_end_matches('/').to_owned(),
            admins,
        }
    }

    /// The Forges a person may sign in with.
    #[must_use]
    pub fn forges(&self) -> Vec<(String, String)> {
        self.forges.forges()
    }

    /// Where the Forge sends the browser back.
    fn redirect_uri(&self, forge: &str) -> String {
        format!("{}/api/sign-in/{forge}/callback", self.origin)
    }

    /// A person starts: the attempt is kept, and the browser is sent to the Forge.
    ///
    /// # Errors
    /// [`Refusal::NoSuchForge`], or [`Refusal::Failed`] when the store or the random source fails.
    pub fn start(&self, forge: &str) -> Result<Started, Refusal> {
        let random = || cookie::new_value().map_err(Refusal::Failed);
        let attempt = Attempt {
            state: random()?,
            nonce: random()?,
            verifier: random()?,
        };
        let location = self
            .forges
            .authorize_url(forge, &self.redirect_uri(forge), &attempt)
            .ok_or(Refusal::NoSuchForge)?;
        let value = random()?;
        let authorized_at = location
            .split_once('?')
            .map_or(location.as_str(), |(url, _)| url);
        let kept = json!({
            "forge": forge,
            "authorized_at": authorized_at,
            "state": attempt.state,
            "nonce": attempt.nonce,
            "verifier": attempt.verifier,
        });
        self.store.keep_pending(
            &cookie::pending_id_of(&value),
            &Pending {
                kind: KIND.to_owned(),
                payload: kept.to_string(),
                expires: clock::now_ms() + ATTEMPT_LIFE,
            },
        )?;
        Ok(Started {
            location,
            set_cookie: cookie::set_attempt(&value),
        })
    }

    /// The Forge sends the browser back. `attempt` is the value of the attempt's cookie, if the browser has one.
    ///
    /// # Errors
    /// [`Refusal::Refused`] with what the person may be told, [`Refusal::NoSuchForge`], or [`Refusal::Failed`] when the store fails.
    pub fn finish(
        &self,
        forge: &str,
        attempt: Option<&str>,
        state: Option<&str>,
        code: Option<&str>,
        error: Option<&str>,
    ) -> Result<Finished, Refusal> {
        if !self.forges.forges().iter().any(|(name, _)| name == forge) {
            return Err(Refusal::NoSuchForge);
        }
        // What the browser holds is used up whatever comes of it: a second callback has nothing to use.
        let taken = match attempt {
            Some(value) => {
                self.store
                    .take_pending(&cookie::pending_id_of(value), KIND, clock::now_ms())?
            }
            None => None,
        };
        let kept: Value = taken
            .and_then(|payload| serde_json::from_str(&payload).ok())
            .ok_or_else(|| refused("this browser did not begin a sign-in, or it took too long"))?;
        let field = |name: &str| kept.get(name).and_then(Value::as_str).map(str::to_owned);
        let (Some(kept_forge), Some(kept_state), Some(nonce), Some(verifier), Some(authorized_at)) = (
            field("forge"),
            field("state"),
            field("nonce"),
            field("verifier"),
            kept.get("authorized_at").and_then(Value::as_str),
        ) else {
            return Err(refused("the attempt was not one"));
        };
        if kept_forge != forge || state != Some(kept_state.as_str()) {
            return Err(refused("the Forge's answer is not to this attempt"));
        }
        if let Some(said) = error {
            return Err(refused(&format!("the Forge did not sign you in: {said}")));
        }
        let code = code.ok_or_else(|| refused("the Forge sent no code"))?;
        let account = self
            .forges
            .identify(
                forge,
                &self.redirect_uri(forge),
                code,
                &Attempt {
                    state: kept_state,
                    nonce,
                    verifier,
                },
                authorized_at,
            )
            .map_err(|failure| {
                tracing::warn!(forge, ?failure, "a Forge did not say who a code is");
                match failure {
                    LoginFailure::Refused(_) => refused("the Forge did not accept the sign-in"),
                    LoginFailure::Unreachable(_) => refused("the Forge could not be reached"),
                    LoginFailure::Unreadable(_) => {
                        refused("the Forge answered what the Factory cannot read")
                    }
                }
            })?;
        // The account is of the Forge the browser went to: an adapter that says another's names no one here.
        if account.forge != forge {
            tracing::warn!(forge, said = %account.forge, "a Forge adapter named an account of another Forge");
            return Err(refused("the Forge did not accept the sign-in"));
        }
        let now = clock::now_ms();
        let mut user = None;
        self.store
            .change_directory(&self.admins, now, "forge sign-in", &mut |directory| {
                user = Some(directory.forge_sign_in(&account, now)?);
                Ok(())
            })
            .map_err(|error| match error {
                Error::Access(why) => refused(&match why {
                    jidoka_auth::Refusal::NotInvited => {
                        "this account is not invited to the Factory".to_owned()
                    }
                    jidoka_auth::Refusal::ForgeSignInClosed => {
                        "this account has a passkey: sign in with it".to_owned()
                    }
                    _ => "this account cannot be signed in".to_owned(),
                }),
                other => Refusal::from(other),
            })?;
        let user = user.ok_or_else(|| Refusal::Failed("no User was made".to_owned()))?;
        let value = cookie::new_value().map_err(Refusal::Failed)?;
        self.store
            .sign_in(&cookie::id_of(&value), user, Method::Forge, now)?;
        Ok(Finished {
            location: HOME.to_owned(),
            set_cookie: cookie::set(&value),
        })
    }
}

fn refused(why: &str) -> Refusal {
    Refusal::Refused(why.to_owned())
}
