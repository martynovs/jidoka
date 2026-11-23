//! The Outpost's MCP endpoint, which is the only one: an Agent on the Host reaches it, and every tool call becomes an Event of the Outpost
//! ([access](../../../docs/access.md)). An Agent authenticates with a bearer that the Outpost mints for each run of the Agent, bound to its
//! Worker and to the tools of its Role, sent on every request. It speaks both eras of the protocol by needing no session: `initialize` is
//! answered for the clients that send it, and no request needs one.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use jidoka_domain::command::WorkerId;
use jidoka_outpost_store::OutpostStore;
use serde_json::{Value, json};

use crate::clock;

/// What a bearer lets its Agent do.
#[derive(Debug, Clone)]
struct Grant {
    worker: WorkerId,
    tools: BTreeSet<String>,
}

/// The bearers that are good now: minted when an Agent starts, revoked when it is stopped or ends.
#[derive(Debug, Default)]
pub struct Tokens {
    grants: Mutex<BTreeMap<String, Grant>>,
}

impl Tokens {
    /// Mint a bearer for the Agent of `worker`, good for the tools named.
    ///
    /// # Errors
    /// The text of the failure when the system has no randomness to give.
    pub fn mint(&self, worker: &WorkerId, tools: &[&str]) -> Result<String, String> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        let mut bearer = String::new();
        for byte in bytes {
            write!(bearer, "{byte:02x}").map_err(|error| error.to_string())?;
        }
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                bearer.clone(),
                Grant {
                    worker: worker.clone(),
                    tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
                },
            );
        Ok(bearer)
    }

    /// Whether a Worker has a bearer that is good now.
    #[must_use]
    pub fn has(&self, worker: &WorkerId) -> bool {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|grant| &grant.worker == worker)
    }

    /// Revoke every bearer of a Worker.
    pub fn revoke(&self, worker: &WorkerId) {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, grant| &grant.worker != worker);
    }

    fn grant(&self, bearer: &str) -> Option<Grant> {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(bearer)
            .cloned()
    }
}

/// What a read of an Agent's Inbox gave: the Replies, each with its number, and the number to read on from.
pub struct Read {
    /// The Replies in order.
    pub replies: Vec<(u64, String)>,
    /// Where to read on.
    pub next: u64,
}

/// What [`Replies::read`] answers.
pub type ReadFuture<'a> = Pin<Box<dyn Future<Output = Result<Read, String>> + Send + 'a>>;

/// The Replies to what an Agent asked, which the Factory holds in the Agent's Inbox: the Outpost reads them over its link when the Agent
/// looks.
pub trait Replies: Send + Sync {
    /// The Replies in the Inbox of the Agent of `worker` after `after`, each with its number, in order, and the number to read on from.
    fn read<'a>(&'a self, worker: &'a WorkerId, after: u64) -> ReadFuture<'a>;
}

struct Shared<S> {
    tokens: Arc<Tokens>,
    store: Arc<S>,
    replies: Arc<dyn Replies>,
}

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self {
            tokens: Arc::clone(&self.tokens),
            store: Arc::clone(&self.store),
            replies: Arc::clone(&self.replies),
        }
    }
}

/// The router of the endpoint, at `/mcp`.
pub fn router<S: OutpostStore + 'static>(
    tokens: Arc<Tokens>,
    store: Arc<S>,
    replies: Arc<dyn Replies>,
) -> Router {
    Router::new()
        .route("/mcp", post(rpc::<S>))
        .with_state(Shared {
            tokens,
            store,
            replies,
        })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the result is built for the call: `json!` borrows it"
)]
fn reply(id: &Value, result: Value) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn failure(id: &Value, code: i64, message: &str) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

/// The tools an Agent can be granted.
fn tool_list(granted: &BTreeSet<String>) -> Vec<Value> {
    let mut tools = Vec::new();
    if granted.contains("done") {
        tools.push(json!({
            "name": "done",
            "description": "Say that the work of this Step is done, with its outcome. Nothing else moves the work forward.",
            "inputSchema": {
                "type": "object",
                "properties": {"outcome": {"type": "string", "description": "How the Step ended, as its Pipeline names it."}},
                "required": ["outcome"],
            },
        }));
    }
    if granted.contains("ask") {
        tools.push(json!({
            "name": "ask",
            "description": "Ask for a decision or for data that this Step cannot go on without. The Project's Coordinator answers, or passes it to a person. The answer is not part of this call's result.",
            "inputSchema": {
                "type": "object",
                "properties": {"question": {"type": "string", "description": "What is needed, and what it is needed for."}},
                "required": ["question"],
            },
        }));
    }
    if granted.contains("inbox") {
        tools.push(json!({
            "name": "inbox",
            "description": "Read the answers to what this Step asked, after the last one you read. Each has a number; pass the `next` of the last result as `after` to read only what is new. An answer that is not here yet has not been given.",
            "inputSchema": {
                "type": "object",
                "properties": {"after": {"type": "integer", "minimum": 0, "description": "The number of the last answer you read; 0 for all."}},
            },
        }));
    }
    tools
}

