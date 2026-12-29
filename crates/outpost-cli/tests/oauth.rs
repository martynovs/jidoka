//! End-to-end tests for the Outpost's local MCP OAuth server and Manager MCP tools
//! (`/.well-known/*`, `/oauth/register`, `/oauth/authorize`, `/oauth/poll`, `/oauth/token`,
//! and `/manager/mcp` wired through `OverLink` to Factory's `Service` and `managers`).

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "test assertions fail the test directly"
)]

use std::sync::Arc;

use base64::Engine as _;
use jidoka_auth::{Account, ProjectId};
use jidoka_factory_cli::service::Service;
use jidoka_factory_store::{Managers as _, Messages as _, People as _, Store as _};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_outpost_cli::oauth::{self, OverLink};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

fn pkce(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

struct HttpResp {
    status: u16,
    body: String,
    www_authenticate: Option<String>,
    cache_control: Option<String>,
}

async fn http_req(
    method: &'static str,
    url: String,
    auth: Option<String>,
    content_type: Option<&'static str>,
    body: Option<String>,
) -> HttpResp {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut req = ureq::http::Request::builder().method(method).uri(&url);
        if let Some(a) = &auth {
            req = req.header("authorization", a);
        }
        if let Some(ct) = content_type {
            req = req.header("content-type", ct);
        }
        let mut resp = agent
            .run(req.body(body.unwrap_or_default()).unwrap())
            .unwrap();
        let status = resp.status().as_u16();
        let www_authenticate = resp
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let cache_control = resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        HttpResp {
            status,
            body,
            www_authenticate,
            cache_control,
        }
    })
    .await
    .unwrap()
}

async fn register_client(base: &str, redirect_uri: &str) -> String {
    let resp = http_req(
        "POST",
        format!("{base}/oauth/register"),
        None,
        Some("application/json"),
        Some(json!({"redirect_uris": [redirect_uri], "client_name": "claude"}).to_string()),
    )
    .await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    serde_json::from_str::<Value>(&resp.body).unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn start_stack() -> (
    String,
    Arc<Sqlite>,
    jidoka_auth::UserId,
    tokio::task::JoinHandle<()>,
) {
    let store = Arc::new(Sqlite::memory().unwrap());
    let admins = vec![("github.com".to_owned(), "alice".to_owned())];
    let mut uid = None;
    store
        .change_directory(&admins, 1, "sign_in", &mut |dir| {
            let u = dir.forge_sign_in(
                &Account {
                    forge: "github.com".to_owned(),
                    id: "1".to_owned(),
                    username: "alice".to_owned(),
                },
                1,
            )?;
            dir.adopt(u, &ProjectId("jidoka".to_owned()))?;
            uid = Some(u);
            Ok(())
        })
        .unwrap();
    let user = uid.unwrap();
    let service = Service::new(Arc::clone(&store), "o1".to_owned()).with_admins(Arc::new(admins));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = oauth::router(&base, "https://fac.example", Arc::new(OverLink(service)));
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, router).await);
    });
    (base, store, user, task)
}

