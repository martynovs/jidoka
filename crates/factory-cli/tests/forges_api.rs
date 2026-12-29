//! The Forges a person may sign in with, through the UI API: a Factory admin's alone, with the secret of the application sealed and never read back.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Access, Account, ProjectId, UserId};
use jidoka_factory_cli::ui::{Callers, Ui};
use jidoka_factory_store::{People as _, Registry as _, Store as _};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_secrets::{Secret, Seed, Vault};
use serde_json::{Value, json};

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";
const SECRET: &str = "oauth-0123456789abcdefWXYZ";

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
const MALLORY: u64 = 4;

struct Served {
    base: String,
    store: Arc<Sqlite>,
    vault: Arc<Vault>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

fn vault() -> Arc<Vault> {
    Arc::new(Vault::new(Arc::new(
        Seed::new(&[Secret::new(SEED)]).unwrap(),
    )))
}

/// Four Users: `root` a Factory admin; `bob` the admin of the Project `widgets`; `eve` who reads it; `mallory` who has no Access. With a
/// vault or without.
async fn serve(sealing: bool) -> Served {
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
            for name in ["bob", "eve", "mallory"] {
                directory.invite(root, "gitlab", name, 1_000)?;
            }
            let bob = directory.forge_sign_in(&account("2", "bob"), 2)?;
            let eve = directory.forge_sign_in(&account("3", "eve"), 2)?;
            directory.forge_sign_in(&account("4", "mallory"), 2)?;
            directory.adopt(bob, &widgets)?;
            directory.grant(bob, &widgets, eve, Access::Read)
        })
        .unwrap();
    let vault = vault();
    let mut ui =
        Ui::new(Arc::clone(&store), BTreeSet::new()).signed_in_by(Arc::new(ByHeader), admins());
    if sealing {
        ui = ui.vault_by(Arc::clone(&vault));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Served { base, store, vault }
}

async fn call(
    base: &str,
    method: &'static str,
    path: &str,
    user: Option<u64>,
    body: Option<Value>,
) -> (u16, Value) {
    let url = format!("{base}{path}");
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

fn setting(secret: Option<&str>) -> Value {
    match secret {
        Some(secret) => {
            json!({"kind": "gitlab", "url": "https://gitlab.example/", "clientId": "abc", "clientSecret": secret})
        }
        None => json!({"kind": "gitlab", "url": "https://gitlab.example/", "clientId": "abc"}),
    }
}

#[tokio::test]
async fn the_forges_to_sign_in_with_are_a_factory_admins_alone() {
    let served = serve(true).await;
    for (method, path, sent) in [
        ("GET", "/api/sign-in-forges", None),
        ("GET", "/api/sign-in-forges/work", None),
        (
            "PUT",
            "/api/sign-in-forges/work",
            Some(setting(Some(SECRET))),
        ),
        ("DELETE", "/api/sign-in-forges/work", None),
    ] {
        assert_eq!(
            call(&served.base, method, path, None, sent.clone()).await.0,
            401,
            "{method} {path}"
        );
        for user in [BOB, EVE, MALLORY] {
            assert_eq!(
                call(&served.base, method, path, Some(user), sent.clone())
                    .await
                    .0,
                403,
                "{method} {path} {user}"
            );
        }
    }
    assert_eq!(served.store.sign_in_forges().unwrap(), []);
}

#[tokio::test]
async fn a_secret_is_sealed_when_it_is_given_and_never_shown_but_its_last_four_characters() {
    let served = serve(true).await;
    let path = "/api/sign-in-forges/work";
    let (status, set) = call(
        &served.base,
        "PUT",
        path,
        Some(ROOT),
        Some(setting(Some(SECRET))),
    )
    .await;
    assert_eq!(status, 200, "{set}");
    let shown = json!({"name": "work", "kind": "gitlab", "url": "https://gitlab.example", "clientId": "abc",
        "pkce": true, "secretLastFour": "WXYZ"});
    assert_eq!(set, shown);
    assert_eq!(
        call(&served.base, "GET", path, Some(ROOT), None).await,
        (200, shown.clone())
    );
    assert_eq!(
        call(&served.base, "GET", "/api/sign-in-forges", Some(ROOT), None).await,
        (200, json!({"forges": [shown]}))
    );
    let sealed = served
        .store
        .secret("forge/work/client_secret")
        .unwrap()
        .unwrap();
    assert_eq!(
        served
            .vault
            .open("forge/work/client_secret", &sealed)
            .unwrap()
            .expose(),
        SECRET
    );

    // Left out, the secret is kept; what else is said is replaced.
    let mut again = setting(None);
    again["clientId"] = json!("def");
    let (status, set) = call(&served.base, "PUT", path, Some(ROOT), Some(again)).await;
    assert_eq!(status, 200, "{set}");
    assert_eq!(set["clientId"], json!("def"));
    assert_eq!(set["secretLastFour"], json!("WXYZ"));

    let events: Vec<_> = served
        .store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "forge_changed")
        .collect();
    assert_eq!(events.len(), 2);
    let first: Value = serde_json::from_str(&events[0].body).unwrap();
    assert_eq!(
        first,
        json!({"forge": "work", "by": ROOT, "set": true, "secret": true})
    );
    assert!(events.iter().all(|event| !event.body.contains("oauth-")));
}

