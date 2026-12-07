//! The Outpost's receiver of the OpenTelemetry its Agents export ([ADR 0014](../../../docs/adr/0014-agents-report-usage-and-telemetry-over-opentelemetry.md)):
//! an Agent on the Host posts its logs as OTLP over `http/json` to the address it was started with, and each model call it reports becomes a
//! `worker_usage` Event of the Worker that the Agent tagged it with. Nothing else of what is posted is kept: the account and the machine that
//! the exporters add to every record are dropped here.
//!
//! An Agent presents no bearer here: the one of the MCP endpoint is kept out of an Agent's argument list and environment, which is where an
//! exporter would hold one. What it posts is counted only for a Worker whose Agent runs on this Outpost now.

use std::sync::Arc;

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
use crate::mcp::Tokens;

/// The attribute that tags what an Agent exports with its Worker.
pub const WORKER: &str = "jidoka.worker";

/// The tokens one model call consumed, as its Agent reported them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    /// The Worker the Agent tagged the call with.
    pub worker: String,
    /// The model that answered.
    pub model: String,
    /// The tokens read as the prompt, apart from the cached ones.
    pub input_tokens: i64,
    /// The tokens the model wrote.
    pub output_tokens: i64,
    /// The tokens read from the prompt cache.
    pub cache_read_tokens: i64,
    /// The tokens written to the prompt cache.
    pub cache_creation_tokens: i64,
}

impl Usage {
    /// The body of the Event that says it.
    #[must_use]
    pub fn body(&self) -> String {
        json!({
            "worker": self.worker,
            "model": self.model,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cache_read_tokens": self.cache_read_tokens,
            "cache_creation_tokens": self.cache_creation_tokens,
        })
        .to_string()
    }
}

/// The objects of an array that `value` holds under `key`: none when there is no such array.
fn items<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// The value of the attribute `key` in a list of OTLP attributes.
fn attribute<'a>(attributes: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    attributes?
        .as_array()?
        .iter()
        .find(|attribute| attribute.get("key").and_then(Value::as_str) == Some(key))?
        .get("value")
}

fn text(value: Option<&Value>) -> Option<&str> {
    value?.get("stringValue")?.as_str()
}

/// The most tokens one count may say: a model call is far under it, and a post of 1000 of them cannot overflow a sum.
const MAX_TOKENS: i64 = 1 << 40;

/// The longest model name kept: an Event holds it, and nothing here authenticates what posts.
const MAX_MODEL: usize = 128;

/// The most model calls one post is read for, each of which is stored as an Event and sent on.
const MAX_CALLS: usize = 1000;

/// A count: OTLP's JSON carries an integer as a number or, as its mapping says, as text, and Codex says some of its counts as a string.
fn count(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    let int = value.get("intValue").or_else(|| value.get("stringValue"))?;
    int.as_i64()
        .or_else(|| int.as_str()?.parse().ok())
        .filter(|count| (0..=MAX_TOKENS).contains(count))
}

/// What a log record says of a model call, when it is the record of one that a Worker's Agent made: `tagged` is the Worker the resource the
/// record came in is tagged with. A record with no count of input or output tokens says nothing of tokens, and none is counted for it.
///
/// Claude Code's `api_request` and the Pi extension's count the input apart from the cache; Codex's `codex.sse_event` that completes a
/// response counts the cached tokens in its input, which are taken out of it so that the three agree.
fn usage_in(record: &Value, tagged: Option<&str>) -> Option<Usage> {
    let attributes = record.get("attributes");
    let tokens = |key: &str| count(attribute(attributes, key));
    let (input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens) =
        match text(attribute(attributes, "event.name"))? {
            "api_request" => (
                tokens("input_tokens")?,
                tokens("output_tokens")?,
                tokens("cache_read_tokens").unwrap_or(0),
                tokens("cache_creation_tokens").unwrap_or(0),
            ),
            "codex.sse_event"
                if text(attribute(attributes, "event.kind")) == Some("response.completed") =>
            {
                // No cached count is none cached, but one that cannot be read, or that is more than the input, is not Usage to trust.
                let cached = match attribute(attributes, "cached_token_count") {
                    None => 0,
                    Some(_) => tokens("cached_token_count")?,
                };
                (
                    Some(tokens("input_token_count")? - cached).filter(|input| *input >= 0)?,
                    tokens("output_token_count")?,
                    cached,
                    tokens("cache_write_token_count").unwrap_or(0),
                )
            }
            _ => return None,
        };
    Some(Usage {
        worker: tagged
            .or_else(|| text(attribute(attributes, WORKER)))?
            .to_owned(),
        model: text(attribute(attributes, "model"))
            .filter(|model| !model.is_empty() && model.len() <= MAX_MODEL)?
            .to_owned(),
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_creation_tokens,
    })
}

/// The model calls in an OTLP export of logs, as `http/json`: Claude Code's `api_request` events, those of the
/// `@martynovs/pi-token-usage-otel` extension of Pi, which says them the same way, and the responses that Codex completes.
///
/// # Errors
/// The text of the failure when `body` is not JSON.
pub fn usage_of(body: &[u8]) -> Result<Vec<Usage>, String> {
    let export: Value = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    Ok(items(&export, "resourceLogs")
        .flat_map(|resource| {
            let tagged = text(attribute(resource.pointer("/resource/attributes"), WORKER));
            items(resource, "scopeLogs")
                .flat_map(|scope| items(scope, "logRecords"))
                .filter_map(move |record| usage_in(record, tagged))
        })
        .take(MAX_CALLS)
        .collect())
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

/// The router of the receiver, at `/v1/logs`, the path an OTLP exporter appends to the endpoint it is given.
pub fn router<S: OutpostStore + 'static>(tokens: Arc<Tokens>, store: Arc<S>) -> Router {
    Router::new()
        .route("/v1/logs", post(logs::<S>))
        .with_state(Shared { tokens, store })
}

async fn logs<S: OutpostStore + 'static>(
    State(shared): State<Shared<S>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    if !header("content-type").is_some_and(|kind| kind.starts_with("application/json"))
        || header("content-encoding").is_some_and(|coding| coding != "identity")
    {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "the Outpost takes OTLP as uncompressed `http/json`",
        )
            .into_response();
    }
    let Ok(calls) = usage_of(&body) else {
        return (StatusCode::BAD_REQUEST, "not OTLP as JSON").into_response();
    };
    let calls: Vec<Usage> = calls
        .into_iter()
        .filter(|usage| shared.tokens.has(&WorkerId(usage.worker.clone())))
        .collect();
    if !calls.is_empty() {
        let store = Arc::clone(&shared.store);
        let recorded = tokio::task::spawn_blocking(move || {
            let at = clock::now_ms();
            calls.iter().try_for_each(|usage| {
                store
                    .record_event("worker_usage", &usage.body(), at)
                    .map(drop)
            })
        })
        .await;
        if !matches!(recorded, Ok(Ok(()))) {
            tracing::warn!("the Usage of a post was not recorded");
            return (StatusCode::INTERNAL_SERVER_ERROR, "not recorded").into_response();
        }
    }
    axum::Json(json!({})).into_response()
}
