//! A person replaces a Worker through the UI API: with write Access to its Project, and no one else.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Access, Account, ProjectId, UserId};
use jidoka_factory_cli::ui::{Callers, Ui};
use jidoka_factory_store::{Key, People as _, Store as _, WorkerId};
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

const EVE: u64 = 3;
const DAN: u64 = 4;
const MALLORY: u64 = 5;

struct Served {
    base: String,
    store: Arc<Sqlite>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

/// Five Users: `root` a Factory admin; `bob` the admin of `widgets`; `eve` who reads it; `dan` who writes in it; `mallory` who has no Access.
async fn serve() -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    let widgets = ProjectId("widgets".to_owned());
    store
        .change_directory(&admins(), 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            for name in ["bob", "eve", "dan", "mallory"] {
                directory.invite(root, "gitlab", name, 1_000)?;
            }
            let bob = directory.forge_sign_in(&account("2", "bob"), 2)?;
            let eve = directory.forge_sign_in(&account("3", "eve"), 2)?;
            let dan = directory.forge_sign_in(&account("4", "dan"), 2)?;
            directory.forge_sign_in(&account("5", "mallory"), 2)?;
            directory.adopt(bob, &widgets)?;
            directory.grant(bob, &widgets, eve, Access::Read)?;
            directory.grant(bob, &widgets, dan, Access::Write)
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

async fn replace(base: &str, path: &str, user: Option<u64>) -> (u16, Value) {
    let url = format!("{base}{path}");
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method("POST").uri(&url);
        if let Some(user) = user {
            request = request.header("x-user", user.to_string());
        }
        let mut response = agent.run(request.body(String::new()).unwrap()).unwrap();
        (
            response.status().as_u16(),
            response.body_mut().read_json().unwrap_or(Value::Null),
        )
    })
    .await
    .unwrap()
}

fn key(issue: &str, role: &str) -> Key {
    Key {
        issue: issue.to_owned(),
        role: role.to_owned(),
    }
}

#[tokio::test]
async fn a_worker_is_replaced_by_a_user_who_writes_in_its_project_and_by_no_one_else() {
    let served = serve().await;
    let developer = key("widgets#1", "developer");
    served
        .store
        .place(&developer, WorkerId("w1".to_owned()), 1)
        .unwrap();
    let path = "/api/projects/widgets/issues/1/roles/developer/replace";
    assert_eq!(replace(&served.base, path, None).await.0, 401);
    for user in [EVE, MALLORY] {
        assert_eq!(
            replace(&served.base, path, Some(user)).await.0,
            403,
            "{user}"
        );
    }
    assert_eq!(
        served
            .store
            .worker_standing(&WorkerId("w1".to_owned()))
            .unwrap(),
        Some((developer.clone(), true)),
        "nothing was replaced"
    );

    let (status, answered) = replace(&served.base, path, Some(DAN)).await;
    assert_eq!(status, 200, "{answered}");
    let new = WorkerId(answered["worker"].as_str().unwrap().to_owned());
    assert!(new.0.starts_with("developer-r"), "{}", new.0);
    assert_eq!(
        served
            .store
            .worker_standing(&WorkerId("w1".to_owned()))
            .unwrap(),
        Some((developer.clone(), false)),
        "the old Worker is superseded"
    );
    assert_eq!(
        served.store.worker_standing(&new).unwrap(),
        Some((developer, true))
    );
    let events: Vec<_> = served
        .store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "worker_replaced")
        .collect();
    assert_eq!(events.len(), 1);
    let said: Value = serde_json::from_str(&events[0].body).unwrap();
    assert_eq!(said["by"], json!(DAN));
    assert_eq!(said["old"], json!("w1"));
    assert_eq!(said["new"], json!(new.0));
}

#[tokio::test]
async fn a_role_with_no_current_worker_there_is_not_replaced_and_what_is_not_a_number_is_refused() {
    let served = serve().await;
    let none = "/api/projects/widgets/issues/9/roles/developer/replace";
    assert_eq!(replace(&served.base, none, Some(DAN)).await.0, 404);
    let odd = "/api/projects/widgets/issues/nine/roles/developer/replace";
    assert_eq!(replace(&served.base, odd, Some(DAN)).await.0, 422);
    let name = "/api/projects/widgets/issues/1/roles/a%20b/replace";
    assert_eq!(replace(&served.base, name, Some(DAN)).await.0, 422);
    // The Coordinator of a Project is the Role `coordinator` of its issue 0.
    served
        .store
        .place(
            &key("widgets#0", "coordinator"),
            WorkerId("c1".to_owned()),
            1,
        )
        .unwrap();
    let coordinator = "/api/projects/widgets/issues/0/roles/coordinator/replace";
    assert_eq!(replace(&served.base, coordinator, Some(DAN)).await.0, 200);
}
