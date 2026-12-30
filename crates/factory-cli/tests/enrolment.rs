//! End-to-end tests for one-time Outpost enrolment codes, `readReplies` ownership enforcement, and admin re-registration.

#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::StatusCode;
use jidoka_auth::{Account, UserId};
use jidoka_factory_cli::enrolment::{RateLimiter, generate_code, parse_and_hash};
use jidoka_factory_cli::outposts::Outposts;
use jidoka_factory_cli::service::Service;
use jidoka_factory_cli::ui::{CallerFuture, Callers, Ui};
use jidoka_factory_store::{
    CancelEnrolment, CommandId, Dynamic, Enrolments, Event, Fleet as _, Key, People, Store,
    WorkerId, ct_eq_32, stream_key,
};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{Api as _, enrol, read_held, read_replies};
use jidoka_protocol::types as wire;

struct FixedCaller(Option<UserId>);

impl Callers for FixedCaller {
    fn user<'a>(&'a self, _: &'a http::request::Parts) -> CallerFuture<'a> {
        let user = self.0;
        Box::pin(async move { user })
    }
}

fn admins() -> Arc<Vec<(String, String)>> {
    Arc::new(vec![("github".to_owned(), "alice".to_owned())])
}

fn seed_users(store: &Dynamic) -> (UserId, UserId) {
    let admins = admins();
    store
        .change_directory(&admins, 1, "sign in alice and bob", &mut |dir| {
            let alice = dir.forge_sign_in(
                &Account {
                    forge: "github".to_owned(),
                    id: "1".to_owned(),
                    username: "alice".to_owned(),
                },
                1,
            )?;
            dir.invite(alice, "github", "bob", 10_000)?;
            let _ = dir.forge_sign_in(
                &Account {
                    forge: "github".to_owned(),
                    id: "2".to_owned(),
                    username: "bob".to_owned(),
                },
                2,
            )?;
            Ok(())
        })
        .unwrap();
    let dir = store.directory(&admins).unwrap();
    let alice = dir
        .users()
        .iter()
        .find(|u| u.account.username == "alice")
        .unwrap()
        .id;
    let bob = dir
        .users()
        .iter()
        .find(|u| u.account.username == "bob")
        .unwrap()
        .id;
    (alice, bob)
}

async fn call_ui(
    store: &Arc<Dynamic>,
    caller: Option<UserId>,
    method: &str,
    path: &str,
) -> (StatusCode, serde_json::Value) {
    let router = Ui::new(Arc::clone(store), BTreeSet::new())
        .with_enrolment_ttl(60_000)
        .signed_in_by(Arc::new(FixedCaller(caller)), (*admins()).clone())
        .router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}{path}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        drop(axum::serve(listener, router).await);
    });
    let method = method.to_owned();
    let (code, body) = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut resp = match method.as_str() {
            "GET" => agent.get(&url).call().unwrap(),
            "POST" => agent.post(&url).send_empty().unwrap(),
            _ => agent.delete(&url).call().unwrap(),
        };
        let status = resp.status().as_u16();
        let body: serde_json::Value = resp
            .body_mut()
            .read_json()
            .unwrap_or(serde_json::Value::Null);
        (status, body)
    })
    .await
    .unwrap();
    task.abort();
    (StatusCode::from_u16(code).unwrap(), body)
}

async fn enrol_reason(svc: &Service<Dynamic>, code: String) -> wire::EnrolRefusal {
    let err = svc
        .enrol(enrol::Request {
            body: wire::EnrolRequest { code },
        })
        .await
        .unwrap_err();
    match err {
        LinkError::Refused(enrol::Refusal::Status409(wire::Anon4 { reason })) => Some(reason),
        _ => None,
    }
    .unwrap()
}

async fn assert_enrolment_refusals(service: &Service<Dynamic>, store: &Dynamic, cancelled: String) {
    service
        .read_held(read_held::Request { done: None })
        .await
        .unwrap_err();
    let secret_garbage = "not-a-valid-enrol-secret-12345";
    assert_eq!(
        enrol_reason(service, secret_garbage.to_owned()).await,
        wire::EnrolRefusal::Invalid
    );
    assert!(
        store
            .events(0, 100)
            .unwrap()
            .iter()
            .all(|ev| !ev.body.contains(secret_garbage))
    );
    assert_eq!(
        enrol_reason(service, cancelled).await,
        wire::EnrolRefusal::Cancelled
    );
    let (_, unknown, _) = generate_code().unwrap();
    assert_eq!(
        enrol_reason(service, unknown).await,
        wire::EnrolRefusal::Invalid
    );
}

