//! The Projects the Factory tracks, through the UI API: a Factory admin's alone, with the token sealed and never read back.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Access, Account, ProjectId, UserId};
use jidoka_factory_cli::ui::{Callers, Ui};
use jidoka_factory_store::{
    MergeEffect, MergeProgress, Merges as _, People as _, Registry as _, Store as _,
};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_secrets::{Secret, Seed, Vault};
use serde_json::{Value, json};

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";
const TOKEN: &str = "glpat-0123456789abcdefWXYZ";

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

/// Four Users: `root` a Factory admin, and `bob`, `eve` and `mallory` with no Factory Access.
async fn serve(sealing: bool) -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    store
        .change_directory(&admins(), 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            for name in ["bob", "eve", "mallory"] {
                directory.invite(root, "gitlab", name, 1_000)?;
            }
            directory.forge_sign_in(&account("2", "bob"), 2)?;
            directory.forge_sign_in(&account("3", "eve"), 2)?;
            directory.forge_sign_in(&account("4", "mallory"), 2)?;
            Ok(())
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

fn setting(token: Option<&str>) -> Value {
    match token {
        Some(token) => {
            json!({"forge": "forgejo", "url": "https://forge.example/", "repo": "acme/widgets", "token": token})
        }
        None => {
            json!({"forge": "forgejo", "url": "https://forge.example/", "repo": "acme/widgets"})
        }
    }
}

#[tokio::test]
async fn the_projects_the_factory_tracks_are_a_factory_admins_alone() {
    let served = serve(true).await;
    let (status, before) = call(
        &served.base,
        "PUT",
        "/api/projects/widgets",
        Some(ROOT),
        Some(setting(None)),
    )
    .await;
    assert_eq!(status, 200);
    let widgets = ProjectId("widgets".to_owned());
    served
        .store
        .change_directory(&admins(), 3, "Project Access", &mut |directory| {
            directory.adopt(UserId(BOB), &widgets)?;
            directory.grant(UserId(BOB), &widgets, UserId(EVE), Access::Read)
        })
        .unwrap();
    for (method, path, sent) in [
        ("GET", "/api/projects", None),
        ("GET", "/api/projects/widgets", None),
        ("PUT", "/api/projects/widgets", Some(setting(Some(TOKEN)))),
        ("DELETE", "/api/projects/widgets", None),
    ] {
        assert_eq!(
            call(&served.base, method, path, None, sent.clone()).await.0,
            401,
            "{method} {path}"
        );
        // The admin of a Project is not a Factory admin.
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
    assert_eq!(
        call(
            &served.base,
            "GET",
            "/api/projects/widgets",
            Some(ROOT),
            None
        )
        .await,
        (200, before)
    );
}

#[tokio::test]
async fn a_token_is_sealed_when_it_is_given_and_never_shown_but_its_last_four_characters() {
    let served = serve(true).await;
    let path = "/api/projects/widgets";
    let (status, set) = call(
        &served.base,
        "PUT",
        path,
        Some(ROOT),
        Some(setting(Some(TOKEN))),
    )
    .await;
    assert_eq!(status, 200, "{set}");
    let shown = json!({"id": "widgets", "forge": "forgejo", "url": "https://forge.example", "repo": "acme/widgets",
        "closeOnCompletion": true, "tokenLastFour": "WXYZ"});
    assert_eq!(set, shown);
    assert_eq!(
        call(&served.base, "GET", path, Some(ROOT), None).await,
        (200, shown.clone())
    );
    assert_eq!(
        call(&served.base, "GET", "/api/projects", Some(ROOT), None).await,
        (200, json!({"projects": [shown.clone()]}))
    );

    // What the store keeps is sealed for the Project: it opens for that row and holds nothing of the text.
    let sealed = served
        .store
        .secret("project/widgets/token")
        .unwrap()
        .unwrap();
    assert!(
        !sealed
            .ciphertext
            .windows(8)
            .any(|part| part == &TOKEN.as_bytes()[..8])
    );
    assert_eq!(
        served
            .vault
            .open("project/widgets/token", &sealed)
            .unwrap()
            .expose(),
        TOKEN
    );

    // Left out, the token is kept; what else is said is replaced.
    let mut again = setting(None);
    again["closeOnCompletion"] = json!(false);
    let (status, set) = call(&served.base, "PUT", path, Some(ROOT), Some(again)).await;
    assert_eq!(status, 200, "{set}");
    assert_eq!(set["closeOnCompletion"], json!(false));
    assert_eq!(set["tokenLastFour"], json!("WXYZ"));

    // Each change is an Event that says who made it and whether a token came with it, and none says the token.
    let events: Vec<_> = served
        .store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "project_changed")
        .collect();
    assert_eq!(events.len(), 2);
    let first: Value = serde_json::from_str(&events[0].body).unwrap();
    assert_eq!(first["project"], "widgets");
    assert_eq!(first["by"], ROOT);
    assert_eq!(first["set"], true);
    assert_eq!(first["token"], true);
    assert!(events.iter().all(|event| !event.body.contains("glpat")));
}

const SSH_URL: &str = "ssh://git@forge.example:2222/acme/widgets.git";
const HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";

#[tokio::test]
async fn forge_ssh_confirmation_requires_pinned_host_keys_and_the_projects_repository() {
    let served = serve(true).await;
    let path = "/api/projects/widgets";
    let put = |body| call(&served.base, "PUT", path, Some(ROOT), Some(body));
    let read = || call(&served.base, "GET", path, Some(ROOT), None);

    let (status, unconfirmed) = put(setting(Some(TOKEN))).await;
    assert_eq!(status, 200);
    assert!(unconfirmed.get("forgeSsh").is_none());

    let confirmed = json!({"url": SSH_URL, "hostKeys": [HOST_KEY]});
    let mut conflicting = setting(None);
    conflicting["forgeSsh"] = confirmed.clone();
    conflicting["clearForgeSsh"] = json!(true);
    for wrong in [
        json!({"url": SSH_URL, "hostKeys": []}),
        json!({"url": SSH_URL, "hostKeys": ["ssh-ed25519 AAAA"]}),
        json!({"url": SSH_URL, "hostKeys": [HOST_KEY.replace("ssh-ed25519", "ssh-rsa")]}),
        json!({"url": SSH_URL, "hostKeys": [format!("{HOST_KEY}AAAA")]}),
        json!({"url": SSH_URL, "hostKeys": [format!("forge.example {HOST_KEY}")]}),
        json!({"url": "https://forge.example/acme/widgets.git", "hostKeys": [HOST_KEY]}),
        json!({"url": "ssh://git:secret@forge.example/acme/widgets.git", "hostKeys": [HOST_KEY]}),
        json!({"url": "ssh://git@forge.example/acme/gadgets.git", "hostKeys": [HOST_KEY]}),
    ] {
        let mut body = setting(None);
        body["forgeSsh"] = wrong;
        let (status, refused) = put(body).await;
        assert_eq!(status, 422, "{refused}");
    }
    assert_eq!(put(conflicting).await.0, 422);
    assert_eq!(read().await, (200, unconfirmed.clone()));

    let mut body = setting(None);
    body["forgeSsh"] = confirmed.clone();
    let (status, shown) = put(body).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["forgeSsh"], confirmed);
    assert_eq!(shown["tokenLastFour"], "WXYZ");
    assert_eq!(read().await, (200, shown.clone()));
    assert_eq!(
        call(&served.base, "GET", "/api/projects", Some(ROOT), None).await,
        (200, json!({"projects": [shown.clone()]}))
    );
    assert_eq!(put(setting(None)).await, (200, shown));

    let mut clear = setting(None);
    clear["clearForgeSsh"] = json!(true);
    assert_eq!(put(clear).await, (200, unconfirmed.clone()));
    assert_eq!(read().await, (200, unconfirmed));
}