async fn mint_manager_bearer(
    base: &str,
    store: &Sqlite,
    user: jidoka_auth::UserId,
) -> (String, i64) {
    let redirect = "http://127.0.0.1:9999/cb";
    let client_id = register_client(base, redirect).await;
    let verifier = "verifier-secret-0123456789abcdef";
    let challenge = pkce(verifier);
    // Include special characters in state to verify URL percent-encoding on redirect.
    let auth_url = format!(
        "{base}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={redirect}&code_challenge={challenge}&code_challenge_method=S256&state=a%2Bb%26c%3Dd&scope=jidoka"
    );
    let resp = http_req("GET", auth_url, None, None, None).await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert!(resp.body.contains("https://fac.example/#managers?request="));
    assert!(resp.body.contains("rel='noopener noreferrer'"));
    let code = resp
        .body
        .split("/oauth/poll?code=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    let req_id = resp
        .body
        .split("request=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();

    let poll1 = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&poll1.body).unwrap()["status"],
        "pending"
    );

    // Premature /oauth/token while still pending returns authorization_pending and preserves the flow.
    let form = format!(
        "grant_type=authorization_code&client_id={client_id}&code={code}&code_verifier={verifier}&redirect_uri=http%3A%2F%2F127.0.0.1%3A9999%2Fcb"
    );
    let early = http_req(
        "POST",
        format!("{base}/oauth/token"),
        None,
        Some("application/x-www-form-urlencoded"),
        Some(form.clone()),
    )
    .await;
    assert_eq!(early.status, 400);
    assert_eq!(
        serde_json::from_str::<Value>(&early.body).unwrap()["error"],
        "authorization_pending"
    );

    let now = jidoka_factory_cli::clock::now_ms();
    assert!(store.answer_request(&req_id, Some(user), now).unwrap());

    let poll2 = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code}"),
        None,
        None,
        None,
    )
    .await;
    let polled: Value = serde_json::from_str(&poll2.body).unwrap();
    assert_eq!(polled["status"], "approved");
    let redirect_out = polled["redirect"].as_str().unwrap();
    assert!(
        redirect_out.contains("state=a%2Bb%26c%3Dd"),
        "expected percent-encoded state, got {redirect_out}"
    );

    // Second poll reuses cached token before exchange.
    let poll3 = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&poll3.body).unwrap()["status"],
        "approved"
    );

    let tok = http_req(
        "POST",
        format!("{base}/oauth/token"),
        None,
        Some("application/x-www-form-urlencoded"),
        Some(form),
    )
    .await;
    assert_eq!(tok.status, 200, "{}", tok.body);
    assert_eq!(tok.cache_control.as_deref(), Some("no-store"));
    let tok_json: Value = serde_json::from_str(&tok.body).unwrap();
    (
        format!("Bearer {}", tok_json["access_token"].as_str().unwrap()),
        now,
    )
}

#[tokio::test]
async fn manager_oauth_discovery_registration_and_error_paths() {
    let (base, _store, _, task) = start_stack().await;

    let pr = http_req(
        "GET",
        format!("{base}/.well-known/oauth-protected-resource"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(pr.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&pr.body).unwrap()["resource"],
        format!("{base}/manager/mcp")
    );

    let as_meta = http_req(
        "GET",
        format!("{base}/.well-known/oauth-authorization-server"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(as_meta.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&as_meta.body).unwrap()["token_endpoint"],
        format!("{base}/oauth/token")
    );

    // Unauthenticated probe (even with empty/non-JSON body) must return 401 + WWW-Authenticate.
    let unauth = http_req("POST", format!("{base}/manager/mcp"), None, None, None).await;
    assert_eq!(unauth.status, 401);
    assert!(
        unauth
            .www_authenticate
            .unwrap()
            .contains("oauth-protected-resource")
    );

    // Invalid JSON with a bearer token returns JSON-RPC -32700 parse error.
    let bad_json = http_req(
        "POST",
        format!("{base}/manager/mcp"),
        Some("Bearer tok".to_owned()),
        Some("application/json"),
        Some("{not-json".to_owned()),
    )
    .await;
    assert_eq!(bad_json.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&bad_json.body).unwrap()["error"]["code"],
        -32700
    );

    // Non-loopback plain HTTP, non-HTTP(S) schemes, userinfo bypasses, and fragment URIs are rejected by /oauth/register.
    for bad_uri in [
        "http://evil.example/cb",
        "javascript:alert(1)",
        "https://user@evil.example/cb",
        "https://:pass@evil.example/cb",
        "https://evil.example/cb#frag",
        "http://localhost:80@evil.example/cb",
        "http://127.0.0.1:@evil.example/cb",
        "http://127.0.0.1:9999/cb#frag",
        "not a url",
    ] {
        assert_eq!(
            http_req(
                "POST",
                format!("{base}/oauth/register"),
                None,
                Some("application/json"),
                Some(json!({"redirect_uris": [bad_uri]}).to_string())
            )
            .await
            .status,
            400,
            "expected {bad_uri} to be rejected"
        );
    }

    let cid = register_client(&base, "http://127.0.0.1:9999/cb").await;
    assert!(cid.starts_with("mgr_"));
    let https_cid = register_client(&base, "https://antigravity.google/oauth-callback").await;
    assert!(https_cid.starts_with("mgr_"));
    task.abort();
}

#[tokio::test]
async fn manager_oauth_advertises_and_falls_back_to_default_projects() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let admins = vec![("github.com".to_owned(), "alice".to_owned())];
    let service = Service::new(Arc::clone(&store), "o1".to_owned()).with_admins(Arc::new(admins));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = oauth::router_with_projects(
        &base,
        "https://fac.example",
        Arc::new(OverLink(service)),
        &[
            " project:jidoka ".to_owned(),
            "jidoka".to_owned(),
            "  ".to_owned(),
        ],
    );
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });

    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
    ] {
        let meta = http_req("GET", format!("{base}{path}"), None, None, None).await;
        assert_eq!(meta.status, 200);
        let meta_json: Value = serde_json::from_str(&meta.body).unwrap();
        assert_eq!(meta_json["scopes_supported"], json!(["jidoka"]));
    }

    let cid = register_client(&base, "https://antigravity.google/oauth-callback").await;
    // Omitted scope and generic OIDC/MCP scopes fall back to default_projects; explicit scope overrides.
    for (query, expected) in [
        ("", vec!["jidoka"]),
        ("&scope=openid%20mcp", vec!["jidoka"]),
        ("&scope=other", vec!["other"]),
    ] {
        let auth = http_req(
            "GET",
            format!(
                "{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&code_challenge=abc&code_challenge_method=S256{query}"
            ),
            None,
            None,
            None,
        )
        .await;
        assert_eq!(auth.status, 200);
        assert!(auth.body.contains("https://fac.example/#managers?request="));
        let req_id = auth
            .body
            .split("request=")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap()
            .to_owned();
        let stored = store.manager_request(&req_id).unwrap().unwrap();
        assert_eq!(stored.projects, expected);
    }
    task.abort();
}

