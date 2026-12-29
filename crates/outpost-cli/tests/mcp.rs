//! The Outpost's MCP endpoint: who may call it, what it answers, and where a tool call goes.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;

use jidoka_domain::command::WorkerId;
use jidoka_outpost_cli::mcp::{Read, ReadFuture, Replies, Tokens, router};
use jidoka_outpost_store::OutpostStore;
use jidoka_outpost_store_sqlite::Sqlite;
use serde_json::{Value, json};

/// The Replies in an Agent's Inbox, or why they cannot be read.
struct Inbox(Result<Vec<(u64, String)>, String>);

impl Replies for Inbox {
    fn read<'a>(&'a self, worker: &'a WorkerId, after: u64) -> ReadFuture<'a> {
        Box::pin(async move {
            assert_eq!(worker.0, "w1", "only the Agent's own Inbox is read");
            let all = self.0.clone()?;
            let replies: Vec<_> = all.into_iter().filter(|(id, _)| *id > after).collect();
            let next = replies.last().map_or(after, |(id, _)| *id);
            Ok(Read { replies, next })
        })
    }
}

fn no_replies() -> Arc<dyn Replies> {
    Arc::new(Inbox(Ok(Vec::new())))
}

struct Endpoint {
    url: String,
    tokens: Arc<Tokens>,
    store: Arc<Sqlite>,
    task: tokio::task::JoinHandle<()>,
}

async fn endpoint() -> Endpoint {
    let tokens = Arc::new(Tokens::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::new(Inbox(Ok(vec![
            (3, "Postgres".to_owned()),
            (5, "Yes".to_owned()),
        ]))),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Endpoint {
        url,
        tokens,
        store,
        task,
    }
}

async fn post(url: &str, bearer: Option<&str>, body: &str) -> (u16, String) {
    let (url, bearer, body) = (url.to_owned(), bearer.map(str::to_owned), body.to_owned());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = agent.post(&url).header("Content-Type", "application/json");
        if let Some(bearer) = bearer {
            request = request.header("Authorization", &format!("Bearer {bearer}"));
        }
        let mut response = request.send(body).unwrap();
        (
            response.status().as_u16(),
            response.body_mut().read_to_string().unwrap(),
        )
    })
    .await
    .unwrap()
}

async fn rpc(endpoint: &Endpoint, bearer: &str, request: &Value) -> Value {
    let (status, body) = post(&endpoint.url, Some(bearer), &request.to_string()).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn worker(name: &str) -> WorkerId {
    WorkerId(name.to_owned())
}

#[tokio::test]
async fn no_request_is_served_without_a_bearer_minted_for_an_agent() {
    let endpoint = endpoint().await;
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    assert_eq!(post(&endpoint.url, None, &ping).await.0, 401);
    assert_eq!(post(&endpoint.url, Some("made-up"), &ping).await.0, 401);
    let bearer = endpoint.tokens.mint(&worker("w1"), &["done"]).unwrap();
    assert_eq!(bearer.len(), 64);
    assert_eq!(post(&endpoint.url, Some(&bearer), &ping).await.0, 200);
    endpoint.tokens.revoke(&worker("w1"));
    assert_eq!(
        post(&endpoint.url, Some(&bearer), &ping).await.0,
        401,
        "revoked when the Agent is over"
    );
    endpoint.task.abort();
}

#[tokio::test]
async fn both_eras_are_spoken_with_no_session_needed() {
    let endpoint = endpoint().await;
    let bearer = endpoint.tokens.mint(&worker("w1"), &["done"]).unwrap();

    // The 2026-07-28 era sends no initialize: the tools are listed at once.
    let listed = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    assert_eq!(listed["result"]["tools"][0]["name"], "done");
    assert_eq!(
        listed["result"]["tools"][0]["inputSchema"]["required"],
        json!(["outcome"])
    );

    // The earlier era opens with initialize and a notification.
    let opened = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
    )
    .await;
    assert_eq!(opened["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(opened["result"]["serverInfo"]["name"], "jidoka-outpost");
    let bare = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "initialize"}),
    )
    .await;
    assert_eq!(bare["result"]["protocolVersion"], "2025-11-25");
    let note = post(
        &endpoint.url,
        Some(&bearer),
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
    )
    .await;
    assert_eq!(note.0, 202);
    assert_eq!(
        rpc(
            &endpoint,
            &bearer,
            &json!({"jsonrpc": "2.0", "id": 4, "method": "ping"})
        )
        .await["result"],
        json!({})
    );
    endpoint.task.abort();
}

