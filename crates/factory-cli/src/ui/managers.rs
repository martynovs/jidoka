//! The consent page of a Manager's authorization ([ADR 0012](../../../../docs/adr/0012-people-authenticate-with-passkeys-and-the-factory-approves-each-manager.md)):
//! the owner of an Outpost sees what it asks for, and approves it only with a tap of one of their own passkeys that the Factory asked for that
//! request, in their browser. A request is the owner's alone: to anyone else it does not exist, a Factory admin included, since what a Manager
//! may do is the Access of the User that approved it.

use std::sync::Arc;

use axum::http::StatusCode;
use jidoka_auth::UserId;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::ManagerRequest;

use super::{Backing, Ui, answer_of, blocking, caller, ceremony, number, options_of, refuse};
use crate::clock;

fn not_found() -> Refused {
    refuse(StatusCode::NOT_FOUND, "no such request awaits your answer")
}

/// The request `id` if it awaits an answer and the Outpost that asked is the User's.
async fn own_request<S: Backing + 'static>(
    store: &Arc<S>,
    callers: &Arc<dyn super::Callers>,
    admins: &Arc<Vec<(String, String)>>,
    request: &http::request::Parts,
    id: String,
) -> Result<(UserId, ManagerRequest), Refused> {
    let (user, directory) = caller(store, callers, admins, request).await?;
    let found = blocking(store, move |store| store.manager_request(&id)).await?;
    found
        .filter(|found| {
            found.consent == jidoka_factory_store::Consent::Pending
                && directory.outposts().get(&found.outpost) == Some(&user)
        })
        .map(|found| (user, found))
        .ok_or_else(not_found)
}

impl<S: Backing + 'static> jidoka_api::ListManagerRequests for Ui<S> {
    fn list_manager_requests_handler(&self) -> Option<jidoka_api::list_manager_requests::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_manager_requests::call(
            move |request, _| {
                let (store, callers, admins) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                );
                async move {
                    let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                    let pending =
                        blocking(&store, jidoka_factory_store::Managers::pending_requests).await?;
                    pending
                        .into_iter()
                        .filter(|asked| directory.outposts().get(&asked.outpost) == Some(&user))
                        .map(|asked| {
                            Ok(wire::ManagerRequestView {
                                id: asked.id,
                                outpost: wire::OutpostId(asked.outpost),
                                projects: asked.projects,
                                minutes: i32::try_from(asked.minutes).unwrap_or(i32::MAX),
                                created: number(u64::try_from(asked.created).unwrap_or_default())?,
                            })
                        })
                        .collect()
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::StartManagerApproval for Ui<S> {
    fn start_manager_approval_handler(&self) -> Option<jidoka_api::start_manager_approval::Call> {
        let (store, callers, admins, ceremonies) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.passkey(),
        );
        Some(jidoka_api::start_manager_approval::call(
            move |request, input| {
                let (store, callers, admins, ceremonies) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    ceremonies.clone(),
                );
                async move {
                    let (user, asked) =
                        own_request(&store, &callers, &admins, &request, input.id).await?;
                    let started = ceremony(ceremonies, move |passkey| {
                        passkey.start_consent(user, &asked.id)
                    })
                    .await?;
                    Ok(jidoka_api::start_manager_approval::Answer {
                        body: options_of(&started.challenge)?,
                        set_cookie: started.set_cookie,
                    })
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::FinishManagerApproval for Ui<S> {
    fn finish_manager_approval_handler(&self) -> Option<jidoka_api::finish_manager_approval::Call> {
        let (store, callers, admins, ceremonies) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.passkey(),
        );
        Some(jidoka_api::finish_manager_approval::call(
            move |request, input| {
                let (store, callers, admins, ceremonies) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    ceremonies.clone(),
                );
                async move {
                    let (user, asked) =
                        own_request(&store, &callers, &admins, &request, input.id).await?;
                    let held =
                        crate::cookie::value_named(&request.headers, crate::cookie::CEREMONY_NAME);
                    let answer = answer_of(&input.body);
                    let id = asked.id.clone();
                    ceremony(ceremonies, move |passkey| {
                        passkey.finish_consent(user, &id, held.as_deref(), &answer)
                    })
                    .await?;
                    // The tap is the owner's and for this request; the request is approved once.
                    let approved = blocking(&store, move |store| {
                        let now = clock::now_ms();
                        let done = store.answer_request(&asked.id, Some(user), now)?;
                        if done {
                            let body = serde_json::json!({
                                "request": asked.id, "outpost": asked.outpost,
                                "projects": asked.projects, "minutes": asked.minutes, "by": user.0,
                            });
                            store.record_change("manager_approved", &body.to_string(), now)?;
                        }
                        Ok(done)
                    })
                    .await?;
                    if approved { Ok(()) } else { Err(not_found()) }
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::DenyManagerRequest for Ui<S> {
    fn deny_manager_request_handler(&self) -> Option<jidoka_api::deny_manager_request::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::deny_manager_request::call(
            move |request, input| {
                let (store, callers, admins) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                );
                async move {
                    let (user, asked) =
                        own_request(&store, &callers, &admins, &request, input.id).await?;
                    let denied = blocking(&store, move |store| {
                        let now = clock::now_ms();
                        let done = store.answer_request(&asked.id, None, now)?;
                        if done {
                            let body = serde_json::json!({
                                "request": asked.id, "outpost": asked.outpost, "by": user.0,
                            });
                            store.record_change("manager_denied", &body.to_string(), now)?;
                        }
                        Ok(done)
                    })
                    .await?;
                    if denied { Ok(()) } else { Err(not_found()) }
                }
            },
        ))
    }
}

const MINUTE: i64 = 60_000;

impl<S: Backing + 'static> jidoka_api::ListManagerAuthorizations for Ui<S> {
    fn list_manager_authorizations_handler(
        &self,
    ) -> Option<jidoka_api::list_manager_authorizations::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_manager_authorizations::call(
            move |request, _| {
                let (store, callers, admins) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                );
                async move {
                    let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                    let live =
                        blocking(&store, |store| store.live_requests(clock::now_ms())).await?;
                    live.into_iter()
                        .filter(|live| directory.outposts().get(&live.outpost) == Some(&user))
                        .map(|live| {
                            Ok(wire::ManagerAuthorizationView {
                                until: number(
                                    u64::try_from(
                                        live.approved_at()
                                            .map_or(0, |at| at + i64::from(live.minutes) * MINUTE),
                                    )
                                    .unwrap_or_default(),
                                )?,
                                id: live.id,
                                outpost: wire::OutpostId(live.outpost),
                                projects: live.projects,
                            })
                        })
                        .collect()
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::EndManagerAuthorization for Ui<S> {
    fn end_manager_authorization_handler(
        &self,
    ) -> Option<jidoka_api::end_manager_authorization::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::end_manager_authorization::call(
            move |request, input| {
                let (store, callers, admins) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                );
                async move {
                    let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                    let id = input.id;
                    let ended = blocking(&store, move |store| {
                        let Some(live) = store.manager_request(&id)?.filter(|found| {
                            directory.outposts().get(&found.outpost) == Some(&user)
                        }) else {
                            return Ok(false);
                        };
                        let done = store.end_request(&live.id)?;
                        if done {
                            let body = serde_json::json!({
                                "request": live.id, "outpost": live.outpost, "by": user.0,
                            });
                            store.record_change(
                                "manager_ended",
                                &body.to_string(),
                                clock::now_ms(),
                            )?;
                        }
                        Ok(done)
                    })
                    .await?;
                    if ended { Ok(()) } else { Err(not_found()) }
                }
            },
        ))
    }
}
