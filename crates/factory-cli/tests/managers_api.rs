//! The consent page of a Manager's authorization: the owner of the Outpost that asked sees the request and approves it with a passkey that the
//! Factory asked them to touch for that request, in their browser; it is theirs alone, and approves nothing else.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use jidoka_auth::{Account, Method, Passkeys, UserId};
use jidoka_auth_passkey::Relying;
use jidoka_factory_cli::cookie::{self, CookieCallers};
use jidoka_factory_cli::ui::Ui;
use jidoka_factory_store::{Consent, ManagerRequest, Managers, People, SignIns, Store};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::Value;
use url::Url;
use webauthn_authenticator_rs::WebauthnAuthenticator as _;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse};

const ORIGIN: &str = "https://factory.example";

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

fn account(id: &str, name: &str) -> Account {
    Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    }
}

struct Served {
    base: String,
    store: Arc<Sqlite>,
}

/// A Factory with `root` (a Factory admin, user 1), `bob` (2, owner of the Outpost `o1`) and `carol` (3, owner of `o2`).
async fn serve() -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .change_directory(&admins(), 1, "users", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", i64::MAX)?;
            directory.invite(root, "gitlab", "carol", i64::MAX)?;
            let bob = directory.forge_sign_in(&account("2", "bob"), 2)?;
            let carol = directory.forge_sign_in(&account("3", "carol"), 3)?;
            directory.register_outpost(bob, "o1")?;
            directory.register_outpost(carol, "o2")
        })
        .unwrap();
    let relying = Arc::new(Relying::new(ORIGIN, "Jidoka").unwrap()) as Arc<dyn Passkeys>;
    let ui = Ui::new(Arc::clone(&store), BTreeSet::new())
        .signed_in_by(Arc::new(CookieCallers::new(Arc::clone(&store))), admins())
        .at_origin(ORIGIN)
        .passkeys_by(relying);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Served { base, store }
}

struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Value,
}

async fn call(
    served: &Served,
    method: &'static str,
    path: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Answer {
    let url = format!("{}{path}", served.base);
    let cookie = cookie.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header("content-type", "application/json");
        if let Some(cookie) = &cookie {
            request = request.header("cookie", cookie);
        }
        let text = body.map_or_else(String::new, |body| body.to_string());
        let mut response = agent.run(request.body(text).unwrap()).unwrap();
        Answer {
            status: response.status().as_u16(),
            headers: response
                .headers()
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
                .collect(),
            body: response.body_mut().read_json().unwrap_or(Value::Null),
        }
    })
    .await
    .unwrap()
}

fn pair(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().to_owned()
}

/// The browser of a User who signed in: the cookie of that sign-in.
fn signed_in(served: &Served, user: u64) -> String {
    let value = cookie::new_value().unwrap();
    served
        .store
        .sign_in(
            &cookie::id_of(&value),
            UserId(user),
            Method::Forge,
            jidoka_factory_cli::clock::now_ms(),
        )
        .unwrap();
    format!("{}={value}", cookie::NAME)
}

fn origin() -> Url {
    Url::parse(ORIGIN).unwrap()
}

fn browser_form(credential: &impl serde::Serialize) -> Value {
    let mut value = serde_json::to_value(credential).unwrap();
    if let Some(fields) = value.as_object_mut()
        && let Some(extensions) = fields.remove("extensions")
    {
        fields.insert("clientExtensionResults".to_owned(), extensions);
    }
    value
}

/// The User registers `authenticator`, as a person does at the first sign-in.
async fn register(served: &Served, session: &str, authenticator: &mut SoftPasskey) {
    let begun = call(
        served,
        "POST",
        "/api/passkeys/register/start",
        Some(session),
        None,
    )
    .await;
    let challenge: CreationChallengeResponse = serde_json::from_value(begun.body).unwrap();
    let answer = authenticator.do_registration(origin(), challenge).unwrap();
    let held = format!("{session}; {}", pair(&begun.headers["set-cookie"]));
    let done = call(
        served,
        "POST",
        "/api/passkeys/register/finish",
        Some(&held),
        Some(browser_form(&answer)),
    )
    .await;
    assert_eq!(done.status, 204);
}

fn asked(id: &str, outpost: &str, created: i64) -> ManagerRequest {
    ManagerRequest {
        id: id.to_owned(),
        outpost: outpost.to_owned(),
        projects: vec!["widgets".to_owned()],
        minutes: 30,
        created,
        consent: Consent::Pending,
        taken: false,
    }
}

