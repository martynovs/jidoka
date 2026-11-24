//! Passkeys through the UI API: a signed-in User registers a software authenticator, and signs in with it after the Forge sign-in is closed to
//! them. What is not the ceremony of this browser, of this User, or alive is refused.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::panic_in_result_fn,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use jidoka_auth::{Account, Method, Passkeys, UserId};
use jidoka_auth_passkey::Relying;
use jidoka_factory_cli::cookie::{self, CookieCallers};
use jidoka_factory_cli::ui::Ui;
use jidoka_factory_store::{People, SignIns};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::{Value, json};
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

/// A Factory with `root` (a Factory admin), `bob` and `carol`, and passkeys if `with` says so.
async fn serve(with: bool) -> Served {
    let port = with.then(|| Arc::new(Relying::new(ORIGIN, "Jidoka").unwrap()) as Arc<dyn Passkeys>);
    serve_with(port).await
}

async fn serve_with(port: Option<Arc<dyn Passkeys>>) -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .change_directory(&admins(), 1, "users", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", i64::MAX)?;
            directory.invite(root, "gitlab", "carol", i64::MAX)?;
            directory.forge_sign_in(&account("2", "bob"), 2)?;
            directory.forge_sign_in(&account("3", "carol"), 3).map(drop)
        })
        .unwrap();
    let mut ui = Ui::new(Arc::clone(&store), BTreeSet::new())
        .signed_in_by(Arc::new(CookieCallers::new(Arc::clone(&store))), admins())
        .at_origin(ORIGIN);
    if let Some(port) = port {
        ui = ui.passkeys_by(port);
    }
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

