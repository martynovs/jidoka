//! A person registers the Outpost they run, by the endpoint id it says when it starts, and removes it: the Factory serves the Outposts that
//! are registered, within a second of the change, and an endpoint id has one owner.

use std::sync::Arc;

use axum::http::StatusCode;
use jidoka_auth::UserId;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_factory_store::Error;

use super::{Backing, Ui, caller, forbidden, refuse};
use crate::clock;

/// Whether the text is an endpoint id: a public key, in 64 hexadecimal digits.
fn is_endpoint_id(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// What the rules of the Directory say of a change of the registered Outposts, as the contract says it: the only other thing they say is that
/// there is no such User, as when a sign-in names one the Directory does not hold.
fn refused_by(why: jidoka_auth::Refusal) -> Refused {
    match why {
        jidoka_auth::Refusal::AlreadyRegistered => refuse(
            StatusCode::CONFLICT,
            "this Outpost is registered already: an endpoint id has one owner",
        ),
        jidoka_auth::Refusal::NoSuchOutpost => {
            refuse(StatusCode::NOT_FOUND, "no such Outpost is registered")
        }
        jidoka_auth::Refusal::NotOwnerOrAdmin => {
            forbidden("only the Outpost's owner and the Factory admins remove it")
        }
        _ => refuse(StatusCode::UNAUTHORIZED, "sign in first"),
    }
}

impl<S: Backing + 'static> jidoka_api::RegisterOutpost for Ui<S> {
    fn register_outpost_handler(&self) -> Option<jidoka_api::register_outpost::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::register_outpost::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, _) = caller(&store, &callers, &admins, &request).await?;
                if !is_endpoint_id(&input.id) {
                    return Err(refuse(
                        StatusCode::CONFLICT,
                        "an endpoint id is 64 hexadecimal digits: `jidoka-outpost run` says it when it starts",
                    ));
                }
                change(&store, &admins, user, input.id, true).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::RemoveOutpost for Ui<S> {
    fn remove_outpost_handler(&self) -> Option<jidoka_api::remove_outpost::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::remove_outpost::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, _) = caller(&store, &callers, &admins, &request).await?;
                change(&store, &admins, user, input.id, false).await
            }
        }))
    }
}

/// Register the Outpost for the User, or remove its registration, in one change of the Directory that is recorded.
async fn change<S: Backing + 'static>(
    store: &Arc<S>,
    admins: &Arc<Vec<(String, String)>>,
    user: UserId,
    id: String,
    registering: bool,
) -> Result<(), Refused> {
    let admins = Arc::clone(admins);
    let done = super::kept(store, move |store| {
        let what = if registering {
            "outpost registered"
        } else {
            "outpost removed"
        };
        store.change_directory(&admins, clock::now_ms(), what, &mut |directory| {
            if registering {
                directory.register_outpost(user, &id)
            } else {
                directory.remove_outpost(user, &id)
            }
        })
    })
    .await?;
    match done {
        Err(Error::Access(why)) => Err(refused_by(why)),
        other => other.map_err(|error| super::failure(&error.to_string())),
    }
}