// r[verify adr-0019]
#[tokio::test]
async fn enrolment_ui_and_redemption_lifecycle() {
    let store = Arc::new(Dynamic::new(Sqlite::memory().unwrap()));
    let (alice, bob) = seed_users(&store);

    // Unauthenticated create is refused.
    let (status, _) = call_ui(&store, None, "POST", "/api/outpost-enrolments").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Bob creates a code and lists it without secret/hash.
    let (status, created) = call_ui(&store, Some(bob), "POST", "/api/outpost-enrolments").await;
    assert_eq!(status, StatusCode::CREATED);
    let bob_id = created["id"].as_str().unwrap().to_owned();
    let bob_code = created["code"].as_str().unwrap().to_owned();
    assert!(bob_code.starts_with("jdk_enrol_"), "{bob_code}");

    let (status, list_bob) = call_ui(&store, Some(bob), "GET", "/api/outpost-enrolments").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_bob["enrolments"].as_array().unwrap().len(), 1);
    assert!(list_bob.get("refusedLastHour").is_none() || list_bob["refusedLastHour"].is_null());
    assert!(!list_bob.to_string().contains(&bob_code));

    // Alice creates a second code; Bob cannot cancel Alice's code; Alice cancels it cleanly.
    let (status, alice_created) =
        call_ui(&store, Some(alice), "POST", "/api/outpost-enrolments").await;
    assert_eq!(status, StatusCode::CREATED);
    let alice_id = alice_created["id"].as_str().unwrap().to_owned();
    let alice_code = alice_created["code"].as_str().unwrap().to_owned();
    let path = format!("/api/outpost-enrolments/{alice_id}");
    assert_eq!(
        call_ui(&store, Some(bob), "DELETE", &path).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call_ui(&store, Some(alice), "DELETE", &path).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call_ui(&store, Some(alice), "DELETE", &path).await.0,
        StatusCode::NOT_FOUND
    );

    // Unregistered Outpost A cannot call normal RPCs; invalid/cancelled/unknown codes are refused.
    let registered = Outposts::fixed([]);
    let limiter = Arc::new(RateLimiter::new(20, 60_000));
    let out_a = "a".repeat(64);
    let svc_a = Service::new(Arc::clone(&store), out_a.clone())
        .with_admins(admins())
        .with_enrolment(registered.clone(), Arc::clone(&limiter));
    assert_enrolment_refusals(&svc_a, &store, alice_code).await;

    // Valid Bob code enrols Outpost A and admits it immediately on the same service.
    let answer = svc_a
        .enrol(enrol::Request {
            body: wire::EnrolRequest {
                code: bob_code.clone(),
            },
        })
        .await
        .unwrap();
    assert_eq!(answer.outpost, out_a);
    assert!(registered.contains(&out_a));
    assert_eq!(
        svc_a
            .read_held(read_held::Request { done: None })
            .await
            .unwrap()
            .held
            .0,
        0
    );

    // Reusing spent code is refused; already-registered peer cannot steal a new code.
    let svc_b = Service::new(Arc::clone(&store), "b".repeat(64))
        .with_admins(admins())
        .with_enrolment(registered.clone(), Arc::clone(&limiter));
    assert_eq!(
        enrol_reason(&svc_b, bob_code).await,
        wire::EnrolRefusal::Spent
    );

    let (_, second_created) = call_ui(&store, Some(alice), "POST", "/api/outpost-enrolments").await;
    let second_code = second_created["code"].as_str().unwrap().to_owned();
    assert_eq!(
        enrol_reason(&svc_a, second_code.clone()).await,
        wire::EnrolRefusal::AlreadyRegistered
    );
    svc_b
        .enrol(enrol::Request {
            body: wire::EnrolRequest { code: second_code },
        })
        .await
        .unwrap();
    let (status, list_admin) = call_ui(&store, Some(alice), "GET", "/api/outpost-enrolments").await;
    assert_eq!(status, StatusCode::OK);
    assert!(list_admin["refusedLastHour"].as_u64().unwrap() >= 4);
    assert_eq!(
        store.cancel_enrolment(&bob_id, bob, false, 1000).unwrap(),
        CancelEnrolment::NotFound
    );
}