#[tokio::test]
async fn a_tool_call_is_recorded_as_an_event_of_the_agents_worker() {
    let endpoint = endpoint().await;
    let bearer = endpoint.tokens.mint(&worker("w1"), &["done"]).unwrap();
    let call = |outcome: Value| json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "done", "arguments": {"outcome": outcome}}});
    let done = rpc(&endpoint, &bearer, &call(json!("approved"))).await;
    assert_eq!(done["result"]["isError"], false);
    assert!(
        done["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Event 1")
    );
    let events = endpoint.store.events_after(0, 10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "agent_done");
    assert_eq!(
        serde_json::from_str::<Value>(&events[0].body).unwrap(),
        json!({"worker": "w1", "outcome": "approved"})
    );

    assert_eq!(
        rpc(&endpoint, &bearer, &call(json!(7))).await["error"]["code"],
        -32602,
        "an outcome is text"
    );
    assert_eq!(
        rpc(&endpoint, &bearer, &call(json!("x".repeat(257)))).await["error"]["code"],
        -32602,
        "an outcome that could fill a message is refused"
    );
    assert_eq!(
        rpc(&endpoint, &bearer, &call(json!("x".repeat(256)))).await["result"]["isError"],
        false
    );
    assert_eq!(endpoint.store.events_after(0, 10).unwrap().len(), 2);
    endpoint.task.abort();
}

#[tokio::test]
async fn a_worker_with_push_cannot_report_done_without_a_mirror() {
    let endpoint = endpoint().await;
    let bearer = endpoint
        .tokens
        .mint(&worker("w1"), &["done", "push"])
        .unwrap();
    let done = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "done", "arguments": {"outcome": "ready"}}}),
    )
    .await;
    assert_eq!(done["result"]["isError"], true, "{done}");
    assert!(
        !endpoint
            .store
            .events_after(0, 10)
            .unwrap()
            .iter()
            .any(|event| event.kind == "agent_done")
    );
    endpoint.task.abort();
}

#[tokio::test]
async fn an_agent_has_only_the_tools_of_its_role_and_errors_are_answered_as_json_rpc() {
    let endpoint = endpoint().await;
    let none = endpoint.tokens.mint(&worker("w2"), &[]).unwrap();
    let listed = rpc(
        &endpoint,
        &none,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    assert_eq!(listed["result"]["tools"], json!([]));
    let refused = rpc(
        &endpoint,
        &none,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "done", "arguments": {"outcome": "x"}}}),
    )
    .await;
    assert_eq!(refused["error"]["code"], -32602);
    assert_eq!(endpoint.store.events_after(0, 10).unwrap().len(), 0);

    assert_eq!(
        rpc(
            &endpoint,
            &none,
            &json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"})
        )
        .await["error"]["code"],
        -32601
    );
    assert_eq!(
        rpc(&endpoint, &none, &json!({"jsonrpc": "2.0", "id": 4})).await["error"]["code"],
        -32600
    );
    let (status, body) = post(&endpoint.url, Some(&none), "not json").await;
    assert_eq!(status, 200);
    assert!(body.contains("-32700"), "{body}");
    endpoint.task.abort();
}