#[tokio::test]
async fn a_pending_forge_key_prevents_removing_the_project_and_its_token() {
    let served = serve(true).await;
    let path = "/api/projects/widgets";
    let mut body = setting(Some(TOKEN));
    body["forgeSsh"] = json!({"url": SSH_URL, "hostKeys": [HOST_KEY]});
    let original = call(&served.base, "PUT", path, Some(ROOT), Some(body)).await;
    assert_eq!(original.0, 200);
    served
        .store
        .change_directory(&admins(), 3, "register", &mut |directory| {
            directory.adopt(UserId(BOB), &ProjectId("widgets".to_owned()))?;
            directory.register_outpost(UserId(BOB), "o1")
        })
        .unwrap();
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC";
    served
        .store
        .offer_forge_key("widgets", "o1", key, &admins())
        .unwrap()
        .unwrap();

    let (status, error) = call(&served.base, "DELETE", path, Some(ROOT), None).await;
    assert_eq!(status, 422);
    assert!(error["message"].as_str().unwrap().contains("revoked"));
    assert_eq!(
        call(&served.base, "GET", path, Some(ROOT), None).await,
        original
    );
    assert!(
        served
            .store
            .secret("project/widgets/token")
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_repository_cannot_take_over_another_repositorys_merge_work() {
    let served = serve(true).await;
    let path = "/api/projects/widgets";
    let original = call(
        &served.base,
        "PUT",
        path,
        Some(ROOT),
        Some(setting(Some(TOKEN))),
    )
    .await;
    assert_eq!(original.0, 200);
    let progress = MergeProgress {
        number: Some(42),
        wait: Some("waiting for required Forge checks".to_owned()),
        ..MergeProgress::default()
    };
    assert!(
        served
            .store
            .save_merge("widgets#1", &progress, MergeEffect::default(), 10)
            .unwrap()
    );

    let mut mirror = setting(Some("another-secret-1234"));
    mirror["repo"] = json!("acme/mirror");
    let (status, refused) = call(&served.base, "PUT", path, Some(ROOT), Some(mirror.clone())).await;
    assert_eq!(status, 422);
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("new Project id")
    );
    assert_eq!(
        call(&served.base, "GET", path, Some(ROOT), None).await,
        original
    );
    assert_eq!(
        call(&served.base, "DELETE", path, Some(ROOT), None).await.0,
        204
    );
    assert_eq!(
        call(&served.base, "PUT", path, Some(ROOT), Some(mirror.clone()))
            .await
            .0,
        422
    );
    assert_eq!(
        call(
            &served.base,
            "PUT",
            "/api/projects/mirror",
            Some(ROOT),
            Some(mirror),
        )
        .await
        .0,
        200
    );
    assert_eq!(
        served.store.unfinished_merges("widgets").unwrap(),
        ["widgets#1"]
    );
    assert_eq!(
        served.store.unfinished_merges("mirror").unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn what_is_not_a_project_the_factory_can_track_is_refused_and_nothing_is_kept() {
    let served = serve(true).await;
    let put = |id: &'static str, body: Value| {
        let base = served.base.clone();
        async move {
            call(
                &base,
                "PUT",
                &format!("/api/projects/{id}"),
                Some(ROOT),
                Some(body),
            )
            .await
        }
    };
    for (id, wrong) in [
        (
            "widgets",
            json!({"forge": "svn", "url": "https://forge.example", "repo": "acme/widgets"}),
        ),
        (
            "widgets",
            json!({"forge": "forgejo", "url": "http://forge.example", "repo": "acme/widgets"}),
        ),
        (
            "widgets",
            json!({"forge": "forgejo", "url": "https://forge.example", "repo": "widgets"}),
        ),
        (
            "widgets",
            json!({"forge": "forgejo", "url": "https://forge.example", "repo": "acme/wid gets"}),
        ),
        (
            "widgets",
            json!({"forge": "forgejo", "url": "https://forge.example", "repo": "acme/widgets", "token": "  "}),
        ),
        (
            "a%20b",
            json!({"forge": "forgejo", "url": "https://forge.example", "repo": "acme/widgets"}),
        ),
    ] {
        let (status, refused) = put(id, wrong.clone()).await;
        assert_eq!(status, 422, "{wrong}");
        assert!(refused["message"].is_string());
    }
    assert_eq!(served.store.projects().unwrap(), []);

    // A repository is one Project's, and a loopback address is a Forge's that is not secured.
    assert_eq!(put("widgets", setting(None)).await.0, 200);
    let (status, refused) = put("gadgets", setting(None)).await;
    assert_eq!(status, 422);
    assert!(refused["message"].as_str().unwrap().contains("widgets"));
    let local = json!({"forge": "gitea", "url": "http://127.0.0.1:3000", "repo": "acme/gadgets"});
    assert_eq!(put("gadgets", local).await.0, 200);
    assert_eq!(served.store.projects().unwrap().len(), 2);
}

#[tokio::test]
async fn a_factory_with_no_seed_takes_no_token() {
    let served = serve(false).await;
    let (status, refused) = call(
        &served.base,
        "PUT",
        "/api/projects/widgets",
        Some(ROOT),
        Some(setting(Some(TOKEN))),
    )
    .await;
    assert_eq!(status, 422);
    assert!(refused["message"].as_str().unwrap().contains("seed"));
    assert_eq!(served.store.projects().unwrap(), []);
    assert_eq!(
        call(
            &served.base,
            "PUT",
            "/api/projects/widgets",
            Some(ROOT),
            Some(setting(None))
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn a_project_is_forgotten_with_its_token_once() {
    let served = serve(true).await;
    let path = "/api/projects/widgets";
    call(
        &served.base,
        "PUT",
        path,
        Some(ROOT),
        Some(setting(Some(TOKEN))),
    )
    .await;
    assert_eq!(
        call(&served.base, "DELETE", path, Some(ROOT), None).await.0,
        204
    );
    assert_eq!(served.store.projects().unwrap(), []);
    assert_eq!(served.store.secret("project/widgets/token").unwrap(), None);
    assert_eq!(
        call(&served.base, "DELETE", path, Some(ROOT), None).await.0,
        404
    );
    assert_eq!(
        call(&served.base, "GET", path, Some(ROOT), None).await.0,
        404
    );
    assert_eq!(
        served
            .store
            .events(0, 100)
            .unwrap()
            .iter()
            .filter(|event| event.kind == "project_changed")
            .count(),
        2,
        "its being set and its removal"
    );
}