#[tokio::test]
async fn manager_oauth_rejects_bad_authorize_denied_consent_and_bad_token() {
    let (base, store, _, task) = start_stack().await;
    let cid = register_client(&base, "http://127.0.0.1:9/cb").await;

    // Missing/bad response_type, client_id, unregistered redirect_uri, bad PKCE, empty scope.
    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=token&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=jidoka"), None, None, None).await.status, 400);
    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=code&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=jidoka"), None, None, None).await.status, 400);
    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id=unknown&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=jidoka"), None, None, None).await.status, 400);
    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=plain&scope=jidoka"), None, None, None).await.status, 400);
    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=openid"), None, None, None).await.status, 400);
    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=project:"), None, None, None).await.status, 400);

    // Denied consent removes pending code; subsequent poll returns gone.
    let auth = http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=jidoka"), None, None, None).await;
    assert_eq!(auth.status, 200);
    let code = auth
        .body
        .split("/oauth/poll?code=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    let req_id = auth
        .body
        .split("request=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    assert!(
        store
            .answer_request(&req_id, None, jidoka_factory_cli::clock::now_ms())
            .unwrap()
    );
    let denied = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&denied.body).unwrap()["status"],
        "denied"
    );
    let gone = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&gone.body).unwrap()["status"],
        "gone"
    );

    assert_eq!(
        http_req(
            "POST",
            format!("{base}/oauth/token"),
            None,
            Some("application/x-www-form-urlencoded"),
            Some("grant_type=client_credentials&code=x&code_verifier=y&redirect_uri=z".to_owned())
        )
        .await
        .status,
        400
    );
    assert_eq!(
        http_req(
            "POST",
            format!("{base}/oauth/token"),
            None,
            Some("application/x-www-form-urlencoded"),
            Some(
                "grant_type=authorization_code&code=missing&code_verifier=y&redirect_uri=z"
                    .to_owned()
            )
        )
        .await
        .status,
        400
    );

    task.abort();
}