struct Failing;
impl OutpostStore for Failing {
    fn record_commands(
        &self,
        _: &[jidoka_outpost_store::Known],
        _: u64,
    ) -> Result<(), jidoka_outpost_store::Error> {
        Ok(())
    }
    fn commands_cursor(&self) -> Result<u64, jidoka_outpost_store::Error> {
        Ok(0)
    }
    fn unapplied(&self) -> Result<Vec<jidoka_outpost_store::Known>, jidoka_outpost_store::Error> {
        Ok(vec![])
    }
    fn receive(
        &self,
        _: &jidoka_outpost_store::Claim,
        _: i64,
    ) -> Result<jidoka_outpost_store::Outcome, jidoka_outpost_store::Error> {
        Ok(jidoka_outpost_store::Outcome::Refused)
    }
    fn reconcile(
        &self,
        _: &[(u64, WorkerId)],
        _: i64,
    ) -> Result<std::collections::BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(std::collections::BTreeSet::default())
    }
    fn superseded_cursor(&self) -> Result<u64, jidoka_outpost_store::Error> {
        Ok(0)
    }
    fn seen(&self) -> Result<std::collections::BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(std::collections::BTreeSet::default())
    }
    fn record_exit(
        &self,
        _: &str,
        _: &WorkerId,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_outpost_store::Error> {
        Ok(false)
    }
    fn running(&self) -> Result<Vec<jidoka_outpost_store::Known>, jidoka_outpost_store::Error> {
        Ok(vec![])
    }
    fn exited(&self) -> Result<std::collections::BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(std::collections::BTreeSet::default())
    }
    fn agents(&self) -> Result<std::collections::BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(std::collections::BTreeSet::default())
    }
    fn record_event(&self, _: &str, _: &str, _: i64) -> Result<u64, jidoka_outpost_store::Error> {
        Err(jidoka_outpost_store::Error::Storage(
            "the disk is gone".to_owned(),
        ))
    }
    fn events_after(
        &self,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_outpost_store::Event>, jidoka_outpost_store::Error> {
        Ok(vec![])
    }
    fn done_events_after(
        &self,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_outpost_store::Event>, jidoka_outpost_store::Error> {
        Ok(vec![])
    }
}

#[tokio::test]
async fn a_failing_store_is_a_tool_error_and_not_a_lost_call() {
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(Arc::clone(&tokens), Arc::new(Failing), no_replies());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let bearer = tokens.mint(&worker("w1"), &["done"]).unwrap();
    let (_, body) = post(
        &url,
        Some(&bearer),
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "done", "arguments": {"outcome": "x"}}}).to_string(),
    )
    .await;
    let answered: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        answered["result"]["isError"], true,
        "the Agent is told, so it can say it again"
    );
    task.abort();
}

#[tokio::test]
async fn an_agent_that_may_ask_lists_the_tool_and_a_question_is_recorded_as_an_event() {
    let endpoint = endpoint().await;
    let bearer = endpoint
        .tokens
        .mint(&worker("w1"), &["done", "ask"])
        .unwrap();
    let listed = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    assert_eq!(listed["result"]["tools"][1]["name"], "ask");
    assert_eq!(
        listed["result"]["tools"][1]["inputSchema"]["required"],
        json!(["question"])
    );
    let ask = |question: Value| json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "ask", "arguments": {"question": question}}});
    let asked = rpc(&endpoint, &bearer, &ask(json!("Which database?"))).await;
    assert_eq!(asked["result"]["isError"], false);
    let events = endpoint.store.events_after(0, 10).unwrap();
    assert_eq!(events[0].kind, "agent_asked");
    assert_eq!(
        serde_json::from_str::<Value>(&events[0].body).unwrap(),
        json!({"worker": "w1", "question": "Which database?"})
    );
    // What is not a question, and one that could fill a message, is refused and records nothing.
    for bad in [
        json!(7),
        json!(""),
        json!("  "),
        json!("a\u{0}b"),
        json!("x".repeat(4097)),
    ] {
        assert_eq!(
            rpc(&endpoint, &bearer, &ask(bad)).await["error"]["code"],
            -32602
        );
    }
    assert_eq!(endpoint.store.events_after(0, 10).unwrap().len(), 1);
    assert_eq!(
        rpc(&endpoint, &bearer, &ask(json!("x".repeat(4096)))).await["result"]["isError"],
        false
    );

    // A Role that was not granted it has no such tool.
    let done_only = endpoint.tokens.mint(&worker("w2"), &["done"]).unwrap();
    assert_eq!(
        rpc(&endpoint, &done_only, &ask(json!("Why?"))).await["error"]["code"],
        -32602
    );
    endpoint.task.abort();
}

