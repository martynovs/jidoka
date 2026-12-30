//! The Outpost's receiver of OpenTelemetry: what it reads as Usage, whose Usage it keeps, and what it refuses.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;

use jidoka_domain::command::WorkerId;
use jidoka_outpost_cli::events::to_wire;
use jidoka_outpost_cli::mcp::Tokens;
use jidoka_outpost_cli::otlp::{Usage, router, usage_of};
use jidoka_outpost_store::OutpostStore;
use jidoka_outpost_store_sqlite::Sqlite;
use jidoka_protocol::types as wire;
use serde_json::{Value, json};

fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn number(key: &str, value: i64) -> Value {
    json!({"key": key, "value": {"intValue": value}})
}

/// Claude Code's `api_request` log record, with the account attributes every record of it carries.
fn api_request(input: i64, output: i64) -> Value {
    json!({"body": {"stringValue": "claude_code.api_request"}, "attributes": [
        string("user.email", "someone@example.com"),
        string("event.name", "api_request"),
        string("model", "claude-haiku-5-5"),
        number("input_tokens", input),
        number("output_tokens", output),
        number("cache_read_tokens", 11382),
        number("cache_creation_tokens", 10344),
        {"key": "cost_usd", "value": {"doubleValue": 0.002}},
    ]})
}

fn export(tags: &[Value], records: &[Value]) -> Value {
    json!({"resourceLogs": [{
        "resource": {"attributes": tags},
        "scopeLogs": [{"scope": {"name": "com.anthropic.claude_code.events"}, "logRecords": records}],
    }]})
}

fn tagged(worker: &str) -> Vec<Value> {
    vec![
        string("service.name", "claude-code"),
        string("jidoka.worker", worker),
    ]
}

fn usage_in(export: &Value) -> Vec<Usage> {
    usage_of(export.to_string().as_bytes()).unwrap()
}

#[test]
fn a_model_call_is_the_usage_of_the_worker_its_resource_names() {
    let found = usage_in(&export(&tagged("w1"), &[api_request(2, 76)]));
    assert_eq!(
        found,
        vec![Usage {
            worker: "w1".to_owned(),
            model: "claude-haiku-5-5".to_owned(),
            input_tokens: 2,
            output_tokens: 76,
            cache_read_tokens: 11382,
            cache_creation_tokens: 10344,
        }]
    );
    let event: Value = serde_json::from_str(&found[0].body()).unwrap();
    assert_eq!(
        event,
        json!({"worker": "w1", "model": "claude-haiku-5-5", "input_tokens": 2, "output_tokens": 76,
               "cache_read_tokens": 11382, "cache_creation_tokens": 10344}),
        "nothing of the account or the cost is kept"
    );
}

/// Codex's `codex.sse_event`, as it posted the end of a response: some counts as text, some as integers, and the cached tokens inside the input.
fn codex_sse_event(kind: &str) -> Value {
    json!({"attributes": [
        string("event.name", "codex.sse_event"),
        string("event.kind", kind),
        string("conversation.id", "01a24a3f"),
        string("model", "gpt-6.2-sol"),
        string("input_token_count", "17014"),
        string("output_token_count", "5"),
        json!({"key": "cached_token_count", "value": {"intValue": "16768"}}),
        json!({"key": "cache_write_token_count", "value": {"intValue": "7"}}),
    ]})
}

#[test]
fn a_response_codex_completes_is_usage_with_its_cached_tokens_taken_out_of_the_input() {
    let found = usage_in(&export(
        &tagged("w1"),
        &[
            codex_sse_event("response.completed"),
            codex_sse_event("response.output_text.delta"),
        ],
    ));
    assert_eq!(
        found,
        vec![Usage {
            worker: "w1".to_owned(),
            model: "gpt-6.2-sol".to_owned(),
            input_tokens: 246,
            output_tokens: 5,
            cache_read_tokens: 16768,
            cache_creation_tokens: 7,
        }],
        "a response that is not complete is not counted, and the input is the 246 that were not cached"
    );
}

#[test]
fn a_codex_response_whose_cached_count_cannot_be_trusted_is_not_usage() {
    let with = |cached: Value| {
        let mut record = codex_sse_event("response.completed");
        record["attributes"]
            .as_array_mut()
            .unwrap()
            .retain(|attribute| attribute["key"] != "cached_token_count");
        record["attributes"].as_array_mut().unwrap().push(cached);
        usage_in(&export(&tagged("w1"), &[record]))
    };
    let cached = |value: Value| json!({"key": "cached_token_count", "value": value});
    assert_eq!(
        with(cached(json!({"intValue": "17015"}))).len(),
        0,
        "more cached than the input"
    );
    assert_eq!(
        with(cached(json!({"stringValue": "many"}))).len(),
        0,
        "a count that is not one"
    );
    assert_eq!(
        with(cached(json!({"intValue": "17014"})))[0].input_tokens,
        0,
        "all of it cached"
    );

    let mut none_cached = codex_sse_event("response.completed");
    none_cached["attributes"]
        .as_array_mut()
        .unwrap()
        .retain(|attribute| attribute["key"] != "cached_token_count");
    assert_eq!(
        usage_in(&export(&tagged("w1"), &[none_cached]))[0].input_tokens,
        17014,
        "no cached count is none cached"
    );
}

#[test]
fn a_count_is_read_as_a_number_or_as_the_text_otlp_json_maps_an_integer_to() {
    let mut record = api_request(0, 0);
    record["attributes"] = json!([
        string("event.name", "api_request"),
        string("model", "m"),
        {"key": "input_tokens", "value": {"intValue": "1122"}},
        {"key": "output_tokens", "value": {"intValue": "23"}},
    ]);
    let found = usage_in(&export(&tagged("w1"), &[record]));
    assert_eq!(
        (
            found[0].input_tokens,
            found[0].output_tokens,
            found[0].cache_read_tokens
        ),
        (1122, 23, 0),
        "a cache that is not reported is none read"
    );
}