#[tokio::test]
async fn a_sign_in_forge_name_cannot_be_rebound_even_after_removal() {
    let served = serve(true).await;
    let put = |name: &'static str, body: Value| {
        let base = served.base.clone();
        async move {
            call(
                &base,
                "PUT",
                &format!("/api/sign-in-forges/{name}"),
                Some(ROOT),
                Some(body),
            )
            .await
        }
    };
    let original = setting(Some(SECRET));
    assert_eq!(put("work", original.clone()).await.0, 200);
    served
        .store
        .change_directory(&admins(), 1, "new user", &mut |directory| {
            directory.invite(UserId(ROOT), "work", "alice", 100)?;
            directory.forge_sign_in(
                &Account {
                    forge: "work".to_owned(),
                    id: "7".to_owned(),
                    username: "alice".to_owned(),
                },
                2,
            )?;
            Ok(())
        })
        .unwrap();

    let mut changed = original.clone();
    changed["url"] = json!("https://other.example");
    let (status, refusal) = put("work", changed.clone()).await;
    assert_eq!(status, 422);
    assert!(refusal["message"].as_str().unwrap().contains("new name"));

    assert_eq!(
        call(
            &served.base,
            "DELETE",
            "/api/sign-in-forges/work",
            Some(ROOT),
            None,
        )
        .await
        .0,
        204
    );
    assert_eq!(put("work", changed.clone()).await.0, 422);
    assert_eq!(put("another", changed).await.0, 200);

    let mut rotated = original;
    rotated["url"] = json!("https://GitLab.example:443/");
    rotated["clientSecret"] = json!("rotated-EFGH");
    let (status, saved) = put("work", rotated).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["secretLastFour"], "EFGH");
}

#[tokio::test]
async fn an_existing_account_without_a_known_forge_cannot_be_rebound() {
    let served = serve(true).await;
    let (status, _) = call(
        &served.base,
        "PUT",
        "/api/sign-in-forges/gitlab",
        Some(ROOT),
        Some(setting(Some(SECRET))),
    )
    .await;
    assert_eq!(status, 422);
}