#[tokio::test]
async fn an_agent_reads_the_answers_after_the_last_it_read_and_a_failing_read_is_a_tool_error() {
    let endpoint = endpoint().await;
    let bearer = endpoint
        .tokens
        .mint(&worker("w1"), &["done", "inbox"])
        .unwrap();
    let listed = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    assert_eq!(listed["result"]["tools"][1]["name"], "inbox");
    let read = |arguments: Value| json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "inbox", "arguments": arguments}});
    let text = |answer: &Value| {
        serde_json::from_str::<Value>(answer["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let all = rpc(&endpoint, &bearer, &read(json!({}))).await;
    assert_eq!(all["result"]["isError"], false);
    assert_eq!(
        text(&all),
        json!({"replies": [{"id": 3, "body": "Postgres"}, {"id": 5, "body": "Yes"}], "next": 5})
    );
    let newer = rpc(&endpoint, &bearer, &read(json!({"after": 3}))).await;
    assert_eq!(
        text(&newer),
        json!({"replies": [{"id": 5, "body": "Yes"}], "next": 5})
    );
    let none = rpc(&endpoint, &bearer, &read(json!({"after": 5}))).await;
    assert_eq!(text(&none), json!({"replies": [], "next": 5}));
    for bad in [json!("x"), json!(-1), json!(1.5), json!(u64::MAX)] {
        assert_eq!(
            rpc(&endpoint, &bearer, &read(json!({"after": bad}))).await["error"]["code"],
            -32602
        );
    }
    // An Agent that was not granted it has no such tool.
    let done_only = endpoint.tokens.mint(&worker("w1"), &["done"]).unwrap();
    assert_eq!(
        rpc(&endpoint, &done_only, &read(json!({}))).await["error"]["code"],
        -32602
    );
    endpoint.task.abort();

    // A Factory that cannot be reached is a tool error that says to ask later, with the reason kept out of the Agent's sight.
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(Inbox(Err("the link is down".to_owned()))),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let bearer = tokens.mint(&worker("w1"), &["inbox"]).unwrap();
    let (_, body) = post(&url, Some(&bearer), &read(json!({})).to_string()).await;
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["result"]["isError"], true);
    assert!(!body.contains("link is down"), "{body}");
    task.abort();
}

/// A Factory that answers what the Coordinator asks as the test says.
struct Desk(Result<(), bool>);

impl Replies for Desk {
    fn read<'a>(&'a self, _: &'a WorkerId, after: u64) -> ReadFuture<'a> {
        Box::pin(async move {
            Ok(Read {
                replies: vec![],
                next: after,
            })
        })
    }

    fn requests<'a>(&'a self, _: &'a WorkerId, after: u64) -> jidoka_outpost_cli::mcp::Told<'a> {
        Box::pin(async move { Ok(json!({"requests": [], "next": after})) })
    }

    fn decide<'a>(
        &'a self,
        _: &'a WorkerId,
        request: u64,
        run: bool,
    ) -> jidoka_outpost_cli::mcp::Told<'a> {
        Box::pin(async move { Ok(json!({"decided": request, "run": run})) })
    }

    fn answer<'a>(
        &'a self,
        _: &'a WorkerId,
        request: u64,
        body: &'a str,
    ) -> jidoka_outpost_cli::mcp::Told<'a> {
        Box::pin(async move {
            match self.0 {
                Ok(()) => Ok(json!({"answered": request, "body": body})),
                Err(true) => Err(jidoka_outpost_cli::mcp::Trouble::Refused),
                Err(false) => Err(jidoka_outpost_cli::mcp::Trouble::Down(
                    "the link is down".to_owned(),
                )),
            }
        })
    }
}

async fn coordinator_endpoint(desk: Desk) -> (String, Arc<Tokens>, tokio::task::JoinHandle<()>) {
    let tokens = Arc::new(Tokens::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Arc::clone(&tokens),
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(desk),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, tokens, task)
}