async fn rpc<S: OutpostStore + 'static>(
    State(shared): State<Shared<S>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let bearer = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let Some(grant) = bearer.and_then(|bearer| shared.tokens.grant(bearer)) else {
        return (
            StatusCode::UNAUTHORIZED,
            "a bearer minted for this Agent is needed",
        )
            .into_response();
    };
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return failure(&Value::Null, -32700, "not JSON");
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    match request.get("method").and_then(Value::as_str) {
        Some("initialize") => reply(
            &id,
            json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-11-25"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "jidoka-outpost", "version": env!("CARGO_PKG_VERSION")},
            }),
        ),
        Some("ping") => reply(&id, json!({})),
        Some(method) if method.starts_with("notifications/") => {
            StatusCode::ACCEPTED.into_response()
        }
        Some("tools/list") => reply(&id, json!({"tools": tool_list(&grant.tools)})),
        Some("tools/call") => call(&shared, &grant, &id, &params).await,
        Some(other) => failure(&id, -32601, &format!("no method {other}")),
        None => failure(&id, -32600, "no method"),
    }
}

/// The longest outcome an Agent may name: an Event travels in a message of bounded size, and one Agent must not be able to fill it.
const MAX_OUTCOME: usize = 256;

/// The longest question an Agent may ask, for the same reason.
const MAX_QUESTION: usize = 4096;

async fn call<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    grant: &Grant,
    id: &Value,
    params: &Value,
) -> Response {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !grant.tools.contains(name) {
        return failure(id, -32602, &format!("this Agent has no tool {name}"));
    }
    if name == "inbox" {
        return read_inbox(shared, grant, id, params).await;
    }
    let (kind, field, longest, said) = match name {
        "done" => ("agent_done", "outcome", MAX_OUTCOME, "outcome"),
        "ask" => ("agent_asked", "question", MAX_QUESTION, "question"),
        other => return failure(id, -32602, &format!("this Agent has no tool {other}")),
    };
    let Some(text) = params
        .get("arguments")
        .and_then(|arguments| arguments.get(field))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
    else {
        return failure(
            id,
            -32602,
            &format!("{said} is required, as text with no NUL"),
        );
    };
    if text.len() > longest {
        return failure(id, -32602, &format!("{said} is at most {longest} bytes"));
    }
    let body = json!({"worker": grant.worker.0, field: text}).to_string();
    let store = Arc::clone(&shared.store);
    let recorded =
        tokio::task::spawn_blocking(move || store.record_event(kind, &body, clock::now_ms())).await;
    match recorded {
        Ok(Ok(seq)) => reply(
            id,
            json!({"content": [{"type": "text", "text": format!("recorded as Event {seq}")}], "isError": false}),
        ),
        _ => reply(
            id,
            json!({"content": [{"type": "text", "text": "not recorded"}], "isError": true}),
        ),
    }
}

/// The tool `inbox`: the Replies after the number the Agent names, as JSON text.
async fn read_inbox<S>(shared: &Shared<S>, grant: &Grant, id: &Value, params: &Value) -> Response {
    let after = match params
        .get("arguments")
        .and_then(|arguments| arguments.get("after"))
    {
        None | Some(Value::Null) => 0,
        Some(value) => match value.as_u64().filter(|after| i64::try_from(*after).is_ok()) {
            Some(after) => after,
            None => return failure(id, -32602, "after is a number, 0 or more"),
        },
    };
    match shared.replies.read(&grant.worker, after).await {
        Ok(Read { replies, next }) => {
            let replies: Vec<Value> = replies
                .into_iter()
                .map(|(number, body)| json!({"id": number, "body": body}))
                .collect();
            reply(
                id,
                json!({"content": [{"type": "text", "text": json!({"replies": replies, "next": next}).to_string()}], "isError": false}),
            )
        }
        Err(why) => {
            tracing::warn!(worker = %grant.worker.0, %why, "the Replies of an Agent could not be read");
            reply(
                id,
                json!({"content": [{"type": "text", "text": "the answers could not be read now; ask again later"}], "isError": true}),
            )
        }
    }
}

/// How many Replies one read asks for: an Agent reads on from the last it got.
const REPLIES_AT_A_TIME: u32 = 20;

/// The Replies of the Factory, read over the Outpost's link.
pub struct OverLink<A>(pub A);

impl<A: jidoka_protocol::client::jidoka_link::Api + Send + Sync> Replies for OverLink<A> {
    fn read<'a>(&'a self, worker: &'a WorkerId, after: u64) -> ReadFuture<'a> {
        Box::pin(async move {
            let page = self
                .0
                .read_replies(
                    jidoka_protocol::client::jidoka_link::read_replies::Request {
                        id: worker.0.clone(),
                        after: Some(after.to_string()),
                        limit: Some(REPLIES_AT_A_TIME.to_string()),
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            let number = |value: i64| u64::try_from(value).map_err(|error| error.to_string());
            let replies = page
                .replies
                .into_iter()
                .map(|reply| Ok((number(reply.id.0)?, reply.body)))
                .collect::<Result<Vec<_>, String>>()?;
            Ok(Read {
                replies,
                next: number(page.next.0)?,
            })
        })
    }
}
