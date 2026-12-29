//! The first sign-in by a Forge account, through the UI API: the browser is sent to the Forge, comes back with a code, and is signed in if the
//! account is invited. The Forge is a stand-in that says which account a code is.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use jidoka_auth::{Account, Attempt, ForgeLogin, LoginFailure};
use jidoka_factory_cli::cookie::CookieCallers;
use jidoka_factory_cli::ui::Ui;
use jidoka_factory_store::{People, SignIns};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::Value;

const ORIGIN: &str = "https://factory.example";

/// A Forge that knows which account each code is, and what the Factory sent it.
#[derive(Default)]
struct StandIn {
    accounts: BTreeMap<String, Result<Account, LoginFailure>>,
    seen: Mutex<Vec<(String, String, Attempt)>>,
}

impl ForgeLogin for StandIn {
    fn forges(&self) -> Vec<(String, String)> {
        vec![("gitlab".to_owned(), "gitlab".to_owned())]
    }

    fn authorize_url(&self, forge: &str, redirect_uri: &str, attempt: &Attempt) -> Option<String> {
        (forge == "gitlab").then(|| {
            format!(
                "https://gitlab.example/oauth/authorize?state={}&redirect_uri={redirect_uri}",
                attempt.state
            )
        })
    }

    fn identify(
        &self,
        forge: &str,
        redirect_uri: &str,
        code: &str,
        attempt: &Attempt,
        _: &str,
    ) -> Result<Account, LoginFailure> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((forge.to_owned(), redirect_uri.to_owned(), attempt.clone()));
        self.accounts
            .get(code)
            .cloned()
            .unwrap_or_else(|| Err(LoginFailure::Refused("a code nobody made".to_owned())))
    }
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
    forge: Arc<StandIn>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

async fn serve(accounts: Vec<(&str, Result<Account, LoginFailure>)>) -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .change_directory(&admins(), 1, "invitations", &mut |directory| {
            // `root` is a Factory admin the configuration names, and signs in first.
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", i64::MAX)?;
            directory.invite(root, "gitlab", "dana", i64::MAX)?;
            let dana = directory.forge_sign_in(&account("4", "dana"), 2)?;
            directory.register_passkey(dana, b"danas")
        })
        .unwrap();
    let forge = Arc::new(StandIn {
        accounts: accounts
            .into_iter()
            .map(|(code, outcome)| (code.to_owned(), outcome))
            .collect(),
        ..StandIn::default()
    });
    let ui = Ui::new(Arc::clone(&store), BTreeSet::new())
        .signed_in_by(Arc::new(CookieCallers::new(Arc::clone(&store))), admins())
        .at_origin(ORIGIN)
        .forges_by(Arc::clone(&forge) as Arc<dyn ForgeLogin>);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Served { base, store, forge }
}

struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Value,
}

