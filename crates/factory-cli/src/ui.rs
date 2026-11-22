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
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::Store;

const PAGE: u32 = 1000;

/// The UI API over a store and the Outposts registered with the Factory.
pub struct Ui<S> {
    store: Arc<S>,
    outposts: Arc<BTreeSet<String>>,
}

impl<S: Store + 'static> Ui<S> {
    /// The API over `store`, for the Outposts named by their endpoint ids.
    #[must_use]
    pub fn new(store: Arc<S>, outposts: BTreeSet<String>) -> Self {
        Self {
            store,
            outposts: Arc::new(outposts),
        }
    }

    /// The router that serves it, with the `OpenAPI` document at `/api/openapi.json`.
    pub fn router(&self) -> Router {
        let router = jidoka_api::mount(Router::new(), self);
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

/// Run a store call off the async threads, as every shell of a blocking port does.
async fn blocking<S: Store + 'static, T: Send + 'static>(
    store: &Arc<S>,
    call: impl FnOnce(&S) -> Result<T, jidoka_factory_store::Error> + Send + 'static,
) -> Result<T, Refused> {
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || call(&store))
        .await
        .map_err(|error| failure(&error.to_string()))?
        .map_err(|error| failure(&error.to_string()))
}

impl<S: Store + 'static> jidoka_api::Health for Ui<S> {
    fn health_handler(&self) -> Option<jidoka_api::health::Call> {
        Some(jidoka_api::health::call(|_, _| async {
            Ok(wire::Health {
                status: "ok".to_owned(),
            })
        }))
    }
}

impl<S: Store + 'static> jidoka_api::ListOutposts for Ui<S> {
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

impl<S: Store + 'static> jidoka_api::ListCommands for Ui<S> {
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

impl<S: Store + 'static> jidoka_api::ListOutpostEvents for Ui<S> {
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
