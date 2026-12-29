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
    Enrolments, Error, Failure, FailureId, FailureRow, Failures, GuardedActor, GuardedHandoff,
    Inbox, Managers, Merges, Message, MessageId, Messages, Pendings, People, Registry, Replier,
    SignIns, Store, Updates,
};

use crate::clock;
use crate::outposts::Outposts;

mod config;
mod forges;
mod managers;
mod outposts;
mod projects;
mod settings;
mod updates;
mod workers;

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

/// What the UI API asks of a store: the whole of the Factory's, which every engine is.
pub trait Backing:
    Store
    + Messages
    + Failures
    + People
    + SignIns
    + Pendings
    + Registry
    + Managers
    + Merges
    + Enrolments
    + Updates
{
}

impl<T> Backing for T where
    T: Store
        + Messages
        + Failures
        + People
        + SignIns
        + Pendings
        + Registry
        + Managers
        + Merges
        + Enrolments
        + Updates
{
}

/// The UI API over a store and the Outposts registered with the Factory.
pub struct Ui<S> {
    store: Arc<S>,
    outposts: Outposts,
    merge_projects: Option<Arc<crate::poll::Projects>>,
    callers: Arc<dyn Callers>,
    admins: Arc<Vec<(String, String)>>,
    origin: Option<Arc<str>>,
    forges: Option<Arc<dyn jidoka_auth::ForgeLogin>>,
    passkeys: Option<Arc<dyn jidoka_auth::Passkeys>>,
    vault: Option<Arc<jidoka_secrets::Vault>>,
    enrolment_ttl_ms: i64,
    updater: Arc<crate::update::FactoryUpdater>,
}

