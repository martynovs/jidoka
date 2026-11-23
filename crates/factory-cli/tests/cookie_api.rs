//! The cookie of the UI API: a request is from the User of the sign-in its cookie names while that is alive, and a request that may change
//! something and says it comes from another site is refused.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Account, Method, ProjectId, UserId};
use jidoka_factory_cli::clock::now_ms;
use jidoka_factory_cli::cookie::{CookieCallers, LIFETIME, id_of};
use jidoka_factory_cli::ui::Ui;
use jidoka_factory_store::{People, SignIns};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::{Value, json};

const ROOT: UserId = UserId(1);
const BOB: UserId = UserId(2);
const ORIGIN: &str = "https://factory.example";

struct Served {
    base: String,
    store: Arc<Sqlite>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

/// `root`, a Factory admin, and `bob`, who adopted `widgets`; served with the cookie as the way a request names its User.
async fn serve(origin: Option<&str>) -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    store
        .change_directory(&admins(), 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", 1_000)?;
            let bob = directory.forge_sign_in(&account("2", "bob"), 2)?;
            directory.register_passkey(bob, b"bobs")?;
            directory.adopt(bob, &ProjectId("widgets".to_owned()))
        })
        .unwrap();
    let mut ui = Ui::new(Arc::clone(&store), BTreeSet::new())
        .signed_in_by(Arc::new(CookieCallers::new(Arc::clone(&store))), admins());
    if let Some(origin) = origin {
        ui = ui.at_origin(origin);
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Served { base, store }
}

async fn call(
    served: &Served,
    method: &'static str,
    path: &str,
    headers: Vec<(String, String)>,
) -> u16 {
    let url = format!("{}{path}", served.base);
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method(method).uri(&url);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let body = if method == "POST" {
            request = request.header("content-type", "application/json");
            json!({"body": "yes"}).to_string()
        } else {
            String::new()
        };
        let mut response = agent.run(request.body(body).unwrap()).unwrap();
        let _: Value = response.body_mut().read_json().unwrap_or(Value::Null);
        response.status().as_u16()
    })
    .await
    .unwrap()
}

fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// A GET of the Failures of `widgets` with these `Cookie` headers.
async fn failures(served: &Served, cookies: &[&str]) -> u16 {
    let pairs: Vec<(&str, &str)> = cookies.iter().map(|text| ("cookie", *text)).collect();
    call(served, "GET", FAILURES, headers(&pairs)).await
}

/// A POST of a reply to a Message that is not there, with Bob's cookie and these other headers.
async fn reply(served: &Served, extra: &[(&str, &str)]) -> u16 {
    let own = cookie("bobs-cookie");
    let mut pairs = vec![("cookie", own.as_str())];
    pairs.extend_from_slice(extra);
    call(served, "POST", "/api/messages/1/reply", headers(&pairs)).await
}

fn cookie(value: &str) -> String {
    format!("__Host-signin={value}")
}

fn sign_in(served: &Served, value: &str, user: UserId, at: i64) {
    served
        .store
        .sign_in(&id_of(value), user, Method::Passkey, at)
        .unwrap();
}

const FAILURES: &str = "/api/projects/widgets/failures";

#[tokio::test]
async fn a_request_is_from_the_user_of_the_sign_in_its_cookie_names() {
    let served = serve(None).await;
    sign_in(&served, "bobs-cookie", BOB, now_ms());
    let own = cookie("bobs-cookie");
    assert_eq!(failures(&served, &[&own]).await, 200);
    // Among other cookies, and in any of several headers.
    assert_eq!(failures(&served, &[&format!("a=b; {own}; c=d")]).await, 200);
    assert_eq!(failures(&served, &["a=b", &own]).await, 200);
    // No cookie, another value, an empty one, and cookies of nearly the same name name no one.
    assert_eq!(failures(&served, &[]).await, 401);
    assert_eq!(failures(&served, &[&cookie("someone-elses")]).await, 401);
    assert_eq!(failures(&served, &["__Host-signin="]).await, 401);
    assert_eq!(
        failures(&served, &["x__Host-signin=bobs-cookie"]).await,
        401
    );
    assert_eq!(
        failures(&served, &["__Host-signin-attempt=bobs-cookie"]).await,
        401
    );
    assert_eq!(failures(&served, &["garbage"]).await, 401);
}