#[tokio::test]
async fn what_is_not_a_forge_a_person_can_sign_in_with_is_refused_and_nothing_is_kept() {
    let served = serve(true).await;
    let put = |name: &'static str, body: Value| {
        let base = served.base.clone();
        async move {
            call(
                &base,
                "PUT",
                &format!("/api/sign-in-forges/{name}"),
                Some(ROOT),
                Some(body),
            )
            .await
        }
    };
    for (name, wrong) in [
        (
            "work",
            json!({"kind": "svn", "url": "https://x.example", "clientId": "a", "clientSecret": "s"}),
        ),
        (
            "work",
            json!({"kind": "gitlab", "url": "http://x.example", "clientId": "a", "clientSecret": "s"}),
        ),
        (
            "work",
            json!({"kind": "gitlab", "url": "https://x.example", "clientId": " ", "clientSecret": "s"}),
        ),
        (
            "work",
            json!({"kind": "gitlab", "url": "https://x.example", "clientId": "a", "clientSecret": "  "}),
        ),
        (
            "work",
            json!({"kind": "github", "url": "https://ghes.example", "clientId": "a", "clientSecret": "s"}),
        ),
        (
            "a%20b",
            json!({"kind": "gitlab", "url": "https://x.example", "clientId": "a", "clientSecret": "s"}),
        ),
        // A new Forge needs the secret of its application.
        (
            "work",
            json!({"kind": "gitlab", "url": "https://x.example", "clientId": "a"}),
        ),
    ] {
        let (status, refused) = put(name, wrong.clone()).await;
        assert_eq!(status, 422, "{wrong}");
        assert!(refused["message"].is_string());
    }
    assert_eq!(served.store.sign_in_forges().unwrap(), []);
}

#[tokio::test]
async fn a_factory_with_no_seed_takes_no_secret_and_a_forge_is_forgotten_with_its_secret_once() {
    let blind = serve(false).await;
    let (status, refused) = call(
        &blind.base,
        "PUT",
        "/api/sign-in-forges/work",
        Some(ROOT),
        Some(setting(Some(SECRET))),
    )
    .await;
    assert_eq!(status, 422);
    assert!(refused["message"].as_str().unwrap().contains("seed"));

    let served = serve(true).await;
    let path = "/api/sign-in-forges/work";
    call(
        &served.base,
        "PUT",
        path,
        Some(ROOT),
        Some(setting(Some(SECRET))),
    )
    .await;
    assert_eq!(
        call(&served.base, "DELETE", path, Some(ROOT), None).await.0,
        204
    );
    assert_eq!(served.store.sign_in_forges().unwrap(), []);
    assert_eq!(
        served.store.secret("forge/work/client_secret").unwrap(),
        None
    );
    assert_eq!(
        call(&served.base, "DELETE", path, Some(ROOT), None).await.0,
        404
    );
    assert_eq!(
        call(&served.base, "GET", path, Some(ROOT), None).await.0,
        404
    );
}

#[test]
fn a_forge_with_no_secret_that_opens_is_not_offered_and_the_others_are() {
    use jidoka_auth::ForgeLogin as _;
    use jidoka_factory_cli::forges::Stored;
    use jidoka_factory_store::ForgeRow;

    let store = Arc::new(Sqlite::memory().unwrap());
    let vault = vault();
    let other = Arc::new(Vault::new(Arc::new(
        Seed::new(&[Secret::new("T6vN0oXb2RiW9hQe3ZkMp7DyAcF5uLj8")]).unwrap(),
    )));
    let forge = |name: &str, kind: &str| ForgeRow {
        name: name.to_owned(),
        kind: kind.to_owned(),
        url: "https://gitlab.example".to_owned(),
        api: None,
        client_id: "abc".to_owned(),
        issuer: None,
        pkce: true,
        secret_last_four: String::new(),
    };
    let seal = |vault: &Vault, name: &str| {
        vault
            .seal(
                &format!("forge/{name}/client_secret"),
                &Secret::new("a secret"),
            )
            .unwrap()
    };
    store
        .set_sign_in_forge(&forge("good", "gitlab"), Some(&seal(&vault, "good")))
        .unwrap();
    store
        .set_sign_in_forge(&forge("bare", "gitlab"), None)
        .unwrap();
    store
        .set_sign_in_forge(&forge("lost", "gitlab"), Some(&seal(&other, "lost")))
        .unwrap();
    store
        .set_sign_in_forge(&forge("odd", "svn"), Some(&seal(&vault, "odd")))
        .unwrap();

    let offered = Stored::new(Arc::clone(&store), Some(vault)).forges();
    assert_eq!(offered, [("good".to_owned(), "gitlab".to_owned())]);
    // With no seed no secret opens, and a store that cannot be read offers none.
    assert_eq!(Stored::new(store, None).forges(), []);
}

