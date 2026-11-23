//! The Factory's HTTP: the UI API of `api/contract`, answered from the store. It is the only HTTP the Factory serves.

#![expect(
    clippy::result_large_err,
    reason = "`Refused` is the contract's own error type, a whole response"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use jidoka_auth::{ProjectId, UserId};
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::{
    Failure, FailureId, FailureRow, Failures, Inbox, Message, MessageId, Messages, People, Replier,
    Store,
};

use crate::clock;

const PAGE: u32 = 1000;

/// Who a request is from: the sign-in of the shell, which this API does not do itself. It says which User a request is from, if it names
/// one that is signed in, and the Access of that User decides what the request may do.
pub trait Callers: Send + Sync {
    /// The User that `request` is from.
    fn user<'a>(&'a self, request: &'a http::request::Parts) -> CallerFuture<'a>;
}

/// What [`Callers::user`] answers: it may have to ask the store.
pub type CallerFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Option<UserId>> + Send + 'a>>;

/// No sign-in is configured: no request names a User, so no operation that needs Access is answered.
pub struct Nobody;

impl Callers for Nobody {
    fn user<'a>(&'a self, _: &'a http::request::Parts) -> CallerFuture<'a> {
        Box::pin(std::future::ready(None))
    }
}

/// The UI API over a store and the Outposts registered with the Factory.
pub struct Ui<S> {
    store: Arc<S>,
    outposts: Arc<BTreeSet<String>>,
    callers: Arc<dyn Callers>,
    admins: Arc<Vec<(String, String)>>,
    origin: Option<Arc<str>>,
}

impl<S: Store + Messages + Failures + People + 'static> Ui<S> {
    /// The API over `store`, for the Outposts named by their endpoint ids. With no sign-in, what needs a User is refused.
    #[must_use]
    pub fn new(store: Arc<S>, outposts: BTreeSet<String>) -> Self {
        Self {
            store,
            outposts: Arc::new(outposts),
            callers: Arc::new(Nobody),
            admins: Arc::new(Vec::new()),
            origin: None,
        }
    }

    /// The API served at `origin` (`https://host`): a request that may change something and says it comes from another is refused.
    #[must_use]
    pub fn at_origin(mut self, origin: &str) -> Self {
        self.origin = Some(Arc::from(origin));
        self
    }

    /// The API, knowing who a request is from by `callers`, with the Factory admins that the deployment's configuration names, by Forge and
    /// username.
    #[must_use]
    pub fn signed_in_by(
        mut self,
        callers: Arc<dyn Callers>,
        admins: Vec<(String, String)>,
    ) -> Self {
        self.callers = callers;
        self.admins = Arc::new(admins);
        self
    }

    /// The router that serves it, with the `OpenAPI` document at `/api/openapi.json`.
    pub fn router(&self) -> Router {
        let origin = self.origin.clone();
        let router = jidoka_api::mount(Router::new(), self).layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let origin = origin.clone();
                async move {
                    if crate::cookie::from_our_pages(request.method(), request.headers(), origin.as_deref()) {
                        next.run(request).await
                    } else {
                        refuse(StatusCode::FORBIDDEN, "a request that changes something must come from the Factory's own pages")
                            .0
                    }
                }
            },
        ));
        router.route(
            "/api/openapi.json",
            axum::routing::get(|| async { axum::Json(jidoka_api::document()) }),
        )
    }
}

fn failure(message: &str) -> Refused {
    Refused(
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({"message": message})),
        )
            .into_response(),
    )
}

fn number(value: u64) -> Result<wire::Seq, Refused> {
    i64::try_from(value)
        .map(wire::Seq)
        .map_err(|error| failure(&format!("a number out of the contract's range: {error}")))
}

/// Run a store call off the async threads, as every shell of a blocking port does, keeping what the store answered.
async fn kept<S: Send + Sync + 'static, T: Send + 'static>(
    store: &Arc<S>,
    call: impl FnOnce(&S) -> Result<T, jidoka_factory_store::Error> + Send + 'static,
) -> Result<Result<T, jidoka_factory_store::Error>, Refused> {
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || call(&store))
        .await
        .map_err(|error| failure(&error.to_string()))
}

