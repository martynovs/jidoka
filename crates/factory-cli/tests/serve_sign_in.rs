//! `serve`: a person signs in with an account of a Forge that the store holds, through the UI API that `serve` runs.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run};
use jidoka_factory_store::{ForgeRow, Registry as _};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge_conformance::{Reply, Stub};
use jidoka_secrets::{Secret, Seed, Vault};
use serde_json::{Value, json};

struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Value,
}

async fn call(method: &'static str, url: String, headers: Vec<(&'static str, String)>) -> Answer {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method(method).uri(&url);
        for (name, value) in &headers {
            request = request.header(*name, value);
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

fn query_of(location: &str, name: &str) -> String {
    let query = location.split_once('?').unwrap().1;
    form_urlencoded::parse(query.as_bytes())
        .find(|(found, _)| found == name)
        .unwrap()
        .1
        .into_owned()
}

fn callback(origin: &str, begun: &Answer) -> Option<(String, String)> {
    let attempt = begun
        .headers
        .get("set-cookie")?
        .split(';')
        .next()?
        .to_owned();
    let state = query_of(begun.headers.get("location")?, "state");
    Some((
        format!("{origin}/api/sign-in/forge/callback?state={state}&code=c"),
        attempt,
    ))
}

const ISSUER: &str = "https://forge.example";
const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

/// An unsigned ID token: the signature is not read.
fn id_token(claims: &Value) -> String {
    let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    format!("{}.{}.sig", part(&json!({"alg": "RS256"})), part(claims))
}

fn arguments(dir: &std::path::Path, port: u16, extra: &[&str]) -> Vec<String> {
    let mut arguments: Vec<String> = [
        "jidoka-factory",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--secret-seed",
        SEED,
        "--bind",
        "127.0.0.1:0",
        "--http",
        &format!("127.0.0.1:{port}"),
    ]
    .map(str::to_owned)
    .to_vec();
    arguments.extend(extra.iter().map(|text| (*text).to_owned()));
    arguments
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// `serve`, run until the sender is used, once its UI API answers.
async fn serving(
    arguments: Vec<String>,
    origin: &str,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        run(Cli::parse_from(arguments), async {
            drop(stopped.await);
        })
        .await
        .unwrap();
    });
    let mut up = false;
    for _ in 0..2000 {
        let attempt = tokio::task::spawn_blocking({
            let url = format!("{origin}/api/health");
            move || ureq::get(&url).call().is_ok()
        })
        .await
        .unwrap();
        if attempt {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(up, "the UI API answers");
    (stop, serving)
}

/// The Forge, which says that the code is the account `root`, id 7, in an ID token for the nonce that the browser was given, and the store
/// that holds it with its secret sealed under `SEED`.
fn the_forge(dir: &std::path::Path) -> (Stub, Arc<Mutex<String>>) {
    let nonce: Arc<Mutex<String>> = Arc::default();
    let said = Arc::clone(&nonce);
    let forge = Stub::start(move |_, _| Reply {
        status: 200,
        body: json!({"access_token": "t", "id_token": id_token(&json!({
            "iss": ISSUER, "aud": "client", "sub": "7", "preferred_username": "root",
            "exp": 4_000_000_000_i64, "nonce": said.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        }))}),
    });
    let store = Sqlite::open(&dir.join("factory.db")).unwrap();
    let vault = Vault::new(Arc::new(Seed::new(&[Secret::new(SEED)]).unwrap()));
    let row = ForgeRow {
        name: "forge".to_owned(),
        kind: "forgejo".to_owned(),
        url: forge.url().to_owned(),
        api: None,
        client_id: "client".to_owned(),
        issuer: Some(ISSUER.to_owned()),
        pkce: true,
        secret_last_four: String::new(),
    };
    let sealed = vault
        .seal("forge/forge/client_secret", &Secret::new("the-secret"))
        .unwrap();
    store.set_sign_in_forge(&row, Some(&sealed)).unwrap();
    (forge, nonce)
}

#[tokio::test]
async fn a_person_signs_in_to_the_ui_api_that_serve_runs_with_an_account_of_a_forge() {
    let dir = std::env::temp_dir().join(format!("jidoka-serve-sign-in-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (forge, nonce) = the_forge(&dir);
    let port = free_port();
    let origin = format!("http://127.0.0.1:{port}");
    let arguments = arguments(&dir, port, &["--origin", &origin, "--admin", "forge:root"]);
    let (stop, serving) = serving(arguments, &origin).await;

    let forges = call("GET", format!("{origin}/api/forges"), vec![]).await;
    assert_eq!(forges.body, json!([{"name": "forge", "kind": "forgejo"}]));
    // The browser is sent to the Forge, with the attempt's cookie, and comes back with the state it was given.
    let begun = call("GET", format!("{origin}/api/sign-in/forge/start"), vec![]).await;
    assert_eq!(begun.status, 302);
    let location = begun.headers["location"].clone();
    assert!(
        location.starts_with(&format!("{}/login/oauth/authorize?", forge.url())),
        "{location}"
    );
    assert_eq!(
        query_of(&location, "redirect_uri"),
        format!("{origin}/api/sign-in/forge/callback")
    );
    assert_eq!(query_of(&location, "code_challenge_method"), "S256");
    *nonce.lock().unwrap() = query_of(&location, "nonce");
    let (url, attempt) = callback(&origin, &begun).unwrap();
    let back = call("GET", url, vec![("cookie", attempt)]).await;
    assert_eq!(back.status, 302, "{}", back.body);
    let signed_in = back.headers["set-cookie"]
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    // The configured admin is a User, and an admin; a request from another origin that changes something is refused.
    let me = call(
        "GET",
        format!("{origin}/api/me"),
        vec![("cookie", signed_in.clone())],
    )
    .await;
    assert_eq!(
        (me.body["username"].clone(), me.body["factoryAdmin"].clone()),
        (json!("root"), json!(true))
    );
    let evil = call(
        "POST",
        format!("{origin}/api/sign-out"),
        vec![
            ("cookie", signed_in.clone()),
            ("origin", "http://evil.example".to_owned()),
        ],
    )
    .await;
    assert_eq!(evil.status, 403);
    let out = call(
        "POST",
        format!("{origin}/api/sign-out"),
        vec![("cookie", signed_in.clone()), ("origin", origin.clone())],
    )
    .await;
    assert_eq!(out.status, 204);
    assert_eq!(
        call(
            "GET",
            format!("{origin}/api/me"),
            vec![("cookie", signed_in)]
        )
        .await
        .status,
        401
    );

    stop.send(()).unwrap();
    serving.await.unwrap();
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn moving_a_github_browser_address_does_not_send_an_old_code_to_the_new_address() {
    let dir =
        std::env::temp_dir().join(format!("jidoka-serve-sign-in-moved-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exchanges = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&exchanges);
    let github =
        Stub::start(
            move |_, request| match (request.method.as_str(), request.path.as_str()) {
                ("POST", "/login/oauth/access_token") => {
                    seen.fetch_add(1, Ordering::Relaxed);
                    Reply {
                        status: 200,
                        body: json!({"access_token": "t"}),
                    }
                }
                ("GET", "/user") => Reply {
                    status: 200,
                    body: json!({"id": 7, "login": "root"}),
                },
                _ => Reply {
                    status: 404,
                    body: Value::Null,
                },
            },
        );
    let store = Sqlite::open(&dir.join("factory.db")).unwrap();
    let vault = Vault::new(Arc::new(Seed::new(&[Secret::new(SEED)]).unwrap()));
    let mut row = ForgeRow {
        name: "forge".to_owned(),
        kind: "github".to_owned(),
        url: "https://old.example".to_owned(),
        api: Some(github.url().to_owned()),
        client_id: "client".to_owned(),
        issuer: None,
        pkce: false,
        secret_last_four: String::new(),
    };
    let sealed = vault
        .seal("forge/forge/client_secret", &Secret::new("the-secret"))
        .unwrap();
    store.set_sign_in_forge(&row, Some(&sealed)).unwrap();
    let port = free_port();
    let origin = format!("http://127.0.0.1:{port}");
    let arguments = arguments(&dir, port, &["--origin", &origin, "--admin", "forge:root"]);
    let (stop, serving) = serving(arguments, &origin).await;
    let start = format!("{origin}/api/sign-in/forge/start");

    let begun = call("GET", start.clone(), vec![]).await;
    assert_eq!(begun.status, 302);
    assert!(begun.headers["location"].starts_with("https://old.example/login/oauth/authorize?"));
    github.url().clone_into(&mut row.url);
    store.set_sign_in_forge(&row, None).unwrap();

    let (url, attempt) = callback(&origin, &begun).unwrap();
    assert_eq!(
        call("GET", url, vec![("cookie", attempt)]).await.status,
        403
    );
    assert_eq!(exchanges.load(Ordering::Relaxed), 0);

    let begun = call("GET", start, vec![]).await;
    assert_eq!(begun.status, 302);
    assert!(begun.headers["location"].starts_with(github.url()));
    let (url, attempt) = callback(&origin, &begun).unwrap();
    assert_eq!(
        call("GET", url, vec![("cookie", attempt)]).await.status,
        302
    );
    assert_eq!(exchanges.load(Ordering::Relaxed), 1);

    stop.send(()).unwrap();
    serving.await.unwrap();
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn serve_refuses_an_origin_that_is_not_safe_and_an_admin_that_is_not_a_name() {
    let dir = std::env::temp_dir().join(format!("jidoka-serve-sign-in-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (extra, said) in [
        (vec!["--origin", "http://forge.example"], "https"),
        (vec!["--origin", "http://localhost.evil.example"], "https"),
        (vec!["--origin", "http://127.0.0.1.evil.example"], "https"),
        (
            vec!["--origin", "https://factory.example/app"],
            "a scheme and a host",
        ),
        (vec!["--admin", "root"], "forge:username"),
        (vec!["--admin", ":root"], "forge:username"),
    ] {
        let error = run(
            Cli::parse_from(arguments(&dir, free_port(), &extra)),
            std::future::pending(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains(said), "{extra:?}: {error}");
    }
    drop(std::fs::remove_dir_all(dir));
}