async fn call_tool(url: &str, bearer: &str, name: &str, arguments: Value) -> (Value, String) {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    let (_, body) = post(url, Some(bearer), &request.to_string()).await;
    (serde_json::from_str(&body).unwrap(), body)
}

#[tokio::test]
async fn the_coordinators_tools_are_listed_and_check_what_they_are_given_before_the_factory_is_asked()
 {
    let (url, tokens, task) = coordinator_endpoint(Desk(Ok(()))).await;
    let bearer = tokens
        .mint(
            &worker("c1"),
            &["requests", "answer", "decide", "escalate", "notice"],
        )
        .unwrap();
    let (_, body) = post(
        &url,
        Some(&bearer),
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
    )
    .await;
    let listed: Value = serde_json::from_str(&body).unwrap();
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        ["requests", "answer", "decide", "escalate", "notice"]
    );

    let (answered, _) = call_tool(
        &url,
        &bearer,
        "answer",
        json!({"request": 4, "answer": "Postgres"}),
    )
    .await;
    assert_eq!(answered["result"]["isError"], false);
    let (decided, body) =
        call_tool(&url, &bearer, "decide", json!({"request": 4, "run": false})).await;
    assert_eq!(decided["result"]["isError"], false);
    assert!(body.contains("decided"), "{body}");
    let (read, _) = call_tool(&url, &bearer, "requests", json!({"after": 3})).await;
    assert!(
        read["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"next\":3")
    );
    assert_eq!(
        call_tool(&url, &bearer, "requests", json!({})).await.0["result"]["isError"],
        false
    );
    for (name, arguments) in [
        ("requests", json!({"after": "x"})),
        ("requests", json!({"after": -1})),
        ("answer", json!({"answer": "x"})),
        ("answer", json!({"request": 4})),
        ("answer", json!({"request": 4, "answer": "  "})),
        ("answer", json!({"request": 4, "answer": "a\u{0}b"})),
        ("answer", json!({"request": 4, "answer": "x".repeat(4097)})),
        ("answer", json!({"request": u64::MAX, "answer": "x"})),
        ("decide", json!({"request": 4})),
        ("decide", json!({"run": true})),
        ("decide", json!({"request": 4, "run": "yes"})),
        ("escalate", json!({"request": 4})),
        ("notice", json!({})),
    ] {
        assert_eq!(
            call_tool(&url, &bearer, name, arguments.clone()).await.0["error"]["code"],
            -32602,
            "{name} {arguments}"
        );
    }
    // The Factory has no Coordinator calls of its own here for these: it says it cannot, and the Agent is told to try later.
    let (escalated, body) = call_tool(
        &url,
        &bearer,
        "escalate",
        json!({"request": 4, "reason": "a person"}),
    )
    .await;
    assert_eq!(escalated["result"]["isError"], true);
    assert!(!body.contains("no Coordinator calls"), "{body}");
    let (noticed, _) = call_tool(&url, &bearer, "notice", json!({"text": "x"})).await;
    assert_eq!(noticed["result"]["isError"], true);
    task.abort();
}