impl<S: Backing + 'static> Ui<S> {
    /// The API over `store`, for the Outposts named by their endpoint ids. With no sign-in, what needs a User is refused.
    #[must_use]
    pub fn new(store: Arc<S>, outposts: BTreeSet<String>) -> Self {
        Self {
            store,
            outposts: Outposts::fixed(outposts),
            merge_projects: None,
            callers: Arc::new(Nobody),
            admins: Arc::new(Vec::new()),
            origin: None,
            forges: None,
            passkeys: None,
            vault: None,
            enrolment_ttl_ms: i64::try_from(crate::enrolment::DEFAULT_TTL_SECS)
                .unwrap_or(900)
                .saturating_mul(1000),
            updater: Arc::new(crate::update::FactoryUpdater::default()),
        }
    }

    /// Observe the live Forge head before accepting a Guarded-path decision.
    #[must_use]
    pub fn with_merge_projects(mut self, projects: Arc<crate::poll::Projects>) -> Self {
        self.merge_projects = Some(projects);
        self
    }

    /// Attach a [`crate::update::FactoryUpdater`] to handle Factory self-update triggers.
    #[must_use]
    pub fn with_updater(mut self, updater: Arc<crate::update::FactoryUpdater>) -> Self {
        self.updater = updater;
        self
    }

    /// Set the lifetime of newly created Outpost enrolment codes, in milliseconds.
    #[must_use]
    pub fn with_enrolment_ttl(mut self, ttl_ms: i64) -> Self {
        self.enrolment_ttl_ms = ttl_ms.max(1000);
        self
    }

    /// The Outposts that are registered, as that copy keeps them, and not those the API was made with.
    #[must_use]
    pub fn registered_by(mut self, outposts: Outposts) -> Self {
        self.outposts = outposts;
        self
    }

    /// The Forges a person may sign in with at the first sign-in, through the port to them. It needs the Factory's origin, which is where the
    /// Forge sends the browser back to.
    #[must_use]
    pub fn forges_by(mut self, forges: Arc<dyn jidoka_auth::ForgeLogin>) -> Self {
        self.forges = Some(forges);
        self
    }

    /// Passkeys, through the port to the authenticators' protocol, for the Factory at its origin.
    #[must_use]
    pub fn passkeys_by(mut self, passkeys: Arc<dyn jidoka_auth::Passkeys>) -> Self {
        self.passkeys = Some(passkeys);
        self
    }

    /// The vault that seals the tokens a Factory admin gives, when the Factory has a seed to seal them with.
    #[must_use]
    pub fn vault_by(mut self, vault: Arc<jidoka_secrets::Vault>) -> Self {
        self.vault = Some(vault);
        self
    }

    /// The passkey ceremonies, when the port to them is configured.
    fn passkey(&self) -> Option<Arc<crate::passkey::Passkey<S>>> {
        Some(Arc::new(crate::passkey::Passkey::new(
            Arc::clone(&self.store),
            Arc::clone(self.passkeys.as_ref()?),
            Arc::clone(&self.admins),
        )))
    }

    /// The first sign-in, when there are Forges to sign in with and an origin to come back to.
    fn login(&self) -> Option<Arc<crate::login::Login<S>>> {
        let (forges, origin) = (self.forges.as_ref()?, self.origin.as_ref()?);
        Some(Arc::new(crate::login::Login::new(
            Arc::clone(&self.store),
            Arc::clone(forges),
            origin,
            Arc::clone(&self.admins),
        )))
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
        router
            .route(
                "/",
                axum::routing::get(|| async { axum::response::Html(include_str!("ui/web.html")) }),
            )
            .route(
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

impl<S: Backing + 'static> jidoka_api::Health for Ui<S> {
    fn health_handler(&self) -> Option<jidoka_api::health::Call> {
        Some(jidoka_api::health::call(|_, _| async {
            Ok(wire::Health {
                status: "ok".to_owned(),
            })
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ListOutposts for Ui<S> {
    fn list_outposts_handler(&self) -> Option<jidoka_api::list_outposts::Call> {
        let (ui, outposts) = (self.shared(), self.outposts.clone());
        Some(jidoka_api::list_outposts::call(move |request, _| {
            let (ui, outposts) = (ui.clone(), outposts.clone());
            async move {
                config::factory_admin(&ui, &request).await?;
                let store = Arc::clone(&ui.store);
                let mut listed = Vec::new();
                for id in outposts.ids() {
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

impl<S: Backing + 'static> jidoka_api::ListCommands for Ui<S> {
    fn list_commands_handler(&self) -> Option<jidoka_api::list_commands::Call> {
        let ui = self.shared();
        Some(jidoka_api::list_commands::call(move |request, _| {
            let ui = ui.clone();
            async move {
                config::factory_admin(&ui, &request).await?;
                let store = Arc::clone(&ui.store);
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

impl<S: Backing + 'static> jidoka_api::ListOutpostEvents for Ui<S> {
    fn list_outpost_events_handler(&self) -> Option<jidoka_api::list_outpost_events::Call> {
        let (ui, outposts) = (self.shared(), self.outposts.clone());
        Some(jidoka_api::list_outpost_events::call(
            move |request, input| {
                let (ui, outposts) = (ui.clone(), outposts.clone());
                async move {
                    config::factory_admin(&ui, &request).await?;
                    let store = Arc::clone(&ui.store);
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
                        blocking(&store, move |store| store.outpost_events(&id, after, PAGE))
                            .await?;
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
            },
        ))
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

fn message_view(
    id: MessageId,
    message: &Message,
    extras: jidoka_factory_store::MessageExtras,
    guarded: Option<GuardedHandoff>,
    stale: bool,
) -> Result<wire::MessageView, Refused> {
    let row = jidoka_factory_store::Row::from(message);
    let (head_sha, guarded_merge_request) = match guarded {
        Some(handoff) => (Some(handoff.head), Some(number(handoff.number)?.0)),
        None => (extras.head, None),
    };
    Ok(wire::MessageView {
        id: number(id.0)?,
        kind: row.kind,
        project: row.project,
        body: row.body,
        refers: row.refers.map(number).transpose()?,
        failure: row.failure.map(number).transpose()?,
        open: row.open,
        can_act: None,
        replied_by: row.by,
        reply: row.reply,
        head_sha,
        guarded_merge_request,
        follow_ups: (!extras.follow_ups.is_empty()).then_some(extras.follow_ups),
        stale: stale.then_some(true),
    })
}

fn is_message_stale<S: Backing>(
    store: &S,
    message: &Message,
) -> Result<bool, jidoka_factory_store::Error> {
    if !matches!(message.state, jidoka_factory_store::State::Open) {
        return Ok(false);
    }
    let issue_of = |from: Option<&jidoka_factory_store::Sender>| match from {
        Some(
            jidoka_factory_store::Sender::Agent { issue, .. }
            | jidoka_factory_store::Sender::Step { issue, .. },
        ) => Some(issue.clone()),
        _ => None,
    };
    let issue = match issue_of(message.from.as_ref()) {
        Some(issue) => Some(issue),
        None => match message.refers {
            Some(refers) => store
                .message(refers)?
                .and_then(|target| issue_of(target.from.as_ref())),
            None => None,
        },
    };
    let Some(issue) = issue else {
        return Ok(false);
    };
    Ok(store
        .course(&issue)?
        .is_some_and(|c| matches!(c.state, jidoka_domain::pipeline::State::Completed)))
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

impl<S: Backing + 'static> jidoka_api::ListInboxProjects for Ui<S> {
    fn list_inbox_projects_handler(&self) -> Option<jidoka_api::list_inbox_projects::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_inbox_projects::call(move |request, _| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                let projects = blocking(&store, S::projects).await?;
                Ok(projects
                    .into_iter()
                    .map(|row| ProjectId(row.id))
                    .filter(|project| directory.may_read(user, project))
                    .map(|project| project.0)
                    .collect())
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ListMergeWaits for Ui<S> {
    fn list_merge_waits_handler(&self) -> Option<jidoka_api::list_merge_waits::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::list_merge_waits::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                let project = ProjectId(input.project);
                if !directory.may_read(user, &project) {
                    return Err(forbidden("read Access to the Project is needed"));
                }
                let waits = blocking(&store, move |store| store.merge_waits(&project.0)).await?;
                Ok(waits
                    .into_iter()
                    .map(|(issue, reason)| wire::MergeWaitView { issue, reason })
                    .collect())
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ListInbox for Ui<S> {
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
                let can_act = directory.may_answer(user, &project);
                let inbox = match input.inbox.as_str() {
                    "human" => Inbox::Human,
                    // The Coordinator's Inbox holds what Agents and the Factory ask of it, which docs/access.md does not open to a reader.
                    "coordinator" if can_act => Inbox::Coordinator,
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
                    let mut rows =
                        store.inbox(Some(&project), &inbox, open, MessageId(after), PAGE)?;
                    crate::faults::show_preparation_waits(store, &mut rows)?;
                    rows.into_iter()
                        .map(|(id, message)| {
                            let extras = store.message_extras(id)?;
                            let stale = is_message_stale(store, &message)?;
                            let guarded = if message.kind == jidoka_domain::message::Kind::Handoff {
                                store.guarded_handoff(id)?
                            } else {
                                None
                            };
                            Ok((id, message, extras, guarded, stale))
                        })
                        .collect::<Result<Vec<_>, jidoka_factory_store::Error>>()
                })
                .await?;
                found
                    .into_iter()
                    .map(|(id, message, extras, guarded, stale)| {
                        let mut view = message_view(id, &message, extras, guarded, stale)?;
                        view.can_act = Some(can_act);
                        Ok(view)
                    })
                    .collect()
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ListOutpostInbox for Ui<S> {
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
                        let mut rows = store.inbox(
                            None,
                            &Inbox::Outpost(id),
                            false,
                            MessageId(after),
                            PAGE,
                        )?;
                        crate::faults::show_preparation_waits(store, &mut rows)?;
                        Ok(rows)
                    })
                    .await?;
                    found
                        .iter()
                        .map(|(id, message)| {
                            message_view(
                                *id,
                                message,
                                jidoka_factory_store::MessageExtras::default(),
                                None,
                                false,
                            )
                        })
                        .collect()
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ListFailures for Ui<S> {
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

/// The User who may answer a Message, and the Message: one that is of a Project they can read, and they have write Access there. To whoever may
/// not read it, a Message does not exist.
async fn answerer<S: Backing + 'static>(
    store: &Arc<S>,
    callers: &Arc<dyn Callers>,
    admins: &Arc<Vec<(String, String)>>,
    request: &http::request::Parts,
    id: MessageId,
) -> Result<(UserId, Message), Refused> {
    let (user, directory) = caller(store, callers, admins, request).await?;
    let not_found = || refuse(StatusCode::NOT_FOUND, "no such Message");
    let message = blocking(store, move |store| store.message(id))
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
    Ok((user, message))
}

impl<S: Backing + 'static> jidoka_api::ReplyToMessage for Ui<S> {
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
                let id = MessageId(cursor(Some(&input.id), "id")?);
                let (user, message) = answerer(&store, &callers, &admins, &request, id).await?;
                if message.kind == jidoka_domain::message::Kind::Handoff
                    && blocking(&store, move |store| store.guarded_handoff(id))
                        .await?
                        .is_some()
                {
                    return Err(refuse(
                        StatusCode::CONFLICT,
                        "approve or decline this Guarded-path Handoff, or send a follow-up",
                    ));
                }
                // What asks whether a Step runs is decided, not answered with text.
                if blocking(&store, move |store| {
                    crate::decisions::is_about_a_step(store, id)
                })
                .await?
                {
                    return Err(refuse(
                        StatusCode::CONFLICT,
                        "this Message asks whether a Step runs: decide it",
                    ));
                }
                let said = input.body.body;
                if said.trim().is_empty() {
                    return Err(refuse(
                        StatusCode::BAD_REQUEST,
                        "reply body must not be empty",
                    ));
                }
                let head_sha = input.body.head_sha;
                let replied = kept(&store, move |store| {
                    store.reply_for_head(
                        id,
                        Replier::Person,
                        Some(user),
                        head_sha.as_deref(),
                        &said,
                        clock::now_ms(),
                    )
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

impl<S: Backing + 'static> jidoka_api::FollowUpMessage for Ui<S> {
    fn follow_up_message_handler(&self) -> Option<jidoka_api::follow_up_message::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::follow_up_message::call(
            move |request, input| {
                let (store, callers, admins) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                );
                async move {
                    let id = MessageId(cursor(Some(&input.id), "id")?);
                    let (user, _) = answerer(&store, &callers, &admins, &request, id).await?;
                    let said = input.body.body;
                    if said.trim().is_empty() {
                        return Err(refuse(
                            StatusCode::BAD_REQUEST,
                            "follow-up body must not be empty",
                        ));
                    }
                    let recorded = kept(&store, move |store| {
                        store.follow_up(id, Some(user), &said, clock::now_ms())
                    })
                    .await?;
                    match recorded {
                        Ok(()) => Ok(wire::FollowUpRecorded { id: number(id.0)? }),
                        Err(jidoka_factory_store::Error::Message(refusal)) => Err(refuse(
                            StatusCode::CONFLICT,
                            &format!("cannot record follow-up: {refusal:?}"),
                        )),
                        Err(error) => Err(failure(&error.to_string())),
                    }
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ListForges for Ui<S> {
    fn list_forges_handler(&self) -> Option<jidoka_api::list_forges::Call> {
        let login = self.login();
        Some(jidoka_api::list_forges::call(move |_, _| {
            let login = login.clone();
            async move {
                // The Forges are the store's, which is read on a thread of its own.
                let listed =
                    signing_in(move || Ok(login.map_or_else(Vec::new, |login| login.forges())))
                        .await?;
                Ok(listed
                    .into_iter()
                    .map(|(name, kind)| wire::ForgeView { name, kind })
                    .collect())
            }
        }))
    }
}

/// What a sign-in's operation answers: the work is blocking, so it runs on a thread of its own.
async fn signing_in<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, crate::login::Refusal> + Send + 'static,
) -> Result<T, Refused> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| failure(&error.to_string()))?
        .map_err(|refusal| match refusal {
            crate::login::Refusal::NoSuchForge => refuse(StatusCode::NOT_FOUND, "no such Forge"),
            crate::login::Refusal::Refused(why) => refuse(StatusCode::FORBIDDEN, &why),
            crate::login::Refusal::Failed(why) => failure(&why),
        })
}

impl<S: Backing + 'static> jidoka_api::StartSignIn for Ui<S> {
    fn start_sign_in_handler(&self) -> Option<jidoka_api::start_sign_in::Call> {
        let login = self.login();
        Some(jidoka_api::start_sign_in::call(move |_, input| {
            let login = login.clone();
            async move {
                let login = login.ok_or_else(|| refuse(StatusCode::NOT_FOUND, "no such Forge"))?;
                let started = signing_in(move || login.start(&input.forge)).await?;
                Ok(jidoka_api::start_sign_in::Answer {
                    location: started.location,
                    set_cookie: started.set_cookie,
                })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::FinishSignIn for Ui<S> {
    fn finish_sign_in_handler(&self) -> Option<jidoka_api::finish_sign_in::Call> {
        let login = self.login();
        Some(jidoka_api::finish_sign_in::call(move |request, input| {
            let login = login.clone();
            async move {
                let login = login.ok_or_else(|| refuse(StatusCode::NOT_FOUND, "no such Forge"))?;
                let attempt =
                    crate::cookie::value_named(&request.headers, crate::cookie::ATTEMPT_NAME);
                let finished = signing_in(move || {
                    login.finish(
                        &input.forge,
                        attempt.as_deref(),
                        input.state.as_deref(),
                        input.code.as_deref(),
                        input.error.as_deref(),
                    )
                })
                .await?;
                Ok(jidoka_api::finish_sign_in::Answer {
                    location: finished.location,
                    set_cookie: finished.set_cookie,
                })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::SignOut for Ui<S> {
    fn sign_out_handler(&self) -> Option<jidoka_api::sign_out::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::sign_out::call(move |request, _| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                caller(&store, &callers, &admins, &request).await?;
                if let Some(value) = crate::cookie::value_of(&request.headers) {
                    blocking(&store, move |store| {
                        store
                            .sign_out(&crate::cookie::id_of(&value), clock::now_ms())
                            .map(drop)
                    })
                    .await?;
                }
                Ok(jidoka_api::sign_out::Answer {
                    set_cookie: crate::cookie::clear(),
                })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::WhoAmI for Ui<S> {
    fn who_am_i_handler(&self) -> Option<jidoka_api::who_am_i::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::who_am_i::call(move |request, _| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let (user, directory) = caller(&store, &callers, &admins, &request).await?;
                // A sign-in whose User the directory does not hold names no one.
                let listed = directory
                    .users()
                    .into_iter()
                    .find(|listed| listed.id == user)
                    .ok_or_else(|| refuse(StatusCode::UNAUTHORIZED, "sign in first"))?;
                Ok(wire::Me {
                    id: number(user.0)?,
                    username: listed.account.username,
                    forge: listed.account.forge,
                    factory_admin: directory.is_factory_admin(user),
                })
            }
        }))
    }
}

/// Run a passkey ceremony step off the async threads, with what it refuses as the contract says.
async fn ceremony<S: Backing + 'static, T: Send + 'static>(
    ceremonies: Option<Arc<crate::passkey::Passkey<S>>>,
    work: impl FnOnce(&crate::passkey::Passkey<S>) -> Result<T, crate::passkey::Refusal>
    + Send
    + 'static,
) -> Result<T, Refused> {
    let ceremonies =
        ceremonies.ok_or_else(|| refuse(StatusCode::NOT_FOUND, "passkeys are not configured"))?;
    tokio::task::spawn_blocking(move || work(&ceremonies))
        .await
        .map_err(|error| failure(&error.to_string()))?
        .map_err(|refusal| match refusal {
            crate::passkey::Refusal::Refused(why) => refuse(StatusCode::FORBIDDEN, &why),
            crate::passkey::Refusal::Failed(why) => {
                tracing::warn!(%why, "a passkey ceremony failed");
                failure("the Factory could not do it")
            }
        })
}

impl<S: Backing + 'static> jidoka_api::StartPasskeyRegistration for Ui<S> {
    fn start_passkey_registration_handler(
        &self,
    ) -> Option<jidoka_api::start_passkey_registration::Call> {
        let (store, callers, admins, ceremonies) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.passkey(),
        );
        Some(jidoka_api::start_passkey_registration::call(
            move |request, _| {
                let (store, callers, admins, ceremonies) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    ceremonies.clone(),
                );
                async move {
                    let (user, _) = caller(&store, &callers, &admins, &request).await?;
                    let started =
                        ceremony(ceremonies, move |passkey| passkey.start_registration(user))
                            .await?;
                    Ok(jidoka_api::start_passkey_registration::Answer {
                        body: options_of(&started.challenge)?,
                        set_cookie: started.set_cookie,
                    })
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::FinishPasskeyRegistration for Ui<S> {
    fn finish_passkey_registration_handler(
        &self,
    ) -> Option<jidoka_api::finish_passkey_registration::Call> {
        let (store, callers, admins, ceremonies) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.passkey(),
        );
        Some(jidoka_api::finish_passkey_registration::call(
            move |request, input| {
                let (store, callers, admins, ceremonies) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    ceremonies.clone(),
                );
                async move {
                    let (user, _) = caller(&store, &callers, &admins, &request).await?;
                    let held =
                        crate::cookie::value_named(&request.headers, crate::cookie::CEREMONY_NAME);
                    let answer = answer_of(&input.body);
                    ceremony(ceremonies, move |passkey| {
                        passkey.finish_registration(user, held.as_deref(), &answer)
                    })
                    .await
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::StartPasskeySignIn for Ui<S> {
    fn start_passkey_sign_in_handler(&self) -> Option<jidoka_api::start_passkey_sign_in::Call> {
        let ceremonies = self.passkey();
        Some(jidoka_api::start_passkey_sign_in::call(move |_, input| {
            let ceremonies = ceremonies.clone();
            async move {
                let started = ceremony(ceremonies, move |passkey| {
                    passkey.start_sign_in(&input.body.forge, &input.body.username)
                })
                .await?;
                Ok(jidoka_api::start_passkey_sign_in::Answer {
                    body: options_of(&started.challenge)?,
                    set_cookie: started.set_cookie,
                })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::FinishPasskeySignIn for Ui<S> {
    fn finish_passkey_sign_in_handler(&self) -> Option<jidoka_api::finish_passkey_sign_in::Call> {
        let ceremonies = self.passkey();
        Some(jidoka_api::finish_passkey_sign_in::call(
            move |request, input| {
                let ceremonies = ceremonies.clone();
                async move {
                    let held =
                        crate::cookie::value_named(&request.headers, crate::cookie::CEREMONY_NAME);
                    let answer = answer_of(&input.body);
                    let set_cookie = ceremony(ceremonies, move |passkey| {
                        passkey.finish_sign_in(held.as_deref(), &answer)
                    })
                    .await?;
                    Ok(jidoka_api::finish_passkey_sign_in::Answer { set_cookie })
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::DecideStep for Ui<S> {
    fn decide_step_handler(&self) -> Option<jidoka_api::decide_step::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::decide_step::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let id = MessageId(cursor(Some(&input.id), "id")?);
                let (user, message) = answerer(&store, &callers, &admins, &request, id).await?;
                // The person sees the Escalation that passed the request to them, or the request: the decision is on the request.
                let request_id = message.refers.unwrap_or(id);
                let run = input.body.run;
                let decided = kept(&store, move |store| {
                    crate::decisions::decide(
                        store,
                        request_id,
                        run,
                        Replier::Person,
                        Some(user),
                        clock::now_ms(),
                    )
                })
                .await?;
                match decided {
                    Ok(replied) => Ok(wire::Replied {
                        closed: replied
                            .closed
                            .iter()
                            .map(|closed| number(closed.0))
                            .collect::<Result<_, _>>()?,
                        delivered: None,
                    }),
                    Err(jidoka_factory_store::Error::Message(refusal)) => Err(refuse(
                        StatusCode::CONFLICT,
                        &format!("the Step cannot be decided: {refusal:?}"),
                    )),
                    Err(error) => Err(failure(&error.to_string())),
                }
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::DecideGuardedHandoff for Ui<S> {
    fn decide_guarded_handoff_handler(&self) -> Option<jidoka_api::decide_guarded_handoff::Call> {
        let (store, callers, admins, projects) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.merge_projects.clone(),
        );
        Some(jidoka_api::decide_guarded_handoff::call(
            move |request, input| {
                let (store, callers, admins, projects) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    projects.clone(),
                );
                async move {
                    let id = MessageId(cursor(Some(&input.id), "id")?);
                    let (user, message) = answerer(&store, &callers, &admins, &request, id).await?;
                    let open = matches!(message.state, jidoka_factory_store::State::Open);
                    let decision = input.body;
                    let decided = blocking(&store, move |store| {
                        let Some(handoff) = store.guarded_handoff(id)?.filter(|_| open) else {
                            return Ok(Err((
                                StatusCode::CONFLICT,
                                "this Message is not an open Guarded-path Handoff",
                            )));
                        };
                        if let Err(why) = crate::managers::guarded_head_matches(
                            projects.as_deref(),
                            &handoff,
                            &decision.head_sha,
                        ) {
                            return Ok(Err((StatusCode::CONFLICT, why)));
                        }
                        match store.decide_guarded_handoff_as(
                            id,
                            &decision.head_sha,
                            &GuardedActor::User(user),
                            decision.approve,
                            clock::now_ms(),
                        ) {
                            Ok(replied) => Ok(Ok(replied)),
                            Err(Error::GuardedAccess) => Ok(Err((
                                StatusCode::FORBIDDEN,
                                "write Access to the Project is needed",
                            ))),
                            Err(Error::Message(_)) => Ok(Err((
                                StatusCode::CONFLICT,
                                "this Guarded-path Handoff no longer awaits a decision",
                            ))),
                            Err(error) => Err(error),
                        }
                    })
                    .await?;
                    let replied = decided.map_err(|(status, why)| refuse(status, why))?;
                    Ok(wire::Replied {
                        closed: replied
                            .closed
                            .into_iter()
                            .map(|id| number(id.0))
                            .collect::<Result<_, _>>()?,
                        delivered: replied.delivered.map(|id| number(id.0)).transpose()?,
                    })
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ResolveInput for Ui<S> {
    fn resolve_input_handler(&self) -> Option<jidoka_api::resolve_input::Call> {
        let (store, callers, admins) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
        );
        Some(jidoka_api::resolve_input::call(move |request, input| {
            let (store, callers, admins) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
            );
            async move {
                let id = MessageId(cursor(Some(&input.id), "id")?);
                let (user, _) = answerer(&store, &callers, &admins, &request, id).await?;
                match kept(&store, move |store| {
                    store.resolve_forge_input(id, &GuardedActor::User(user), clock::now_ms())
                })
                .await?
                {
                    Ok(()) => Ok(()),
                    Err(Error::GuardedAccess) => {
                        Err(forbidden("write Access to the Project is needed"))
                    }
                    Err(Error::Message(_)) => Err(refuse(
                        StatusCode::CONFLICT,
                        "this Input is not open in the human Inbox",
                    )),
                    Err(error) => Err(failure(&error.to_string())),
                }
            }
        }))
    }
}

/// What a ceremony asks of the browser, from the text the port to the authenticators' protocol gives: the options as that protocol writes
/// them, which the contract's models mirror.
fn options_of<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, Refused> {
    serde_json::from_str(text).map_err(|error| {
        tracing::warn!(%error, "the options of a passkey ceremony are not what the contract says");
        failure("the options of the ceremony could not be made")
    })
}

/// What the authenticator answered, as the text the port to the authenticators' protocol reads. A credential of the contract's shapes
/// always writes: were it not to, the empty text is an answer that the port does not understand and refuses.
fn answer_of<T: serde::Serialize>(credential: &T) -> String {
    serde_json::to_string(credential).unwrap_or_default()
}