#[tokio::test]
async fn a_sign_in_that_is_used_goes_on_and_one_that_is_not_alive_ends_and_is_removed() {
    let served = serve(None).await;
    let now = now_ms();
    sign_in(&served, "fresh", BOB, now - 1_000);
    assert_eq!(failures(&served, &[&cookie("fresh")]).await, 200);
    let used = served.store.sign_ins_of(BOB).unwrap();
    assert!(
        used[0].1.last_seen > now - 1_000,
        "a request uses the sign-in"
    );

    // Made too long ago, and unused for too long: gone for good.
    sign_in(&served, "too-old", BOB, now - LIFETIME.absolute - 1);
    sign_in(&served, "idle", BOB, now - LIFETIME.idle - 1);
    for value in ["too-old", "idle"] {
        assert_eq!(failures(&served, &[&cookie(value)]).await, 401, "{value}");
    }
    assert_eq!(served.store.sign_ins_of(BOB).unwrap().len(), 1);
}

#[tokio::test]
async fn dropping_the_passkeys_of_a_user_or_signing_out_ends_the_sign_in() {
    let served = serve(None).await;
    sign_in(&served, "one", BOB, now_ms());
    sign_in(&served, "two", BOB, now_ms());
    let (one, two) = (cookie("one"), cookie("two"));
    assert_eq!(
        (
            failures(&served, &[&one]).await,
            failures(&served, &[&two]).await
        ),
        (200, 200)
    );
    served.store.sign_out(&id_of("one"), now_ms()).unwrap();
    assert_eq!(
        (
            failures(&served, &[&one]).await,
            failures(&served, &[&two]).await
        ),
        (401, 200)
    );
    served
        .store
        .change_directory(&admins(), now_ms(), "dropped", &mut |directory| {
            directory.drop_passkeys(ROOT, BOB).map(drop)
        })
        .unwrap();
    assert_eq!(failures(&served, &[&two]).await, 401);
}

#[tokio::test]
async fn a_request_that_may_change_something_and_says_it_is_from_another_site_is_refused() {
    let served = serve(Some(ORIGIN)).await;
    sign_in(&served, "bobs-cookie", BOB, now_ms());
    // From another site or the same site but not the same origin: refused, whatever the cookie says.
    assert_eq!(
        reply(&served, &[("sec-fetch-site", "cross-site")]).await,
        403
    );
    assert_eq!(
        reply(&served, &[("sec-fetch-site", "same-site")]).await,
        403
    );
    assert_eq!(
        reply(&served, &[("origin", "https://evil.example")]).await,
        403
    );
    // From its own pages, or a request that no browser made: it goes through to what the operation says (there is no such Message).
    assert_eq!(
        reply(&served, &[("sec-fetch-site", "same-origin")]).await,
        404
    );
    assert_eq!(reply(&served, &[("sec-fetch-site", "none")]).await, 404);
    assert_eq!(reply(&served, &[("origin", ORIGIN)]).await, 404);
    assert_eq!(reply(&served, &[]).await, 404);
    // Fetch Metadata decides when it is there, whatever Origin says.
    assert_eq!(
        reply(
            &served,
            &[("sec-fetch-site", "cross-site"), ("origin", ORIGIN)]
        )
        .await,
        403
    );
    // A request that changes nothing passes from anywhere.
    let own = cookie("bobs-cookie");
    let get = call(
        &served,
        "GET",
        FAILURES,
        headers(&[("cookie", &own), ("sec-fetch-site", "cross-site")]),
    )
    .await;
    assert_eq!(get, 200);
}

#[tokio::test]
async fn without_an_origin_a_request_that_sends_one_is_refused() {
    let served = serve(None).await;
    sign_in(&served, "bobs-cookie", BOB, now_ms());
    assert_eq!(reply(&served, &[("origin", ORIGIN)]).await, 403);
}