#[tokio::test]
async fn a_refusal_of_the_factory_and_a_link_that_is_down_are_told_to_the_coordinator_differently()
{
    let (url, tokens, task) = coordinator_endpoint(Desk(Err(true))).await;
    let bearer = tokens.mint(&worker("c1"), &["answer"]).unwrap();
    let (refused, body) = call_tool(
        &url,
        &bearer,
        "answer",
        json!({"request": 4, "answer": "x"}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(body.contains("refused it"), "{body}");
    task.abort();

    let (url, tokens, task) = coordinator_endpoint(Desk(Err(false))).await;
    let bearer = tokens.mint(&worker("c1"), &["answer"]).unwrap();
    let (down, body) = call_tool(
        &url,
        &bearer,
        "answer",
        json!({"request": 4, "answer": "x"}),
    )
    .await;
    assert_eq!(down["result"]["isError"], true);
    assert!(body.contains("try again later"), "{body}");
    assert!(
        !body.contains("the link is down"),
        "the reason is kept out of the Agent's sight: {body}"
    );
    task.abort();
}

#[tokio::test]
async fn a_link_with_no_coordinator_calls_tells_the_coordinator_to_try_later() {
    let endpoint = endpoint().await;
    let bearer = endpoint
        .tokens
        .mint(
            &worker("w1"),
            &["requests", "answer", "decide", "escalate", "notice"],
        )
        .unwrap();
    for (name, arguments) in [
        ("requests", json!({})),
        ("answer", json!({"request": 1, "answer": "x"})),
        ("decide", json!({"request": 1, "run": true})),
        ("escalate", json!({"request": 1, "reason": "x"})),
        ("notice", json!({"text": "x"})),
    ] {
        let (answered, body) = call_tool(&endpoint.url, &bearer, name, arguments).await;
        assert_eq!(answered["result"]["isError"], true, "{name}");
        assert!(body.contains("try again later"), "{body}");
    }
    endpoint.task.abort();
}

#[tokio::test]
async fn read_only_grant_taints_ask_and_done_and_escalate_validates_structured_five_parts() {
    let endpoint = endpoint().await;
    let bearer = endpoint
        .tokens
        .mint(&worker("ro1"), &["done", "ask", "escalate", "push", "sync"])
        .unwrap();
    endpoint.tokens.mark_read_only(&bearer, None);

    // read_only revokes push and sync MCP tools.
    let push_denied = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 99, "method": "tools/call", "params": {"name": "push", "arguments": {}}}),
    )
    .await;
    assert_eq!(push_denied["error"]["code"], -32602);

    let asked = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "ask", "arguments": {"question": "Summary of issue"}}}),
    )
    .await;
    assert_eq!(asked["result"]["isError"], false);

    let without_worktree = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "done", "arguments": {"outcome": "dev", "head_sha": "a".repeat(40)}}}),
    )
    .await;
    assert_eq!(without_worktree["result"]["isError"], true);

    let done = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "done", "arguments": {"outcome": "dev"}}}),
    )
    .await;
    assert_eq!(done["result"]["isError"], false);

    let events = endpoint.store.events_after(0, 10).unwrap();
    let done_body: Value = serde_json::from_str(&events[1].body).unwrap();
    assert!(done_body.get("head_sha").is_none());
    assert!(done_body.get("pushed_head_sha").is_none());
    let ask_body: Value = serde_json::from_str(&events[0].body).unwrap();
    assert!(
        ask_body["question"]
            .as_str()
            .unwrap()
            .starts_with("[tainted: derived from untrusted Forge text]\n")
    );

    // Partial structured escalate is rejected even if reason is also passed.
    let partial = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "escalate", "arguments": {"request": 1, "requirement": "r", "reason": "fallback"}}}),
    )
    .await;
    assert_eq!(partial["error"]["code"], -32602);

    // Over-length structured escalate is rejected.
    let too_long = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "escalate", "arguments": {
            "request": 1,
            "requirement": "a".repeat(1000),
            "tradeoff": "b".repeat(1000),
            "smallest_alternative": "c".repeat(1000),
            "consequences": "d".repeat(1000),
            "recommendation": "e".repeat(1000),
        }}}),
    )
    .await;
    assert_eq!(too_long["error"]["code"], -32602);

    // Complete 5-part structured escalate passes parsing (fails at NoReplies link layer).
    let (ok_parse, body) = call_tool(
        &endpoint.url,
        &bearer,
        "escalate",
        json!({
            "request": 1,
            "requirement": "Keep API small",
            "tradeoff": "Add optional field",
            "smallest_alternative": "Reuse existing field",
            "consequences": "Accept: +1 field; Decline: extra round trip",
            "recommendation": "Accept for clarity"
        }),
    )
    .await;
    assert_eq!(ok_parse["result"]["isError"], true);
    assert!(body.contains("try again later"), "{body}");

    endpoint.task.abort();
}