/// A store that cannot say which Forges a person may sign in with.
struct Gone;

fn gone() -> jidoka_factory_store::Error {
    jidoka_factory_store::Error::Storage("the database is gone".to_owned())
}

impl jidoka_factory_store::Registry for Gone {
    fn keep_secret(
        &self,
        _: &str,
        _: &jidoka_factory_store::Sealed,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn settings(&self) -> Result<jidoka_factory_store::Settings, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_settings(
        &self,
        _: &jidoka_factory_store::Settings,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn projects(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ProjectRow>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_project(
        &self,
        _: &jidoka_factory_store::ProjectRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn remove_project(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn sign_in_forges(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeRow>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn forge_identities(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeIdentity>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn has_sign_in_forge_history(&self) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_sign_in_forge(
        &self,
        _: &jidoka_factory_store::ForgeRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn remove_sign_in_forge(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn secret(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::Sealed>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn rewrap_secrets(
        &self,
        _: &str,
        _: &dyn Fn(
            &str,
            &jidoka_factory_store::Sealed,
        )
            -> Result<jidoka_factory_store::Sealed, jidoka_factory_store::SecretError>,
    ) -> Result<usize, jidoka_factory_store::Error> {
        Err(gone())
    }
}

#[test]
fn a_store_that_cannot_be_read_offers_no_forge_to_sign_in_with() {
    use jidoka_auth::ForgeLogin as _;

    let stored = jidoka_factory_cli::forges::Stored::new(Arc::new(Gone), Some(vault()));
    assert_eq!(stored.forges(), []);
}

impl jidoka_factory_store::Fleet for Gone {
    fn set_hosts(&self, _: &str, _: &[(String, u32)]) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn hosts(&self) -> Result<Vec<jidoka_factory_store::HostRow>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_hosts_with_vitals(
        &self,
        _: &str,
        _: &[(String, u32, Option<jidoka_factory_store::HostVitals>)],
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_fault(
        &self,
        _: &str,
        _: &str,
        _: Option<i64>,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn bind(
        &self,
        _: &jidoka_factory_store::WorkerId,
        _: &str,
        _: &str,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn adopt_placed_issue(
        &self,
        _: &jidoka_factory_store::Issue,
        _: &str,
        _: &jidoka_factory_store::WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::CommandId>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn replace_on_host(
        &self,
        _: &jidoka_factory_store::Key,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn refresh_worker(
        &self,
        _: &jidoka_factory_store::Key,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::CourseRow,
        _: jidoka_factory_store::OutpostPlacement<'_>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn bound(&self) -> Result<Vec<jidoka_factory_store::Bound>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn commands_for(
        &self,
        _: &str,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn pending_project_commands(
        &self,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn routed_to(
        &self,
        _: jidoka_factory_store::CommandId,
    ) -> Result<Option<String>, jidoka_factory_store::Error> {
        Err(gone())
    }
}

impl jidoka_factory_store::Managers for Gone {
    fn live_requests(
        &self,
        _: i64,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn end_request(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn open_request(
        &self,
        _: &jidoka_factory_store::ManagerRequest,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn manager_request(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn pending_requests(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn answer_request(
        &self,
        _: &str,
        _: Option<jidoka_auth::UserId>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn issue_token(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn manager_of(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::Manager>, jidoka_factory_store::Error> {
        Err(gone())
    }
}