/// [`kept`], with a failure of the store as a failure of the Factory.
async fn blocking<S: Send + Sync + 'static, T: Send + 'static>(
    store: &Arc<S>,
    call: impl FnOnce(&S) -> Result<T, jidoka_factory_store::Error> + Send + 'static,
) -> Result<T, Refused> {
    kept(store, call)
        .await?
        .map_err(|error| failure(&error.to_string()))
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::Health for Ui<S> {
    fn health_handler(&self) -> Option<jidoka_api::health::Call> {
        Some(jidoka_api::health::call(|_, _| async {
            Ok(wire::Health {
                status: "ok".to_owned(),
            })
        }))
    }
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ListOutposts for Ui<S> {
    fn list_outposts_handler(&self) -> Option<jidoka_api::list_outposts::Call> {
        let (store, outposts) = (Arc::clone(&self.store), Arc::clone(&self.outposts));
        Some(jidoka_api::list_outposts::call(move |_, _| {
            let (store, outposts) = (Arc::clone(&store), Arc::clone(&outposts));
            async move {
                let mut listed = Vec::new();
                for id in outposts.iter() {
                    let name = id.clone();
                    let held = blocking(&store, move |store| store.held(&name)).await?;
                    listed.push(wire::Outpost {
                        id: wire::OutpostId(id.clone()),
                        held: number(held)?,
                    });
                }
                Ok(listed)
            }
        }))
    }
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ListCommands for Ui<S> {
    fn list_commands_handler(&self) -> Option<jidoka_api::list_commands::Call> {
        let store = Arc::clone(&self.store);
        Some(jidoka_api::list_commands::call(move |_, _| {
            let store = Arc::clone(&store);
            async move {
                let commands = blocking(&store, |store| {
                    let (mut all, mut after) = (Vec::new(), 0);
                    loop {
                        let page = store.commands_after(after, PAGE)?;
                        let Some(last) = page.last().filter(|last| last.id.0 > after) else {
                            return Ok(all);
                        };
                        after = last.id.0;
                        all.extend(page);
                    }
                })
                .await?;
                commands
                    .into_iter()
                    .map(|stored| {
                        Ok(wire::CommandView {
                            id: number(stored.id.0)?,
                            issue: stored.key.issue,
                            role: stored.key.role,
                            worker: stored.worker.0,
                        })
                    })
                    .collect()
            }
        }))
    }
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ListOutpostEvents for Ui<S> {
    fn list_outpost_events_handler(&self) -> Option<jidoka_api::list_outpost_events::Call> {
        let (store, outposts) = (Arc::clone(&self.store), Arc::clone(&self.outposts));
        Some(jidoka_api::list_outpost_events::call(move |_, input| {
            let (store, outposts) = (Arc::clone(&store), Arc::clone(&outposts));
            async move {
                if !outposts.contains(&input.id) {
                    return Err(Refused(
                        (
                            StatusCode::NOT_FOUND,
                            axum::Json(
                                serde_json::json!({"message": format!("no Outpost {}", input.id)}),
                            ),
                        )
                            .into_response(),
                    ));
                }
                let after = input
                    .after
                    .as_deref()
                    .map_or(Ok(0), str::parse::<u64>)
                    .map_err(|error| {
                        Refused(
                            (
                                StatusCode::BAD_REQUEST,
                                axum::Json(
                                    serde_json::json!({"message": format!("after: {error}")}),
                                ),
                            )
                                .into_response(),
                        )
                    })?;
                let id = input.id;
                let events =
                    blocking(&store, move |store| store.outpost_events(&id, after, PAGE)).await?;
                events
                    .into_iter()
                    .map(|event| {
                        Ok(wire::EventView {
                            seq: number(event.seq)?,
                            at: event.at,
                            kind: event.kind,
                            body: event.body,
                        })
                    })
                    .collect()
            }
        }))
    }
}

/// An answer that refuses, with the contract's message.
fn refuse(status: StatusCode, message: &str) -> Refused {
    Refused((status, axum::Json(serde_json::json!({"message": message}))).into_response())
}

fn cursor(text: Option<&String>, name: &str) -> Result<u64, Refused> {
    text.map_or(Ok(0), |text| text.parse::<u64>())
        .map_err(|error| refuse(StatusCode::BAD_REQUEST, &format!("{name}: {error}")))
}

fn flag(text: Option<&String>, name: &str, default: bool) -> Result<bool, Refused> {
    text.map_or(Ok(default), |text| text.parse::<bool>())
        .map_err(|error| refuse(StatusCode::BAD_REQUEST, &format!("{name}: {error}")))
}

/// The User a request is from and the directory of Users as it stands: what every operation that needs Access starts with.
async fn caller<S: People + Send + Sync + 'static>(
    store: &Arc<S>,
    callers: &Arc<dyn Callers>,
    admins: &Arc<Vec<(String, String)>>,
    request: &http::request::Parts,
) -> Result<(UserId, jidoka_factory_store::Directory), Refused> {
    let Some(user) = callers.user(request).await else {
        return Err(refuse(StatusCode::UNAUTHORIZED, "sign in first"));
    };
    let admins = Arc::clone(admins);
    let directory = blocking(store, move |store| store.directory(&admins)).await?;
    Ok((user, directory))
}

fn forbidden(what: &str) -> Refused {
    refuse(StatusCode::FORBIDDEN, what)
}

fn message_view(id: MessageId, message: &Message) -> Result<wire::MessageView, Refused> {
    let row = jidoka_factory_store::Row::from(message);
    Ok(wire::MessageView {
        id: number(id.0)?,
        kind: row.kind,
        project: row.project,
        body: row.body,
        refers: row.refers.map(number).transpose()?,
        failure: row.failure.map(number).transpose()?,
        open: row.open,
        replied_by: row.by,
        reply: row.reply,
    })
}

fn failure_view(id: FailureId, fault: &Failure) -> Result<wire::FailureView, Refused> {
    let row = FailureRow::from(fault);
    Ok(wire::FailureView {
        id: number(id.0)?,
        kind: row.kind,
        thing: row.thing,
        name: row.name,
        seen_by: row.seen_by,
        events: i64::try_from(row.events).map_err(|error| failure(&error.to_string()))?,
        standing: row.standing,
    })
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ListInbox for Ui<S> {
    fn list_inbox_handler(&self) -> Option<jidoka_api::list_inbox::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_inbox::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                let project = ProjectId(input.project.clone());
                if !directory.may_read(user, &project) {
                    return Err(forbidden("read Access to the Project is needed"));
                }
                let inbox = match input.inbox.as_str() {
                    "human" => Inbox::Human,
                    // The Coordinator's Inbox holds what Agents and the Factory ask of it, which docs/access.md does not open to a reader.
                    "coordinator" if directory.may_answer(user, &project) => Inbox::Coordinator,
                    "coordinator" => {
                        return Err(forbidden(
                            "write Access to the Project is needed to read the Coordinator's Inbox",
                        ));
                    }
                    other => {
                        return Err(refuse(
                            StatusCode::BAD_REQUEST,
                            &format!(
                                "{other:?} is not an Inbox of a Project: human or coordinator"
                            ),
                        ));
                    }
                };
                let after = cursor(input.after.as_ref(), "after")?;
                let open = flag(input.open.as_ref(), "open", false)?;
                let project = input.project;
                let found = blocking(&store, move |store| {
                    store.inbox(Some(&project), &inbox, open, MessageId(after), PAGE)
                })
                .await?;
                found
                    .iter()
                    .map(|(id, message)| message_view(*id, message))
                    .collect()
            }
        }))
    }
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ListOutpostInbox for Ui<S> {
    fn list_outpost_inbox_handler(&self) -> Option<jidoka_api::list_outpost_inbox::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_outpost_inbox::call(
            move |request, input| {
                let (store, callers, admins) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                );
                async move {
                    let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                    if !directory.may_act_on_outpost(user, &input.id) {
                        return Err(forbidden(
                            "only the Outpost's owner and the Factory admins read its Inbox",
                        ));
                    }
                    let after = cursor(input.after.as_ref(), "after")?;
                    let id = input.id;
                    let found = blocking(&store, move |store| {
                        store.inbox(None, &Inbox::Outpost(id), false, MessageId(after), PAGE)
                    })
                    .await?;
                    found
                        .iter()
                        .map(|(id, message)| message_view(*id, message))
                        .collect()
                }
            },
        ))
    }
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ListFailures for Ui<S> {
    fn list_failures_handler(&self) -> Option<jidoka_api::list_failures::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_failures::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                if !directory.may_read(user, &ProjectId(input.project.clone())) {
                    return Err(forbidden("read Access to the Project is needed"));
                }
                let after = cursor(input.after.as_ref(), "after")?;
                let open = flag(input.open.as_ref(), "open", true)?;
                let project = input.project;
                let found = blocking(&store, move |store| {
                    store.project_failures(&project, open, FailureId(after), PAGE)
                })
                .await?;
                found
                    .iter()
                    .map(|(id, failure)| failure_view(*id, failure))
                    .collect()
            }
        }))
    }
}