/// The owner begins to approve a request: the options the browser is asked to touch, and the cookie of the ceremony.
async fn begin(served: &Served, session: &str, id: &str) -> Answer {
    call(
        served,
        "POST",
        &format!("/api/manager-requests/{id}/approve/start"),
        Some(session),
        None,
    )
    .await
}

/// The tap, as the browser sends it with `held` (the session and the cookie of the ceremony).
async fn tap(
    served: &Served,
    held: &str,
    id: &str,
    authenticator: &mut SoftPasskey,
    started: &Answer,
) -> Answer {
    let challenge: RequestChallengeResponse = serde_json::from_value(started.body.clone()).unwrap();
    let answer = authenticator
        .do_authentication(origin(), challenge)
        .unwrap();
    call(
        served,
        "POST",
        &format!("/api/manager-requests/{id}/approve/finish"),
        Some(held),
        Some(browser_form(&answer)),
    )
    .await
}

fn kinds(served: &Served) -> Vec<String> {
    served
        .store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect()
}

// r[verify adr-0012]
#[tokio::test]
async fn the_owner_sees_their_requests_only_and_approves_one_with_a_tap_asked_for_it() {
    let served = serve().await;
    let bob = signed_in(&served, 2);
    let carol = signed_in(&served, 3);
    let root = signed_in(&served, 1);
    let mut authenticator = SoftPasskey::new(true);
    register(&served, &bob, &mut authenticator).await;
    served.store.open_request(&asked("r1", "o1", 10)).unwrap();
    served.store.open_request(&asked("r2", "o2", 11)).unwrap();
    assert_eq!(
        served
            .store
            .manager_request("r1")
            .unwrap()
            .unwrap()
            .approved_at(),
        None
    );

    // Each owner is shown what their own Outposts asked, a Factory admin included, who is shown none of another's.
    let listed = |session: &str| {
        let session = session.to_owned();
        let served = &served;
        async move {
            let answer = call(served, "GET", "/api/manager-requests", Some(&session), None).await;
            assert_eq!(answer.status, 200);
            answer.body.as_array().unwrap().clone()
        }
    };
    let mine = listed(&bob).await;
    assert_eq!(mine.len(), 1);
    assert_eq!(
        (
            mine[0]["id"].as_str(),
            mine[0]["outpost"].as_str(),
            mine[0]["minutes"].as_i64()
        ),
        (Some("r1"), Some("o1"), Some(30))
    );
    assert_eq!(mine[0]["projects"][0], "widgets");
    assert_eq!(listed(&carol).await[0]["id"], "r2");
    assert_eq!(listed(&root).await.len(), 0);
    assert_eq!(
        call(&served, "GET", "/api/manager-requests", None, None)
            .await
            .status,
        401
    );

    // The request of another's Outpost does not exist for bob, and nor does he approve it for carol.
    assert_eq!(begin(&served, &bob, "r2").await.status, 404);
    assert_eq!(begin(&served, &root, "r1").await.status, 404);
    assert_eq!(begin(&served, &bob, "nobody").await.status, 404);

    // He approves his: the tap is asked for r1, in his browser, and the request is approved by him.
    let started = begin(&served, &bob, "r1").await;
    assert_eq!(started.status, 200, "{}", started.body);
    let held = format!("{bob}; {}", pair(&started.headers["set-cookie"]));
    let done = tap(&served, &held, "r1", &mut authenticator, &started).await;
    assert_eq!(done.status, 204, "{}", done.body);
    let approved = served.store.manager_request("r1").unwrap().unwrap();
    assert!(matches!(approved.consent, Consent::Approved { by, .. } if by == UserId(2)));
    assert!(approved.approved_at().is_some());
    assert!(kinds(&served).contains(&"manager_approved".to_owned()));
    assert_eq!(listed(&bob).await.len(), 0);

    // What is answered is answered once.
    assert_eq!(begin(&served, &bob, "r1").await.status, 404);
    let again = tap(&served, &held, "r1", &mut authenticator, &started).await;
    assert_eq!(again.status, 404);
}

