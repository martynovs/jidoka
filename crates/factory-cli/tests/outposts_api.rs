//! A person registers the Outpost they run through the UI API, and the owner or a Factory admin removes it.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Account, UserId};
use jidoka_factory_cli::ui::{Callers, Ui};
use jidoka_factory_store::{People as _, Store as _};
use jidoka_factory_store_sqlite::Sqlite;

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
const EVE: u64 = 3;
const OUTPOST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Served {
    base: String,
    store: Arc<Sqlite>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

/// `root`, a Factory admin, and `bob` and `eve`, who are not.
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
            directory.invite(root, "gitlab", "eve", 1_000)?;
            directory.forge_sign_in(&account("2", "bob"), 2)?;
            directory.forge_sign_in(&account("3", "eve"), 2)?;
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

async fn call(served: &Served, method: &'static str, id: &str, user: Option<u64>) -> u16 {
    let url = format!("{}/api/outposts/{id}", served.base);
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method(method).uri(&url);
        if let Some(user) = user {
            request = request.header("x-user", user.to_string());
        }
        agent
            .run(request.body(String::new()).unwrap())
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap()
}

fn owner(served: &Served) -> Option<UserId> {
    served
        .store
        .directory(&admins())
        .unwrap()
        .outposts()
        .get(OUTPOST)
        .copied()
}

#[tokio::test]
async fn a_person_registers_an_outpost_by_its_endpoint_id_and_it_has_one_owner() {
    let served = serve().await;
    assert_eq!(call(&served, "PUT", OUTPOST, None).await, 401);
    assert_eq!(
        call(&served, "PUT", OUTPOST, Some(99)).await,
        401,
        "a User the directory has not"
    );
    // What is not an endpoint id is not registered.
    for bad in ["not-an-id", "0123", &OUTPOST.replace('0', "g")] {
        assert_eq!(call(&served, "PUT", bad, Some(BOB)).await, 409, "{bad}");
    }
    assert_eq!(owner(&served), None);

    assert_eq!(call(&served, "PUT", OUTPOST, Some(BOB)).await, 204);
    assert_eq!(owner(&served), Some(UserId(BOB)));
    // The Event of the change says what changed.
    let events = served.store.events(0, 100).unwrap();
    assert!(events.iter().any(|event| {
        event.kind == "access_changed" && event.body.contains("outpost registered")
    }));
    // An endpoint id has one owner, whoever asks.
    assert_eq!(call(&served, "PUT", OUTPOST, Some(BOB)).await, 409);
    assert_eq!(call(&served, "PUT", OUTPOST, Some(ROOT)).await, 409);
    assert_eq!(owner(&served), Some(UserId(BOB)));
}

#[tokio::test]
async fn the_owner_or_a_factory_admin_removes_an_outpost_and_no_one_else() {
    let served = serve().await;
    assert_eq!(call(&served, "PUT", OUTPOST, Some(BOB)).await, 204);
    assert_eq!(call(&served, "DELETE", OUTPOST, None).await, 401);
    assert_eq!(call(&served, "DELETE", OUTPOST, Some(EVE)).await, 403);
    assert_eq!(owner(&served), Some(UserId(BOB)));
    assert_eq!(call(&served, "DELETE", OUTPOST, Some(ROOT)).await, 204);
    assert_eq!(owner(&served), None);
    assert_eq!(call(&served, "DELETE", OUTPOST, Some(BOB)).await, 404);

    // The owner removes their own, and may register it again.
    assert_eq!(call(&served, "PUT", OUTPOST, Some(BOB)).await, 204);
    assert_eq!(call(&served, "DELETE", OUTPOST, Some(BOB)).await, 204);
    assert_eq!(call(&served, "PUT", OUTPOST, Some(EVE)).await, 204);
    assert_eq!(owner(&served), Some(UserId(EVE)));
}
