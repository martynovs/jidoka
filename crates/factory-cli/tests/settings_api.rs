//! What the Factory is set to do, through the UI API: a Factory admin's alone.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Account, UserId};
use jidoka_factory_cli::ui::{Callers, Ui};
use jidoka_factory_store::{People as _, Registry as _, Store as _};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::{Value, json};

/// A request is from the User whose number its `x-user` header says: what a sign-in would say, without one.
struct ByHeader;

impl Callers for ByHeader {
    fn user<'a>(
        &'a self,
        request: &'a http::request::Parts,
    ) -> jidoka_factory_cli::ui::CallerFuture<'a> {
        let user = request
            .headers
            .get("x-user")
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.parse().ok())
            .map(UserId);
        Box::pin(std::future::ready(user))
    }
}

const ROOT: u64 = 1;
const BOB: u64 = 2;

struct Served {
    base: String,
    store: Arc<Sqlite>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

/// Two Users: `root` a Factory admin, and `bob`, who is not.
async fn serve() -> Served {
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
            directory.forge_sign_in(&account("2", "bob"), 2)?;
            Ok(())
        })
        .unwrap();
    let ui =
        Ui::new(Arc::clone(&store), BTreeSet::new()).signed_in_by(Arc::new(ByHeader), admins());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Served { base, store }
}

async fn call(
    base: &str,
    method: &'static str,
    user: Option<u64>,
    body: Option<Value>,
) -> (u16, Value) {
    let url = format!("{base}/api/settings");
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method(method).uri(&url);
        if let Some(user) = user {
            request = request.header("x-user", user.to_string());
        }
        let mut response = match body {
            Some(body) => agent
                .run(
                    request
                        .header("content-type", "application/json")
                        .body(body.to_string())
                        .unwrap(),
                )
                .unwrap(),
            None => agent.run(request.body(String::new()).unwrap()).unwrap(),
        };
        let status = response.status().as_u16();
        (
            status,
            response.body_mut().read_json().unwrap_or(Value::Null),
        )
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn what_the_factory_is_set_to_do_is_a_factory_admins_alone() {
    let served = serve().await;
    for (method, sent) in [("GET", None), ("PUT", Some(json!({"pollSecs": 5})))] {
        assert_eq!(call(&served.base, method, None, sent.clone()).await.0, 401);
        assert_eq!(call(&served.base, method, Some(BOB), sent).await.0, 403);
    }
    assert_eq!(served.store.settings().unwrap().poll_secs, 60);
}

#[tokio::test]
async fn the_seconds_between_polls_are_the_default_until_an_admin_sets_them_and_each_change_is_an_event()
 {
    let served = serve().await;
    assert_eq!(
        call(&served.base, "GET", Some(ROOT), None).await,
        (200, json!({"pollSecs": 60}))
    );
    assert_eq!(
        call(
            &served.base,
            "PUT",
            Some(ROOT),
            Some(json!({"pollSecs": 5}))
        )
        .await,
        (200, json!({"pollSecs": 5}))
    );
    assert_eq!(
        call(&served.base, "GET", Some(ROOT), None).await,
        (200, json!({"pollSecs": 5}))
    );
    assert_eq!(served.store.settings().unwrap().poll_secs, 5);
    for wrong in [0, -3, 86_401] {
        let (status, refused) = call(
            &served.base,
            "PUT",
            Some(ROOT),
            Some(json!({"pollSecs": wrong})),
        )
        .await;
        assert_eq!(status, 422, "{wrong}");
        assert!(refused["message"].is_string());
    }
    assert_eq!(served.store.settings().unwrap().poll_secs, 5);
    let events: Vec<_> = served
        .store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "settings_changed")
        .collect();
    assert_eq!(events.len(), 1);
    let said: Value = serde_json::from_str(&events[0].body).unwrap();
    assert_eq!(said, json!({"by": ROOT, "pollSecs": 5}));
}