impl<S: Store + Messages + Failures + People + 'static> jidoka_api::ReplyToMessage for Ui<S> {
    fn reply_to_message_handler(&self) -> Option<jidoka_api::reply_to_message::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::reply_to_message::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                let id = MessageId(cursor(Some(&input.id), "id")?);
                let not_found = || refuse(StatusCode::NOT_FOUND, "no such Message");
                let message = blocking(&store, move |store| store.message(id))
                    .await?
                    .ok_or_else(not_found)?;
                // A Message of an Outpost's Inbox is information and awaits no reply; to whoever may not read it, it does not exist.
                let Some(project) = message.project.as_deref().map(str::to_owned) else {
                    return Err(if directory.is_factory_admin(user) {
                        refuse(StatusCode::CONFLICT, "this Message awaits no reply")
                    } else {
                        not_found()
                    });
                };
                let project = ProjectId(project);
                if !directory.may_read(user, &project) {
                    return Err(not_found());
                }
                if !directory.may_answer(user, &project) {
                    return Err(forbidden("write Access to the Project is needed"));
                }
                let said = input.body.body;
                let replied = kept(&store, move |store| {
                    store.reply(id, Replier::Person, &said, clock::now_ms())
                })
                .await?;
                match replied {
                    Ok(replied) => Ok(wire::Replied {
                        closed: replied
                            .closed
                            .iter()
                            .map(|closed| number(closed.0))
                            .collect::<Result<_, _>>()?,
                        delivered: replied
                            .delivered
                            .map(|delivered| number(delivered.0))
                            .transpose()?,
                    }),
                    // The rules of the Inbox refuse it: it awaits no reply, or is not a person's to answer.
                    Err(jidoka_factory_store::Error::Message(refusal)) => Err(refuse(
                        StatusCode::CONFLICT,
                        &format!("the Message cannot be replied to: {refusal:?}"),
                    )),
                    Err(error) => Err(failure(&error.to_string())),
                }
            }
        }))
    }
}