#[tokio::test]
async fn enrolment_rate_limit_expiry_and_helpers() {
    let store = Arc::new(Dynamic::new(Sqlite::memory().unwrap()));
    let (alice, _) = seed_users(&store);

    // Sliding window evicts old attempts once past window_ms.
    let window = RateLimiter::new(1, 100);
    assert!(window.allow(10));
    assert!(!window.allow(50));
    assert!(window.allow(120));

    // Expired code rejected via Service::enrol (covers wire Expired) and swept via list_enrolments.
    let (exp_id, exp_code, exp_hash) = generate_code().unwrap();
    store
        .create_enrolment(&exp_id, alice, &exp_hash, 1, 2)
        .unwrap();
    let registered = Outposts::fixed([]);
    let svc_exp = Service::new(Arc::clone(&store), "d".repeat(64))
        .with_admins(admins())
        .with_enrolment(registered.clone(), Arc::new(RateLimiter::new(10, 60_000)));
    assert_eq!(
        enrol_reason(&svc_exp, exp_code.clone()).await,
        wire::EnrolRefusal::Expired
    );
    let (stale_id, _, stale_hash) = generate_code().unwrap();
    store
        .create_enrolment(&stale_id, alice, &stale_hash, 100, 200)
        .unwrap();
    assert_eq!(store.list_enrolments(None, 300).unwrap(), []);
    assert!(
        store
            .events(0, 200)
            .unwrap()
            .iter()
            .any(|ev| ev.kind == "enrolment_expired" && ev.body.contains(&stale_id))
    );

    let tight = Arc::new(RateLimiter::new(1, 60_000));
    let svc_c = Service::new(Arc::clone(&store), "c".repeat(64))
        .with_admins(admins())
        .with_enrolment(registered, tight);
    assert_eq!(
        enrol_reason(&svc_c, "bad".to_owned()).await,
        wire::EnrolRefusal::Invalid
    );
    assert_eq!(
        enrol_reason(&svc_c, "bad".to_owned()).await,
        wire::EnrolRefusal::RateLimited
    );

    assert!(parse_and_hash(&exp_code).is_some());
    assert!(parse_and_hash("jdk_enrol_short").is_none());
    assert!(!ct_eq_32(&[0u8; 4], &exp_hash));
    assert_eq!(stream_key("o1", 0), "o1");
    assert_eq!(stream_key("o1", 2), "o1#2");
}

#[tokio::test]
async fn read_replies_enforces_outpost_ownership_and_reregister_resets_stream() {
    let store = Arc::new(Dynamic::new(Sqlite::memory().unwrap()));
    let (alice, bob) = seed_users(&store);
    let out_a = "a".repeat(64);
    let out_b = "b".repeat(64);
    store
        .change_directory(&admins(), 10, "register a", &mut |dir| {
            dir.register_outpost(alice, &out_a)?;
            dir.register_outpost(bob, &out_b)
        })
        .unwrap();

    // Place a Worker bound to Outpost A and post an Inbox reply for it.
    let key = Key {
        issue: "p/1".to_owned(),
        role: "developer".to_owned(),
    };
    let worker = WorkerId("w-p-1".to_owned());
    store.set_hosts(&out_a, &[("h1".to_owned(), 2)]).unwrap();
    store.place(&key, worker.clone(), 10).unwrap();
    store.bind(&worker, &out_a, "h1").unwrap();
    let _ = store.claim(&out_a, CommandId(1), 11).unwrap();

    // Outpost A can read its Worker's replies; Outpost B gets 404.
    let svc_a = Service::new(Arc::clone(&store), out_a.clone());
    let svc_b = Service::new(Arc::clone(&store), out_b.clone());
    let page = svc_a
        .read_replies(read_replies::Request {
            id: worker.0.clone(),
            after: Some("0".to_owned()),
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(page.next.0, 0);
    let err = svc_b
        .read_replies(read_replies::Request {
            id: worker.0,
            after: Some("0".to_owned()),
            limit: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        LinkError::Refused(read_replies::Refusal::Status404)
    ));

    // Outpost A reports 2 Events; non-admin cannot reregister; unknown outpost returns 404.
    let ev = |seq, at, kind: &str| Event {
        seq,
        at,
        kind: kind.to_owned(),
        body: "{}".to_owned(),
    };
    store
        .accept_events(&out_a, &[ev(1, 20, "k"), ev(2, 21, "k")])
        .unwrap();
    assert_eq!(store.held(&out_a).unwrap(), 2);

    let rereg = format!("/api/outposts/{out_a}/reregister");
    assert_eq!(
        call_ui(&store, Some(bob), "POST", &rereg).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call_ui(
            &store,
            Some(alice),
            "POST",
            &format!("/api/outposts/{}/reregister", "f".repeat(64))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // Admin re-registers Outpost A -> held resets to 0 and fresh seq 1 is accepted.
    assert_eq!(
        call_ui(&store, Some(alice), "POST", &rereg).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(store.held(&out_a).unwrap(), 0);
    store.accept_events(&out_a, &[ev(1, 30, "fresh")]).unwrap();
    assert_eq!(store.held(&out_a).unwrap(), 1);
    let fresh = store.outpost_events(&out_a, 0, 10).unwrap();
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].kind, "fresh");
}