async fn call(served: &Served, path: &str, cookie: Option<&str>, body: Option<Value>) -> Answer {
    let url = format!("{}{path}", served.base);
    let is_post = body.is_some() || path.starts_with("/api/passkeys");
    let cookie = cookie.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let method = if is_post { "POST" } else { "GET" };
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

/// The browser of a User who signed in with the Forge: the cookie of that sign-in.
fn signed_in_with_the_forge(served: &Served, user: u64) -> String {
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

/// A registration of `authenticator` by the browser holding `session`: what the Factory answered to the finish, and the cookie of the ceremony.
async fn register(served: &Served, session: &str, authenticator: &mut SoftPasskey) -> Answer {
    let begun = call(served, "/api/passkeys/register/start", Some(session), None).await;
    assert_eq!(begun.status, 200, "{}", begun.body);
    let challenge: CreationChallengeResponse = serde_json::from_value(begun.body.clone()).unwrap();
    let answer = authenticator.do_registration(origin(), challenge).unwrap();
    let held = format!("{session}; {}", pair(&begun.headers["set-cookie"]));
    call(
        served,
        "/api/passkeys/register/finish",
        Some(&held),
        Some(browser_form(&answer)),
    )
    .await
}

#[tokio::test]
async fn a_user_registers_an_authenticator_and_then_signs_in_with_it() {
    let served = serve(true).await;
    let session = signed_in_with_the_forge(&served, 2);
    let mut authenticator = SoftPasskey::new(true);

    // The ceremony's cookie is the browser's alone: not readable by scripts, and not sent from another site.
    let begun = call(
        &served,
        "/api/passkeys/register/start",
        Some(&session),
        None,
    )
    .await;
    let cookie = &begun.headers["set-cookie"];
    for attribute in [
        "__Host-ceremony=",
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=300",
    ] {
        assert!(cookie.contains(attribute), "{cookie}");
    }

    let registered = register(&served, &session, &mut authenticator).await;
    assert_eq!(registered.status, 204, "{}", registered.body);
    assert_eq!(served.store.passkey_records(UserId(2)).unwrap().len(), 1);

    // The sign-in of a person who holds nothing: the account is named, the authenticator answers, the browser is signed in as bob.
    for _ in 0..2 {
        let begun = call(
            &served,
            "/api/passkeys/sign-in/start",
            None,
            Some(json!({"forge": "gitlab", "username": "bob"})),
        )
        .await;
        assert_eq!(begun.status, 200, "{}", begun.body);
        let challenge: RequestChallengeResponse =
            serde_json::from_value(begun.body.clone()).unwrap();
        let answer = authenticator
            .do_authentication(origin(), challenge)
            .unwrap();
        let ceremony = pair(&begun.headers["set-cookie"]);
        let signed = call(
            &served,
            "/api/passkeys/sign-in/finish",
            Some(&ceremony),
            Some(browser_form(&answer)),
        )
        .await;
        assert_eq!(signed.status, 204, "{}", signed.body);
        let sign_in = &signed.headers["set-cookie"];
        assert!(sign_in.starts_with("__Host-signin="), "{sign_in}");
        let me = call(&served, "/api/me", Some(&pair(sign_in)), None).await;
        assert_eq!(me.body["username"], "bob");
        // What the ceremony held is used up: the same answer from the same browser is nothing.
        let again = call(
            &served,
            "/api/passkeys/sign-in/finish",
            Some(&ceremony),
            Some(browser_form(&answer)),
        )
        .await;
        assert_eq!(again.status, 403);
    }
    let methods: Vec<_> = served
        .store
        .sign_ins_of(UserId(2))
        .unwrap()
        .into_iter()
        .map(|(_, sign_in)| sign_in.method)
        .collect();
    assert_eq!(
        methods
            .iter()
            .filter(|method| **method == Method::Passkey)
            .count(),
        2
    );
}

#[tokio::test]
async fn what_is_not_the_ceremony_of_this_browser_and_this_user_is_refused() {
    let served = serve(true).await;
    let bob = signed_in_with_the_forge(&served, 2);
    let carol = signed_in_with_the_forge(&served, 3);

    // Nobody who is not signed in registers; a finish without the ceremony's cookie, or with one nobody made, is nothing.
    assert_eq!(
        call(&served, "/api/passkeys/register/start", None, None)
            .await
            .status,
        401
    );
    let answer = nothing_made();
    assert_eq!(
        call(
            &served,
            "/api/passkeys/register/finish",
            None,
            Some(answer.clone())
        )
        .await
        .status,
        401
    );
    assert_eq!(
        call(
            &served,
            "/api/passkeys/register/finish",
            Some(&bob),
            Some(answer.clone())
        )
        .await
        .status,
        403
    );
    let stray = format!("{bob}; __Host-ceremony=nobodys");
    assert_eq!(
        call(
            &served,
            "/api/passkeys/register/finish",
            Some(&stray),
            Some(answer.clone())
        )
        .await
        .status,
        403
    );

    // A ceremony begun by bob is not finished by carol, even with bob's cookie of it; and what carol's finish took is used up.
    let begun = call(&served, "/api/passkeys/register/start", Some(&bob), None).await;
    let challenge: CreationChallengeResponse = serde_json::from_value(begun.body.clone()).unwrap();
    let answered = SoftPasskey::new(true)
        .do_registration(origin(), challenge)
        .unwrap();
    let body = browser_form(&answered);
    let held = pair(&begun.headers["set-cookie"]);
    let theirs = format!("{carol}; {held}");
    let stolen = call(
        &served,
        "/api/passkeys/register/finish",
        Some(&theirs),
        Some(body.clone()),
    )
    .await;
    assert_eq!(stolen.status, 403);
    let late = format!("{bob}; {held}");
    assert_eq!(
        call(
            &served,
            "/api/passkeys/register/finish",
            Some(&late),
            Some(body)
        )
        .await
        .status,
        403,
        "a ceremony that was taken is gone"
    );
    assert_eq!(served.store.passkey_records(UserId(2)).unwrap().len(), 0);
}

async fn begin_sign_in(served: &Served) -> Answer {
    call(
        served,
        "/api/passkeys/sign-in/start",
        None,
        Some(json!({"forge": "gitlab", "username": "bob"})),
    )
    .await
}

#[tokio::test]
async fn an_answer_that_is_not_understood_and_an_account_without_a_passkey_are_refused() {
    let served = serve(true).await;
    let bob = signed_in_with_the_forge(&served, 2);
    // An answer that is not what a browser makes is not understood, and an account that is no one's, or has no passkey, has none to sign in with.
    let begun = call(&served, "/api/passkeys/register/start", Some(&bob), None).await;
    let held = format!("{bob}; {}", pair(&begun.headers["set-cookie"]));
    let garbage = call(
        &served,
        "/api/passkeys/register/finish",
        Some(&held),
        Some(nothing_made()),
    )
    .await;
    assert_eq!(garbage.status, 403);
    for (forge, username) in [("gitlab", "bob"), ("gitlab", "nobody"), ("github", "bob")] {
        let none = call(
            &served,
            "/api/passkeys/sign-in/start",
            None,
            Some(json!({"forge": forge, "username": username})),
        )
        .await;
        assert_eq!(none.status, 403, "{forge}:{username}");
    }
    let finish = call(
        &served,
        "/api/passkeys/sign-in/finish",
        None,
        Some(nothing_sign_in()),
    )
    .await;
    assert_eq!(finish.status, 403);
}

#[tokio::test]
async fn an_answer_for_another_ceremony_does_not_sign_in_and_dropped_passkeys_are_gone() {
    let served = serve(true).await;
    let bob = signed_in_with_the_forge(&served, 2);
    let mut authenticator = SoftPasskey::new(true);
    assert_eq!(
        register(&served, &bob, &mut authenticator).await.status,
        204
    );
    let first = begin_sign_in(&served).await;
    let second = begin_sign_in(&served).await;
    let challenge: RequestChallengeResponse = serde_json::from_value(first.body.clone()).unwrap();
    let answer = authenticator
        .do_authentication(origin(), challenge)
        .unwrap();
    // The answer to the first challenge, given in the second ceremony.
    let mixed = call(
        &served,
        "/api/passkeys/sign-in/finish",
        Some(&pair(&second.headers["set-cookie"])),
        Some(browser_form(&answer)),
    )
    .await;
    assert_eq!(mixed.status, 403);
    assert!(!mixed.headers.contains_key("set-cookie"));

    // Dropped, the passkeys are not offered, and no record is left to answer for them.
    served
        .store
        .change_directory(&admins(), 9, "dropped", &mut |directory| {
            directory.drop_passkeys(UserId(1), UserId(2)).map(drop)
        })
        .unwrap();
    assert_eq!(begin_sign_in(&served).await.status, 403);
    assert_eq!(served.store.passkey_records(UserId(2)).unwrap().len(), 0);
}

#[tokio::test]
async fn without_the_port_to_passkeys_nothing_is_offered() {
    let served = serve(false).await;
    let bob = signed_in_with_the_forge(&served, 2);
    assert_eq!(
        call(&served, "/api/passkeys/register/start", Some(&bob), None)
            .await
            .status,
        404
    );
    assert_eq!(
        call(
            &served,
            "/api/passkeys/sign-in/start",
            None,
            Some(json!({"forge": "gitlab", "username": "bob"}))
        )
        .await
        .status,
        404
    );
}

/// A port that cannot do what it is asked, or does not survive it.
struct Faulty(bool);

impl Passkeys for Faulty {
    fn start_registration(
        &self,
        _: u64,
        _: &str,
        _: &[Vec<u8>],
    ) -> Result<jidoka_auth::Ceremony, jidoka_auth::PasskeyFailure> {
        assert!(!self.0, "the port gave way");
        Err(jidoka_auth::PasskeyFailure::Unreadable(
            "a record".to_owned(),
        ))
    }
    fn finish_registration(
        &self,
        _: &str,
        _: &str,
    ) -> Result<jidoka_auth::Registered, jidoka_auth::PasskeyFailure> {
        panic!("not begun")
    }
    fn start_sign_in(
        &self,
        _: &[String],
    ) -> Result<jidoka_auth::Ceremony, jidoka_auth::PasskeyFailure> {
        panic!("no record")
    }
    fn finish_sign_in(
        &self,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<jidoka_auth::Asserted, jidoka_auth::PasskeyFailure> {
        panic!("not begun")
    }
}

#[tokio::test]
async fn a_port_that_fails_or_gives_way_is_a_failure_of_the_factory_not_of_the_person() {
    for gives_way in [false, true] {
        let served = serve_with(Some(Arc::new(Faulty(gives_way)))).await;
        let bob = signed_in_with_the_forge(&served, 2);
        let begun = call(&served, "/api/passkeys/register/start", Some(&bob), None).await;
        assert_eq!(begun.status, 500, "{}", begun.body);
    }
}

/// What an authenticator answered, as a browser writes it: the extensions of its client are `clientExtensionResults`, where the library of the
/// authenticators' protocol writes `extensions`.
fn browser_form(credential: &impl serde::Serialize) -> Value {
    let mut value = serde_json::to_value(credential).unwrap();
    if let Some(fields) = value.as_object_mut()
        && let Some(extensions) = fields.remove("extensions")
    {
        fields.insert("clientExtensionResults".to_owned(), extensions);
    }
    value
}

/// A credential of the shape a registration has and of no authenticator: nothing in it verifies.
fn nothing_made() -> Value {
    json!({"id": "AA", "rawId": "AA", "type": "public-key",
        "response": {"attestationObject": "AA", "clientDataJSON": "AA"}})
}

/// A credential of the shape a sign-in has and of no authenticator: nothing in it verifies.
fn nothing_sign_in() -> Value {
    json!({"id": "AA", "rawId": "AA", "type": "public-key",
        "response": {"authenticatorData": "AA", "clientDataJSON": "AA", "signature": "AA"}})
}

#[tokio::test]
async fn an_answer_that_is_not_the_shape_of_a_credential_is_refused_by_the_contract() {
    let served = serve(true).await;
    let bob = signed_in_with_the_forge(&served, 2);
    for (path, wrong) in [
        ("/api/passkeys/register/finish", json!({"answer": "{}"})),
        ("/api/passkeys/register/finish", json!({})),
        ("/api/passkeys/sign-in/finish", json!({"id": "AA"})),
    ] {
        let said = call(&served, path, Some(&bob), Some(wrong.clone())).await;
        assert!(
            (400..500).contains(&said.status),
            "{path} {wrong}: {}",
            said.status
        );
    }
}

/// A port whose options are not the shape the authenticators' protocol writes.
struct Strange;

impl Passkeys for Strange {
    fn start_registration(
        &self,
        _: u64,
        _: &str,
        _: &[Vec<u8>],
    ) -> Result<jidoka_auth::Ceremony, jidoka_auth::PasskeyFailure> {
        Ok(jidoka_auth::Ceremony {
            challenge: "{}".to_owned(),
            state: "{}".to_owned(),
        })
    }
    fn finish_registration(
        &self,
        _: &str,
        _: &str,
    ) -> Result<jidoka_auth::Registered, jidoka_auth::PasskeyFailure> {
        panic!("not begun")
    }
    fn start_sign_in(
        &self,
        _: &[String],
    ) -> Result<jidoka_auth::Ceremony, jidoka_auth::PasskeyFailure> {
        panic!("no record")
    }
    fn finish_sign_in(
        &self,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<jidoka_auth::Asserted, jidoka_auth::PasskeyFailure> {
        panic!("not begun")
    }
}

#[tokio::test]
async fn options_that_are_not_the_shape_of_the_contract_are_a_failure_of_the_factory() {
    let served = serve_with(Some(Arc::new(Strange))).await;
    let bob = signed_in_with_the_forge(&served, 2);
    let begun = call(&served, "/api/passkeys/register/start", Some(&bob), None).await;
    assert_eq!(begun.status, 500, "{}", begun.body);
}