#[test]
fn only_a_model_call_with_its_tokens_and_a_worker_is_usage() {
    let mut other = api_request(1, 1);
    other["attributes"][1] = string("event.name", "tool_result");
    let mut no_output = api_request(1, 1);
    no_output["attributes"]
        .as_array_mut()
        .unwrap()
        .retain(|attribute| attribute["key"] != "output_tokens");
    let mut negative = api_request(1, 1);
    negative["attributes"][3] = number("input_tokens", -5);
    let found = usage_in(&export(
        &tagged("w1"),
        &[other, no_output, negative, api_request(3, 4)],
    ));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].input_tokens, 3);

    let mut huge = api_request(1, 1);
    huge["attributes"][3] = number("input_tokens", i64::MAX);
    let mut long_name = api_request(1, 1);
    long_name["attributes"][2] = string("model", &"m".repeat(129));
    assert_eq!(
        usage_in(&export(&tagged("w1"), &[huge, long_name])).len(),
        0,
        "a count no model call has, and a name that is not one, are not Usage"
    );
    let many = vec![api_request(1, 1); 1500];
    assert_eq!(
        usage_in(&export(&tagged("w1"), &many)).len(),
        1000,
        "one post is read for 1000 calls at most"
    );

    let untagged = export(
        &[string("service.name", "claude-code")],
        &[api_request(1, 1)],
    );
    assert_eq!(usage_in(&untagged).len(), 0);

    let mut on_the_record = api_request(1, 1);
    on_the_record["attributes"]
        .as_array_mut()
        .unwrap()
        .push(string("jidoka.worker", "w9"));
    assert_eq!(usage_in(&export(&[], &[on_the_record]))[0].worker, "w9");

    assert_ne!(usage_of(b"not json").unwrap_err(), "");
    assert_eq!(usage_of(b"{}").unwrap().len(), 0);
}

struct Receiver {
    url: String,
    tokens: Arc<Tokens>,
    store: Arc<Sqlite>,
    task: tokio::task::JoinHandle<()>,
}

async fn receiver() -> Receiver {
    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/logs", listener.local_addr().unwrap());
    let app = router(Arc::clone(&tokens), Arc::clone(&store));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Receiver {
        url,
        tokens,
        store,
        task,
    }
}

async fn post(url: &str, content_type: &str, encoding: Option<&str>, body: &str) -> u16 {
    let (url, content_type, encoding, body) = (
        url.to_owned(),
        content_type.to_owned(),
        encoding.map(str::to_owned),
        body.to_owned(),
    );
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = agent.post(&url).header("Content-Type", &content_type);
        if let Some(encoding) = encoding {
            request = request.header("Content-Encoding", &encoding);
        }
        request.send(body).unwrap().status().as_u16()
    })
    .await
    .unwrap()
}

fn worker(name: &str) -> WorkerId {
    WorkerId(name.to_owned())
}

// r[verify adr-0014]
#[tokio::test]
async fn the_usage_of_a_worker_whose_agent_runs_is_recorded_as_an_event_and_no_other() {
    let receiver = receiver().await;
    receiver.tokens.mint(&worker("w1"), &["done"]).unwrap();
    let body = export(&tagged("w1"), &[api_request(2, 76), api_request(5, 7)]).to_string();
    assert_eq!(
        post(&receiver.url, "application/json", None, &body).await,
        200
    );

    let events = receiver.store.events_after(0, 10).unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| event.kind.as_str())
            .collect::<Vec<_>>(),
        ["worker_usage"; 2]
    );
    let first: Value = serde_json::from_str(&events[0].body).unwrap();
    assert_eq!(first["worker"], "w1");
    assert_eq!(first["output_tokens"], 76);
    let sent = to_wire(&events[0]).unwrap().body;
    assert!(
        matches!(&sent, wire::EventBody::WorkerUsage(usage)
            if usage.worker.0 == "w1" && usage.model == "claude-haiku-5-5" && usage.output_tokens == 76),
        "{sent:?}"
    );

    let stranger = export(&tagged("w2"), &[api_request(1, 1)]).to_string();
    assert_eq!(
        post(
            &receiver.url,
            "application/json; charset=utf-8",
            None,
            &stranger
        )
        .await,
        200,
        "told it was received, so that its exporter does not send it again"
    );
    receiver.tokens.revoke(&worker("w1"));
    assert_eq!(
        post(&receiver.url, "application/json", None, &body).await,
        200
    );
    assert_eq!(
        receiver.store.events_after(0, 10).unwrap().len(),
        2,
        "no Agent of w2, none of w1 now"
    );
    receiver.task.abort();
}

#[tokio::test]
async fn what_the_receiver_cannot_read_is_refused_so_that_nothing_is_taken_for_usage() {
    let receiver = receiver().await;
    receiver.tokens.mint(&worker("w1"), &["done"]).unwrap();
    let body = export(&tagged("w1"), &[api_request(2, 76)]).to_string();
    assert_eq!(
        post(&receiver.url, "application/x-protobuf", None, &body).await,
        415
    );
    assert_eq!(
        post(&receiver.url, "application/json", Some("gzip"), &body).await,
        415
    );
    assert_eq!(
        post(&receiver.url, "application/json", None, "not json").await,
        400
    );
    assert_eq!(receiver.store.events_after(0, 10).unwrap().len(), 0);
    receiver.task.abort();
}
