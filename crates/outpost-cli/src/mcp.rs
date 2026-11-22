//! The Outpost's MCP endpoint, which is the only one: an Agent on the Host reaches it, and every tool call becomes an Event of the Outpost
//! ([access](../../../docs/access.md)). An Agent authenticates with a bearer that the Outpost mints for each run of the Agent, bound to its
//! Worker and to the tools of its Role, sent on every request. It speaks both eras of the protocol by needing no session: `initialize` is
//! answered for the clients that send it, and no request needs one.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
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

struct Shared<S> {
    tokens: Arc<Tokens>,
    store: Arc<S>,
}

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self {
            tokens: Arc::clone(&self.tokens),
            store: Arc::clone(&self.store),
        }
    }
}

/// The router of the endpoint, at `/mcp`.
pub fn router<S: OutpostStore + 'static>(tokens: Arc<Tokens>, store: Arc<S>) -> Router {
    Router::new()
        .route("/mcp", post(rpc::<S>))
        .with_state(Shared { tokens, store })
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
    let Some(outcome) = params
        .get("arguments")
        .and_then(|arguments| arguments.get("outcome"))
        .and_then(Value::as_str)
    else {
        return failure(id, -32602, "outcome is required");
    };
    if outcome.len() > MAX_OUTCOME {
        return failure(
            id,
            -32602,
            &format!("outcome is at most {MAX_OUTCOME} bytes"),
        );
    }
    let body = json!({"worker": grant.worker.0, "outcome": outcome}).to_string();
    let store = Arc::clone(&shared.store);
    let recorded = tokio::task::spawn_blocking(move || {
        store.record_event("agent_done", &body, clock::now_ms())
    })
    .await;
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