async fn call(served: &Served, method: &'static str, path: &str, cookie: Option<&str>) -> Answer {
    let url = format!("{}{path}", served.base);
    let cookie = cookie.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        // A redirect is an answer here: the test reads where it goes.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method(method).uri(&url);
        if let Some(cookie) = &cookie {
            request = request.header("cookie", cookie);
        }
        let mut response = agent.run(request.body(String::new()).unwrap()).unwrap();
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

/// The `name=value` of a `Set-Cookie`, which is what a browser sends back.
fn pair(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().to_owned()
}

/// What the browser does on the way to the Forge and back: the attempt's cookie and the state the Forge was given.
async fn started(served: &Served) -> (String, String) {
    let begun = call(served, "GET", "/api/sign-in/gitlab/start", None).await;
    assert_eq!(begun.status, 302);
    let location = &begun.headers["location"];
    assert!(location.starts_with("https://gitlab.example/oauth/authorize?state="));
    assert!(location.contains(&format!(
        "redirect_uri={ORIGIN}/api/sign-in/gitlab/callback"
    )));
    let state = location
        .split("state=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_owned();
    (pair(&begun.headers["set-cookie"]), state)
}

#[tokio::test]
async fn an_invited_account_that_the_forge_vouches_for_is_signed_in_and_can_sign_out() {
    let served = serve(vec![("bobs-code", Ok(account("2", "bob")))]).await;

    // The page lists the Forges, and the start is a redirect with a cookie of an attempt that only that browser holds.
    let forges = call(&served, "GET", "/api/forges", None).await;
    assert_eq!(forges.body[0]["name"], "gitlab");
    let begun = call(&served, "GET", "/api/sign-in/gitlab/start", None).await;
    let attempt_cookie = &begun.headers["set-cookie"];
    for attribute in [
        "__Host-signin-attempt=",
        "Secure",
        "HttpOnly",
        "SameSite=Lax",
        "Path=/",
        "Max-Age=600",
    ] {
        assert!(attempt_cookie.contains(attribute), "{attempt_cookie}");
    }
    let (attempt, state) = started(&served).await;

    // Back from the Forge with the code: signed in, sent home, with the cookie of a sign-in.
    let back = call(
        &served,
        "GET",
        &format!("/api/sign-in/gitlab/callback?state={state}&code=bobs-code"),
        Some(&attempt),
    )
    .await;
    assert_eq!(back.status, 302);
    assert_eq!(back.headers["location"], "/");
    let set = &back.headers["set-cookie"];
    for attribute in [
        "__Host-signin=",
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(set.contains(attribute), "{set}");
    }
    let signed_in = pair(set);

    // The Forge was asked for this attempt's code, with the verifier that only the Factory and this browser's attempt hold.
    let seen = served.forge.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1, format!("{ORIGIN}/api/sign-in/gitlab/callback"));
    assert_eq!(seen[0].2.state, state);
    assert_eq!(seen[0].2.verifier.len(), 64);

    // The cookie makes the requests the User's; the attempt's cookie no longer does anything.
    let me = call(&served, "GET", "/api/me", Some(&signed_in)).await;
    assert_eq!(me.status, 200);
    assert_eq!(me.body["username"], "bob");
    assert_eq!(me.body["forge"], "gitlab");
    assert_eq!(me.body["factoryAdmin"], false);
    assert_eq!(
        call(&served, "GET", "/api/me", Some(&attempt)).await.status,
        401
    );
    assert_eq!(call(&served, "GET", "/api/me", None).await.status, 401);

    let out = call(&served, "POST", "/api/sign-out", Some(&signed_in)).await;
    assert_eq!(out.status, 204);
    assert!(out.headers["set-cookie"].contains("Max-Age=0"));
    assert_eq!(
        call(&served, "GET", "/api/me", Some(&signed_in))
            .await
            .status,
        401
    );
    assert_eq!(
        call(&served, "POST", "/api/sign-out", Some(&signed_in))
            .await
            .status,
        401
    );
}

#[tokio::test]
async fn the_configured_factory_admin_is_signed_in_as_one_without_an_invitation() {
    let served = serve(vec![("roots-code", Ok(account("1", "root")))]).await;
    let (attempt, state) = started(&served).await;
    let back = call(
        &served,
        "GET",
        &format!("/api/sign-in/gitlab/callback?state={state}&code=roots-code"),
        Some(&attempt),
    )
    .await;
    assert_eq!(back.status, 302);
    let me = call(
        &served,
        "GET",
        "/api/me",
        Some(&pair(&back.headers["set-cookie"])),
    )
    .await;
    assert_eq!(
        (me.body["username"].clone(), me.body["factoryAdmin"].clone()),
        ("root".into(), true.into())
    );
}

#[tokio::test]
async fn what_does_not_make_a_user_is_refused_and_the_attempt_is_used_up_either_way() {
    let served = serve(vec![
        ("bobs-code", Ok(account("2", "bob"))),
        ("mallorys-code", Ok(account("9", "mallory"))),
        ("danas-code", Ok(account("4", "dana"))),
        (
            "down",
            Err(LoginFailure::Unreachable("no route".to_owned())),
        ),
        (
            "wrong",
            Err(LoginFailure::Refused("the nonce is not ours".to_owned())),
        ),
        // An answer that names an account of another Forge is not this Forge's to give.
        (
            "another",
            Ok(Account {
                forge: "github".to_owned(),
                id: "2".to_owned(),
                username: "bob".to_owned(),
            }),
        ),
    ])
    .await;
    let callback =
        |state: &str, code: &str| format!("/api/sign-in/gitlab/callback?state={state}&code={code}");

    // An account that is not invited, one that has a passkey, a Forge that cannot be reached, one whose answer fails a check.
    for (code, said) in [
        ("mallorys-code", "not invited"),
        ("danas-code", "passkey"),
        ("down", "could not be reached"),
        ("wrong", "did not accept"),
        ("another", "did not accept"),
    ] {
        let (attempt, state) = started(&served).await;
        let refused = call(&served, "GET", &callback(&state, code), Some(&attempt)).await;
        assert_eq!(refused.status, 403, "{code}");
        assert!(
            refused.body["message"].as_str().unwrap().contains(said),
            "{code}: {}",
            refused.body
        );
        assert!(!refused.headers.contains_key("set-cookie"), "{code}");
        // The attempt is gone: the same answer again has nothing to be an answer to.
        let again = call(
            &served,
            "GET",
            &callback(&state, "bobs-code"),
            Some(&attempt),
        )
        .await;
        assert_eq!(again.status, 403, "{code}");
        assert!(
            again.body["message"]
                .as_str()
                .unwrap()
                .contains("did not begin")
        );
    }
}

#[tokio::test]
async fn an_answer_that_is_not_to_this_attempt_of_this_browser_is_refused_and_makes_nothing() {
    let served = serve(vec![("bobs-code", Ok(account("2", "bob")))]).await;
    let callback =
        |state: &str, code: &str| format!("/api/sign-in/gitlab/callback?state={state}&code={code}");
    // The Forge's own refusal, a state that is not this attempt's, a missing code, no cookie at all, another browser's cookie.
    let (attempt, state) = started(&served).await;
    let said = call(
        &served,
        "GET",
        &format!("/api/sign-in/gitlab/callback?state={state}&error=access_denied"),
        Some(&attempt),
    )
    .await;
    assert_eq!(said.status, 403);
    let (attempt, _) = started(&served).await;
    assert_eq!(
        call(
            &served,
            "GET",
            &callback("another", "bobs-code"),
            Some(&attempt)
        )
        .await
        .status,
        403
    );
    let (attempt, state) = started(&served).await;
    assert_eq!(
        call(
            &served,
            "GET",
            &format!("/api/sign-in/gitlab/callback?state={state}"),
            Some(&attempt)
        )
        .await
        .status,
        403
    );
    let (_, state) = started(&served).await;
    assert_eq!(
        call(&served, "GET", &callback(&state, "bobs-code"), None)
            .await
            .status,
        403
    );
    assert_eq!(
        call(
            &served,
            "GET",
            &callback(&state, "bobs-code"),
            Some("__Host-signin-attempt=stranger")
        )
        .await
        .status,
        403
    );
    // None of it made a User or a sign-in.
    assert_eq!(
        served
            .store
            .sign_ins_of(jidoka_auth::UserId(2))
            .unwrap()
            .len(),
        0
    );
    assert_eq!(served.store.directory(&admins()).unwrap().users().len(), 2);
}

#[tokio::test]
async fn a_forge_that_is_not_there_is_not_found() {
    let served = serve(vec![]).await;
    assert_eq!(
        call(&served, "GET", "/api/sign-in/nowhere/start", None)
            .await
            .status,
        404
    );
    assert_eq!(
        call(
            &served,
            "GET",
            "/api/sign-in/nowhere/callback?state=x&code=y",
            None
        )
        .await
        .status,
        404
    );
}

#[tokio::test]
async fn without_forges_or_an_origin_nothing_is_offered() {
    // A Factory with no Forge to sign in with lists none and starts nothing.
    let store = Arc::new(Sqlite::memory().unwrap());
    let ui = Ui::new(Arc::clone(&store), BTreeSet::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let served = Served {
        base,
        store,
        forge: Arc::new(StandIn::default()),
    };
    assert_eq!(
        call(&served, "GET", "/api/forges", None).await.body,
        serde_json::json!([])
    );
    assert_eq!(
        call(&served, "GET", "/api/sign-in/gitlab/start", None)
            .await
            .status,
        404
    );
    assert_eq!(
        call(
            &served,
            "GET",
            "/api/sign-in/gitlab/callback?state=x&code=y",
            None
        )
        .await
        .status,
        404
    );
    assert_eq!(call(&served, "GET", "/api/me", None).await.status, 401);
}