#[tokio::test]
async fn manager_mcp_resolves_an_input_explicitly() {
    use jidoka_factory_store::{ForgeInputComment, Inbox, Merges, MessageId};
    let (base, store, user, task) = start_stack().await;
    store
        .change_directory(&[], 2, "register", &mut |directory| {
            directory.register_outpost(user, "o1")
        })
        .unwrap();
    let (bearer, now) = mint_manager_bearer(&base, &store, user).await;
    let (project, issue, source) = ("jidoka", "jidoka#16", "issue:1");
    let comment = ForgeInputComment {
        id: 42,
        revision: "initial".to_owned(),
    };
    store
        .deliver_forge_input(
            project,
            issue,
            source,
            &comment,
            &[],
            &[Inbox::Human],
            "Revisit the test",
            now,
            0,
        )
        .unwrap();
    let inbox = store
        .inbox(Some(project), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let message = inbox[0].0.0;
    let response = http_req(
        "POST",
        format!("{base}/manager/mcp"),
        Some(bearer),
        Some("application/json"),
        Some(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "manager_resolve_input", "arguments": {"message": message}},
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(response.status, 200);
    let response: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(response["result"]["isError"], false, "{response}");
    assert!(store.forge_input_resolved(issue, source, &comment).unwrap());
    assert!(
        store
            .events(0, 100)
            .unwrap()
            .iter()
            .any(|event| { event.kind == "manager_acted" && event.body.contains("resolve_input") })
    );
    task.abort();
}

#[tokio::test]
async fn manager_mcp_tools_read_reply_and_decide_with_audit_events() {
    let (base, store, user, task) = start_stack().await;
    let (bearer, now) = mint_manager_bearer(&base, &store, user).await;

    let ask_msg = store
        .send_handoff("jidoka", "Need clarification on #16", now)
        .unwrap();

    let call_mcp = |payload: Value, auth: String| {
        let url = format!("{base}/manager/mcp");
        async move {
            let resp = http_req(
                "POST",
                url,
                Some(auth),
                Some("application/json"),
                Some(payload.to_string()),
            )
            .await;
            (
                resp.status,
                serde_json::from_str::<Value>(&resp.body).unwrap_or(Value::Null),
                resp.www_authenticate,
            )
        }
    };

    assert_eq!(
        call_mcp(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            bearer.clone()
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call_mcp(
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
            bearer.clone()
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call_mcp(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            bearer.clone()
        )
        .await
        .0,
        202
    );
    let tools = call_mcp(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        bearer.clone(),
    )
    .await
    .1;
    assert!(
        tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| {
                tool["name"] == "manager_decide_guarded_handoff"
                    && tool["inputSchema"]["required"] == json!(["message", "headSha", "approve"])
            })
    );
    assert_eq!(
        call_mcp(
            json!({"jsonrpc": "2.0", "id": 4, "method": "unknown"}),
            bearer.clone()
        )
        .await
        .1["error"]["code"],
        -32601
    );

    let (_, inbox_res, _) = call_mcp(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "manager_inbox", "arguments": {"project": "jidoka", "open": true}}}), bearer.clone()).await;
    assert_eq!(inbox_res["result"]["isError"], false, "{inbox_res}");
    assert!(
        inbox_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Need clarification")
    );

    let (_, rep_res, _) = call_mcp(json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "manager_reply", "arguments": {"message": ask_msg.0, "body": "Proceed with PKCE"}}}), bearer.clone()).await;
    assert_eq!(rep_res["result"]["isError"], false, "{rep_res}");

    // Head-bound Handoff requires matching headSha from manager_reply.
    let head_msg = store
        .send_handoff_for_head("jidoka", "cafe1234", "Merge?", now)
        .unwrap();
    let (_, stale_rep, _) = call_mcp(json!({"jsonrpc": "2.0", "id": 61, "method": "tools/call", "params": {"name": "manager_reply", "arguments": {"message": head_msg.0, "body": "approve", "headSha": "wrong"}}}), bearer.clone()).await;
    assert_eq!(stale_rep["result"]["isError"], true, "{stale_rep}");
    let (_, ok_rep, _) = call_mcp(json!({"jsonrpc": "2.0", "id": 62, "method": "tools/call", "params": {"name": "manager_reply", "arguments": {"message": head_msg.0, "body": "approve", "headSha": "cafe1234"}}}), bearer.clone()).await;
    assert_eq!(ok_rep["result"]["isError"], false, "{ok_rep}");

    let (_, dec_res, _) = call_mcp(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "manager_decide", "arguments": {"message": ask_msg.0, "run": true}}}), bearer.clone()).await;
    assert_eq!(dec_res["result"]["isError"], true, "{dec_res}");

    let acted = store
        .events(0, 50)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "manager_acted")
        .count();
    assert!(acted >= 1, "expected >=1 manager_acted event, got {acted}");

    // Out-of-scope project, closed message, and missing message return isError cleanly.
    assert_eq!(call_mcp(json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "manager_inbox", "arguments": {"project": "other"}}}), bearer.clone()).await.1["result"]["isError"], true);
    assert_eq!(call_mcp(json!({"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "manager_reply", "arguments": {"message": ask_msg.0, "body": "closed"}}}), bearer.clone()).await.1["result"]["isError"], true);
    assert_eq!(call_mcp(json!({"jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": {"name": "manager_decide", "arguments": {"message": 999_999, "run": true}}}), bearer.clone()).await.1["result"]["isError"], true);

    for (name, args, expected) in [
        (
            "manager_resolve_input",
            json!({"message": ask_msg.0}),
            "out of scope or already answered",
        ),
        (
            "manager_decide_guarded_handoff",
            json!({"message": head_msg.0, "headSha": "cafe1234", "approve": true}),
            "Decision not recorded",
        ),
    ] {
        let (status, response, _) = call_mcp(
            json!({"jsonrpc": "2.0", "id": 23, "method": "tools/call", "params": {"name": name, "arguments": args}}),
            bearer.clone(),
        ).await;
        assert_eq!(status, 200);
        assert_eq!(response["result"]["isError"], true, "{response}");
        assert!(
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{response}"
        );
    }
    // Invalid/expired bearer token must return HTTP 401 with WWW-Authenticate: Bearer error="invalid_token".
    for (id, name, args) in [
        (9, "manager_inbox", json!({"project": "jidoka"})),
        (24, "manager_resolve_input", json!({"message": ask_msg.0})),
        (
            10,
            "manager_reply",
            json!({"message": ask_msg.0, "body": "dup"}),
        ),
        (
            12,
            "manager_decide",
            json!({"message": ask_msg.0, "run": false}),
        ),
        (
            21,
            "manager_decide_guarded_handoff",
            json!({"message": head_msg.0, "headSha": "cafe1234", "approve": false}),
        ),
    ] {
        let (status, _, www) = call_mcp(
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}),
            "Bearer bad-token".to_owned(),
        )
        .await;
        assert_eq!(status, 401);
        assert!(www.unwrap().contains("invalid_token"));
    }

    // Out-of-range after cursor (> i64::MAX) is refused cleanly.
    assert_eq!(call_mcp(json!({"jsonrpc": "2.0", "id": 19, "method": "tools/call", "params": {"name": "manager_inbox", "arguments": {"project": "jidoka", "after": u64::MAX}}}), bearer.clone()).await.1["result"]["isError"], true);

    for (id, name, args) in [
        (13, "manager_inbox", json!({})),
        (14, "manager_reply", json!({})),
        (15, "manager_reply", json!({"message": 1, "body": "  "})),
        (16, "manager_decide", json!({})),
        (17, "manager_decide", json!({"message": 1})),
        (18, "nope", json!({})),
        (25, "manager_resolve_input", json!({"message": u64::MAX})),
        (
            26,
            "manager_decide_guarded_handoff",
            json!({"message": 0, "headSha": "cafe1234", "approve": true}),
        ),
        (
            27,
            "manager_decide_guarded_handoff",
            json!({"message": head_msg.0, "headSha": "  ", "approve": true}),
        ),
        (
            22,
            "manager_decide_guarded_handoff",
            json!({"message": head_msg.0, "headSha": "cafe1234"}),
        ),
    ] {
        assert_eq!(call_mcp(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}), bearer.clone()).await.1["error"]["code"], -32602);
    }

    task.abort();
}