#[tokio::test]
async fn mcp_done_validates_findings_and_post_merge_actions() {
    let endpoint = endpoint().await;
    let bearer = endpoint.tokens.mint(&worker("rev-1"), &["done"]).unwrap();

    // Invalid severity is refused with -32602.
    let bad_sev = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "done", "arguments": {
            "outcome": "changes_requested",
            "findings": [{"categories": ["security"], "severity": "critical", "location": "a.rs:1", "problem": "p", "fix": "f"}]
        }}}),
    )
    .await;
    assert_eq!(bad_sev["error"]["code"], -32602);

    // Blank why_only_human on post_merge_actions is refused with -32602.
    let bad_pm = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "done", "arguments": {
            "outcome": "approved",
            "post_merge_actions": [{"action": "rotate key", "why_only_human": "   "}]
        }}}),
    )
    .await;
    assert_eq!(bad_pm["error"]["code"], -32602);

    // Invalid answers / head_sha / non-string category / oversized payload rejected.
    let huge = "x".repeat(33 * 1024);
    for bad_args in [
        json!({"outcome": "approved", "head_sha": "  "}),
        json!({"outcome": "approved", "head_sha": "not-hex!"}),
        json!({"outcome": "approved", "head_sha": 42}),
        json!({"outcome": "approved", "findings": [{"categories": [123], "severity": "nit", "location": "a.rs:1", "problem": "p", "fix": "f"}]}),
        json!({"outcome": "approved", "findings": [{"categories": ["style"], "severity": "nit", "location": "a.rs:1", "problem": huge, "fix": "f"}]}),
        json!({"outcome": "approved", "answers": "bad"}),
        json!({"outcome": "approved", "answers": {"abc": "fixed"}}),
        json!({"outcome": "approved", "answers": {"1": "unknown"}}),
        json!({"outcome": "approved", "answers": {"1": {"disputed": "  "}}}),
        json!({"outcome": "approved", "answers": {"1": {"other": "x"}}}),
        json!({"outcome": "approved", "evidence": "not-an-array"}),
        json!({"outcome": "approved", "evidence": [123]}),
        json!({"outcome": "approved", "evidence": ["bad/id"]}),
    ] {
        let bad = rpc(
            &endpoint,
            &bearer,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "done", "arguments": bad_args}}),
        )
        .await;
        assert_eq!(bad["error"]["code"], -32602, "{bad}");
    }

    // Valid findings + answers + head_sha + base_head + post_merge_actions succeed and preserve wire fields.
    let ok = rpc(
        &endpoint,
        &bearer,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "done", "arguments": {
            "outcome": "approved",
            "head_sha": "abc1234",
            "base_head": "0123456",
            "findings": [{"categories": ["style"], "severity": "nit", "location": "a.rs:1", "problem": "p", "fix": "f"}],
            "answers": {"1": "fixed", "2": "still_present", "3": "withdrawn", "4": {"disputed": "valid reason"}, "5": {"out_of_scope": "separate issue"}},
            "post_merge_actions": [{"action": "rotate key", "why_only_human": "hardware HSM"}],
            "evidence": ["wrq-job-1"]
        }}}),
    )
    .await;
    assert!(ok.get("error").is_none(), "{ok}");
    let events = endpoint.store.events_after(0, 10).unwrap();
    let done_ev = events
        .iter()
        .find(|e| e.kind == "agent_done")
        .expect("agent_done event recorded");
    assert!(done_ev.body.contains("findings_json"));
    assert!(done_ev.body.contains("answers_json"));
    assert!(done_ev.body.contains("post_merge_actions_json"));
    assert!(done_ev.body.contains("abc1234"));
    assert!(done_ev.body.contains("0123456"));
    let wire_ev = jidoka_outpost_cli::events::to_wire(done_ev).unwrap();
    let wire_json = serde_json::to_string(&wire_ev).unwrap();
    assert!(wire_json.contains("findings_json"));
    assert!(wire_json.contains("answers_json"));
    assert!(wire_json.contains("post_merge_actions_json"));
    assert!(wire_json.contains("evidence_json"));
    assert!(wire_json.contains("abc1234"));
    endpoint.task.abort();
}