#[tokio::test]
async fn a_tap_asked_for_one_request_approves_no_other_and_one_without_a_passkey_is_not_asked() {
    let served = serve().await;
    let bob = signed_in(&served, 2);
    let carol = signed_in(&served, 3);
    served.store.open_request(&asked("r1", "o1", 10)).unwrap();
    served.store.open_request(&asked("r3", "o1", 12)).unwrap();

    // Approving needs a passkey of the owner.
    assert_eq!(begin(&served, &bob, "r1").await.status, 403);
    let mut authenticator = SoftPasskey::new(true);
    register(&served, &bob, &mut authenticator).await;

    // The tap for r1 does not approve r3, and what was asked is used up.
    let started = begin(&served, &bob, "r1").await;
    let held = format!("{bob}; {}", pair(&started.headers["set-cookie"]));
    let wrong = tap(&served, &held, "r3", &mut authenticator, &started).await;
    assert_eq!(wrong.status, 403);
    assert_eq!(
        served.store.manager_request("r3").unwrap().unwrap().consent,
        Consent::Pending
    );
    let used = tap(&served, &held, "r1", &mut authenticator, &started).await;
    assert_eq!(used.status, 403);

    // Another's browser does not finish what bob began, nor a finish with no ceremony at all.
    let started = begin(&served, &bob, "r1").await;
    let stolen = format!("{carol}; {}", pair(&started.headers["set-cookie"]));
    assert_eq!(
        tap(&served, &stolen, "r1", &mut authenticator, &started)
            .await
            .status,
        404
    );
    assert_eq!(
        tap(&served, &bob, "r1", &mut authenticator, &started)
            .await
            .status,
        403
    );
    assert_eq!(
        served.store.manager_request("r1").unwrap().unwrap().consent,
        Consent::Pending
    );
}

#[tokio::test]
async fn the_owner_refuses_a_request_once_and_the_outpost_that_asked_has_no_token() {
    let served = serve().await;
    let bob = signed_in(&served, 2);
    let carol = signed_in(&served, 3);
    served.store.open_request(&asked("r1", "o1", 10)).unwrap();
    let deny = |session: &str, id: &str| {
        let (session, path) = (
            session.to_owned(),
            format!("/api/manager-requests/{id}/deny"),
        );
        let served = &served;
        async move {
            call(served, "POST", &path, Some(&session), None)
                .await
                .status
        }
    };
    assert_eq!(deny(&carol, "r1").await, 404);
    assert_eq!(deny(&bob, "r1").await, 204);
    assert_eq!(deny(&bob, "r1").await, 404);
    assert_eq!(
        served.store.manager_request("r1").unwrap().unwrap().consent,
        Consent::Denied
    );
    assert!(!served.store.issue_token("r1", "o1", "h", 100).unwrap());
    assert!(kinds(&served).contains(&"manager_denied".to_owned()));
    assert_eq!(
        call(&served, "POST", "/api/manager-requests/r1/deny", None, None)
            .await
            .status,
        401
    );
}

#[tokio::test]
async fn the_owner_sees_the_authorizations_that_are_good_and_ends_one_before_its_time() {
    let served = serve().await;
    let bob = signed_in(&served, 2);
    let carol = signed_in(&served, 3);
    let now = jidoka_factory_cli::clock::now_ms();
    served.store.open_request(&asked("r1", "o1", 10)).unwrap();
    served
        .store
        .answer_request("r1", Some(UserId(2)), now)
        .unwrap();
    assert!(served.store.issue_token("r1", "o1", "h", now).unwrap());
    let listed = |session: Option<&str>| {
        let session = session.map(str::to_owned);
        let served = &served;
        async move {
            call(
                served,
                "GET",
                "/api/manager-authorizations",
                session.as_deref(),
                None,
            )
            .await
        }
    };

    // The owner is shown what is good for their Outposts, until when, and no one else is.
    let mine = listed(Some(&bob)).await;
    assert_eq!(mine.status, 200);
    let one = mine.body.as_array().unwrap().first().unwrap();
    assert_eq!(
        (one["id"].as_str(), one["outpost"].as_str()),
        (Some("r1"), Some("o1"))
    );
    assert_eq!(one["until"].as_i64(), Some(now + 30 * 60_000));
    assert_eq!(listed(Some(&carol)).await.body.as_array().unwrap().len(), 0);
    assert_eq!(listed(None).await.status, 401);

    // Another's authorization is not theirs to end; the owner's is ended once, and its token is no more.
    let end = |session: &str| {
        let session = session.to_owned();
        let served = &served;
        async move {
            call(
                served,
                "POST",
                "/api/manager-authorizations/r1/end",
                Some(&session),
                None,
            )
            .await
            .status
        }
    };
    assert_eq!(end(&carol).await, 404);
    assert!(served.store.manager_of("h", "o1", now).unwrap().is_some());
    assert_eq!(end(&bob).await, 204);
    assert_eq!(end(&bob).await, 404);
    assert!(served.store.manager_of("h", "o1", now).unwrap().is_none());
    assert_eq!(listed(Some(&bob)).await.body.as_array().unwrap().len(), 0);
    assert!(kinds(&served).contains(&"manager_ended".to_owned()));
    assert_eq!(
        call(
            &served,
            "POST",
            "/api/manager-authorizations/r1/end",
            None,
            None
        )
        .await
        .status,
        401
    );
}