#[tokio::test]
async fn manager_decide_via_escalated_inbox_message_and_oauth_pkce_checks() {
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Event, Inbox, Issue, MessageId, WorkerId};

    let (base, store, user, task) = start_stack().await;
    let (bearer, now) = mint_manager_bearer(&base, &store, user).await;

    store
        .adopt_issue(
            &Issue {
                project: "jidoka".to_owned(),
                number: 16,
                title: "t".to_owned(),
            },
            "triage",
            WorkerId("triage-jidoka-16".to_owned()),
            1,
        )
        .unwrap();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store
        .touch_outpost("o1", now, jidoka_factory_cli::silence::LINK)
        .unwrap();
    store
        .set_pipeline(
            &jidoka_factory_store::project_scope("jidoka"),
            "ui",
            Some(&jidoka_factory_cli::pipelines::parse("[[steps]]\nname = \"write\"\nrole = \"writer\"\nroutes = { written = \"look\" }\n\n[[steps]]\nname = \"look\"\nrole = \"ui_reviewer\"\noptional = true\nends = [\"approved\", \"not_run\"]\n").unwrap()),
        )
        .unwrap();
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    store
        .change_directory(&[], now, "register", &mut |directory| {
            directory.register_outpost(user, "o1")
        })
        .unwrap();
    let claim_worker = |role: &str| {
        let start = store
            .commands_after(0, 20)
            .unwrap()
            .into_iter()
            .rfind(|command| command.key.role == role)
            .unwrap();
        assert!(
            store
                .claim("o1", start.id, now)
                .unwrap()
                .unwrap()
                .claim
                .granted
        );
        start.worker.0
    };
    let triage = claim_worker("triage");
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: now,
                kind: "agent_done".to_owned(),
                body: json!({"worker": triage, "outcome": "ui"}).to_string(),
            }],
        )
        .unwrap();
    let _ = driver.pass();
    let writer = claim_worker("writer");
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 2,
                at: now + 1,
                kind: "agent_done".to_owned(),
                body: json!({"worker": writer, "outcome": "written"}).to_string(),
            }],
        )
        .unwrap();
    let _ = driver.pass();
    let step_req = store
        .inbox(Some("jidoka"), &Inbox::Coordinator, true, MessageId(0), 10)
        .unwrap()[0]
        .0;
    let _ = store
        .escalate(step_req, "Need human decision", now + 2)
        .unwrap();

    // Read the escalated message from manager_inbox and pass its Escalation ID to manager_decide.
    let inbox_resp = http_req(
        "POST",
        format!("{base}/manager/mcp"),
        Some(bearer.clone()),
        Some("application/json"),
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "manager_inbox", "arguments": {"project": "jidoka", "open": true}}}).to_string()),
    )
    .await;
    let inbox_body: Value = serde_json::from_str(&inbox_resp.body).unwrap();
    let msgs: Vec<Value> =
        serde_json::from_str(inbox_body["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let escalation_id = msgs[0]["id"].as_u64().unwrap();
    assert_ne!(escalation_id, step_req.0);

    let dec_ok = http_req(
        "POST",
        format!("{base}/manager/mcp"),
        Some(bearer),
        Some("application/json"),
        Some(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "manager_decide", "arguments": {"message": escalation_id, "run": true}}}).to_string()),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&dec_ok.body).unwrap()["result"]["isError"],
        false,
        "{}",
        dec_ok.body
    );

    let cid = register_client(&base, "http://127.0.0.1:9/cb").await;

    // Wrong PKCE verifier -> 400; overlong project -> 502.
    let auth2 = http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge={}&code_challenge_method=S256&scope=jidoka", pkce("good-verifier")), None, None, None).await;
    let code2 = auth2
        .body
        .split("/oauth/poll?code=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    let req2 = auth2
        .body
        .split("request=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    assert!(store.answer_request(&req2, Some(user), now + 3).unwrap());
    let _ = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code2}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(http_req("POST", format!("{base}/oauth/token"), None, Some("application/x-www-form-urlencoded"), Some(format!("grant_type=authorization_code&client_id={cid}&code={code2}&code_verifier=wrong-verifier&redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fcb"))).await.status, 400);

    assert_eq!(http_req("GET", format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope={}", "a".repeat(80)), None, None, None).await.status, 502);

    // Ended request before poll -> OverLink::take returns Gone and poll_consent cleans up.
    let auth3 = http_req(
        "GET",
        format!("{base}/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http://127.0.0.1:9/cb&code_challenge=abc&code_challenge_method=S256&scope=jidoka"),
        None,
        None,
        None,
    )
    .await;
    let code3 = auth3
        .body
        .split("/oauth/poll?code=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    let req3 = auth3
        .body
        .split("request=")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap()
        .to_owned();
    assert!(store.answer_request(&req3, Some(user), now + 4).unwrap());
    assert!(store.end_request(&req3).unwrap());
    let gone = http_req(
        "GET",
        format!("{base}/oauth/poll?code={code3}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&gone.body).unwrap()["status"],
        "gone"
    );

    task.abort();
}

#[tokio::test]
async fn manager_mcp_surfaces_link_errors_cleanly() {
    use jidoka_protocol::client::{ByteStream, Transport, TransportError, jidoka_link::Client};

    struct Offline;
    impl Transport for Offline {
        fn send(
            &self,
            _: axum::http::Request<axum::body::Bytes>,
        ) -> impl Future<Output = Result<axum::http::Response<ByteStream>, TransportError>>
        {
            std::future::ready(Err(TransportError::new("private transport details")))
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let link = OverLink(Client::new(Offline, "https://fac.example"));
    let app = oauth::router(&base, "https://fac.example", Arc::new(link));
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });

    for (name, args) in [
        ("manager_inbox", json!({"project": "jidoka"})),
        ("manager_resolve_input", json!({"message": 42})),
        (
            "manager_decide_guarded_handoff",
            json!({"message": 42, "headSha": "cafe1234", "approve": true}),
        ),
    ] {
        let resp = http_req(
            "POST",
            format!("{base}/manager/mcp"),
            Some("Bearer tok".to_owned()),
            Some("application/json"),
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string()),
        ).await;
        assert_eq!(resp.status, 200);
        let body: Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["result"]["isError"], true);
        assert_eq!(
            body["result"]["content"][0]["text"],
            "Factory unreachable; try again later"
        );
    }
    task.abort();
}

#[tokio::test]
async fn manager_mcp_reports_the_guarded_decision_accepted_for_the_requested_head() {
    use jidoka_outpost_cli::oauth::{ManagerErr, ManagerLink, TokenWait};
    use jidoka_protocol::types as wire;
    use std::future::Future;
    use std::pin::Pin;

    struct Decisions;
    impl ManagerLink for Decisions {
        fn ask(
            &self,
            _: Vec<String>,
            _: u32,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
            Box::pin(async { Err("down".to_owned()) })
        }
        fn take(
            &self,
            _: &str,
        ) -> Pin<Box<dyn Future<Output = Result<TokenWait, String>> + Send + '_>> {
            Box::pin(async { Err("down".to_owned()) })
        }
        fn inbox(
            &self,
            _: &str,
            _: &str,
            _: u64,
            _: bool,
        ) -> Pin<
            Box<
                dyn Future<Output = Result<Vec<wire::ManagerInboxMessage>, ManagerErr>> + Send + '_,
            >,
        > {
            Box::pin(async { Err(ManagerErr::Link("offline".to_owned())) })
        }
        fn reply(
            &self,
            _: &str,
            _: u64,
            _: Option<&str>,
            _: &str,
        ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>>
        {
            Box::pin(async { Err(ManagerErr::Link("offline".to_owned())) })
        }
        fn resolve_input(
            &self,
            _: &str,
            _: u64,
        ) -> Pin<Box<dyn Future<Output = Result<(), ManagerErr>> + Send + '_>> {
            Box::pin(async { Err(ManagerErr::Link("offline".to_owned())) })
        }
        fn decide_guarded_handoff(
            &self,
            token: &str,
            message: u64,
            head_sha: &str,
            approve: bool,
        ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>>
        {
            assert_eq!(token, "tok");
            assert_eq!(head_sha, "cafe1234");
            assert_eq!(message, if approve { 41 } else { 42 });
            Box::pin(async {
                Ok(wire::RequestAnswered {
                    closed: vec![],
                    delivered: None,
                })
            })
        }
        fn decide(
            &self,
            _: &str,
            _: u64,
            _: bool,
        ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>>
        {
            Box::pin(async { Err(ManagerErr::Link("offline".to_owned())) })
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = oauth::router(&base, "https://fac.example", Arc::new(Decisions));
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });

    for (message, approve, expected) in [
        (41, true, "Guarded-path changes approved"),
        (42, false, "Guarded-path changes declined"),
    ] {
        let resp = http_req(
            "POST",
            format!("{base}/manager/mcp"),
            Some("Bearer tok".to_owned()),
            Some("application/json"),
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "manager_decide_guarded_handoff", "arguments": {"message": message, "headSha": "cafe1234", "approve": approve}}}).to_string()),
        ).await;
        assert_eq!(resp.status, 200);
        let body: Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["result"]["isError"], false);
        assert_eq!(body["result"]["content"][0]["text"], expected);
    }
    task.abort();
}
