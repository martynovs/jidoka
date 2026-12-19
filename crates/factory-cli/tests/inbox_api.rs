//! The UI API's Inboxes and Failures: what a User may read and answer is their Access, whoever the request says it is from.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_auth::{Access, Account, ProjectId, UserId};
use jidoka_factory_cli::ui::{Callers, Ui};
use jidoka_factory_store::Store as _;
use jidoka_factory_store::{Failures, Messages, People, Resolution, Sender, Subject, Thing};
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

/// Five Users: `root` a Factory admin; `bob` the admin of `widgets`, which he adopted and where he is the owner of the Outpost `o1`; `eve` who
/// reads it; `dan` who writes in it; `mallory` who has no Access.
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
            directory.grant(bob, &widgets, dan, Access::Write)?;
            directory.register_outpost(bob, "o1")
        })
        .unwrap();
    let ui = Ui::new(Arc::clone(&store), BTreeSet::from(["o1".to_owned()]))
        .signed_in_by(Arc::new(ByHeader), admins());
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

async fn get(served: &Served, path: &str, user: Option<u64>) -> (u16, Value) {
    call(&served.base, "GET", path, user, None).await
}

fn ids(messages: &Value) -> Vec<i64> {
    messages
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn nothing_that_needs_access_is_answered_to_a_request_from_no_one() {
    let served = serve().await;
    for (method, path) in [
        ("GET", "/api/projects/widgets/inboxes/human/messages"),
        ("GET", "/api/outposts/o1/inbox/messages"),
        ("GET", "/api/projects/widgets/failures"),
        ("POST", "/api/messages/1/reply"),
    ] {
        let body = (method == "POST").then(|| json!({"body": "yes"}));
        let (status, said) = call(&served.base, method, path, None, body).await;
        assert_eq!(status, 401, "{path}");
        assert!(said["message"].as_str().unwrap().contains("sign in"));
    }
    // A header that is not a User's number names no one either.
    let url = format!("{}/api/projects/widgets/failures", served.base);
    let status = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        agent
            .get(&url)
            .header("x-user", "me")
            .call()
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap();
    assert_eq!(status, 401);
}

#[tokio::test]
async fn a_project_inbox_is_read_with_read_access_and_by_nobody_else() {
    let served = serve().await;
    let request = served
        .store
        .send_request("widgets", Sender::Machine, "run the UI review?", 10)
        .unwrap();
    let handoff = served
        .store
        .send_handoff("widgets", "is the UI acceptable?", 11)
        .unwrap();
    let notice = served
        .store
        .send_notice("widgets", "dropped a duplicate", 12)
        .unwrap();
    served
        .store
        .send_handoff("gadgets", "another Project's", 13)
        .unwrap();
    let human = "/api/projects/widgets/inboxes/human/messages";

    let (status, found) = get(&served, human, Some(EVE)).await;
    assert_eq!(status, 200);
    assert_eq!(
        ids(&found),
        [
            i64::try_from(handoff.0).unwrap(),
            i64::try_from(notice.0).unwrap()
        ]
    );
    assert_eq!(found[0]["kind"], "handoff");
    assert_eq!(found[0]["open"], true);
    assert_eq!(found[1]["open"], false);
    // The Coordinator's Inbox is for those who may write.
    let coordinator = "/api/projects/widgets/inboxes/coordinator/messages";
    assert_eq!(get(&served, coordinator, Some(EVE)).await.0, 403);
    let (status, found) = get(&served, coordinator, Some(DAN)).await;
    assert_eq!(status, 200);
    assert_eq!(ids(&found), [i64::try_from(request.0).unwrap()]);

    // Only what awaits a reply, and after a cursor.
    let (_, open) = get(&served, &format!("{human}?open=true"), Some(BOB)).await;
    assert_eq!(ids(&open), [i64::try_from(handoff.0).unwrap()]);
    let (_, later) = get(&served, &format!("{human}?after={}", handoff.0), Some(BOB)).await;
    assert_eq!(ids(&later), [i64::try_from(notice.0).unwrap()]);

    // A Factory admin reads every Project's; a User with no Access reads none; a Project nobody adopted is read by an admin only.
    assert_eq!(get(&served, human, Some(ROOT)).await.0, 200);
    assert_eq!(get(&served, human, Some(MALLORY)).await.0, 403);
    assert_eq!(
        get(
            &served,
            "/api/projects/gadgets/inboxes/human/messages",
            Some(BOB)
        )
        .await
        .0,
        403
    );
    // A User the directory does not hold has no Access.
    assert_eq!(get(&served, human, Some(99)).await.0, 403);
    // What is not an Inbox of a Project, or a cursor that is not a number, is a bad request.
    assert_eq!(
        get(
            &served,
            "/api/projects/widgets/inboxes/attic/messages",
            Some(BOB)
        )
        .await
        .0,
        400
    );
    assert_eq!(
        get(&served, &format!("{human}?after=x"), Some(BOB)).await.0,
        400
    );
    assert_eq!(
        get(&served, &format!("{human}?open=maybe"), Some(BOB))
            .await
            .0,
        400
    );
}

#[tokio::test]
async fn an_outpost_inbox_is_read_by_its_owner_and_the_factory_admins() {
    let served = serve().await;
    let host = Subject {
        thing: Thing::Host,
        name: "h1".to_owned(),
        outpost: Some("o1".to_owned()),
        seen_by: None,
    };
    served
        .store
        .report_failure(
            "disk_full",
            &host,
            &["widgets".to_owned()],
            "h1 is out of disk",
            10,
        )
        .unwrap();
    let path = "/api/outposts/o1/inbox/messages";
    for allowed in [BOB, ROOT] {
        let (status, found) = get(&served, path, Some(allowed)).await;
        assert_eq!(status, 200, "{allowed}");
        assert_eq!(found[0]["kind"], "alert");
        assert!(found[0].get("project").is_none());
    }
    for refused in [EVE, DAN, MALLORY] {
        assert_eq!(get(&served, path, Some(refused)).await.0, 403, "{refused}");
    }
    assert_eq!(
        get(&served, "/api/outposts/o2/inbox/messages", Some(ROOT))
            .await
            .0,
        403
    );
    assert_eq!(
        get(&served, &format!("{path}?after=x"), Some(BOB)).await.0,
        400
    );
}

#[tokio::test]
async fn the_failures_a_project_was_told_of_are_read_with_read_access() {
    let served = serve().await;
    let worker = Subject {
        thing: Thing::Worker,
        name: "w1".to_owned(),
        outpost: None,
        seen_by: None,
    };
    let reported = served
        .store
        .report_failure(
            "start_failed",
            &worker,
            &["widgets".to_owned()],
            "could not start",
            10,
        )
        .unwrap();
    served
        .store
        .report_failure(
            "crash",
            &Subject {
                name: "w2".to_owned(),
                ..worker.clone()
            },
            &["gadgets".to_owned()],
            "crashed",
            11,
        )
        .unwrap();
    let path = "/api/projects/widgets/failures";
    let (status, found) = get(&served, path, Some(EVE)).await;
    assert_eq!(status, 200);
    assert_eq!(
        found.as_array().unwrap().len(),
        1,
        "the other Project's Failure is not shown"
    );
    assert_eq!(found[0]["kind"], "start_failed");
    assert_eq!(found[0]["thing"], "worker");
    assert_eq!(found[0]["name"], "w1");
    assert_eq!(found[0]["standing"], "open");
    assert_eq!(found[0]["events"], 1);

    served
        .store
        .resolve_failure(reported.id, Resolution::Closed, 12)
        .unwrap();
    assert_eq!(
        get(&served, path, Some(EVE)).await.1,
        json!([]),
        "only the open ones by default"
    );
    let (_, all) = get(&served, &format!("{path}?open=false"), Some(EVE)).await;
    assert_eq!(all[0]["standing"], "closed");
    assert_eq!(
        get(
            &served,
            &format!("{path}?open=false&after={}", reported.id.0),
            Some(EVE)
        )
        .await
        .1,
        json!([])
    );
    assert_eq!(get(&served, path, Some(MALLORY)).await.0, 403);
    assert_eq!(
        get(&served, &format!("{path}?after=x"), Some(EVE)).await.0,
        400
    );
}

#[tokio::test]
async fn a_person_replies_with_write_access_and_what_one_cannot_read_is_not_there() {
    let served = serve().await;
    let machine = served
        .store
        .send_request("widgets", Sender::Machine, "run it?", 10)
        .unwrap();
    let path = |id: u64| format!("/api/messages/{id}/reply");
    let said = json!({"body": "yes"});

    // Reading is not answering, and what one cannot read is not there.
    let (status, _) = call(
        &served.base,
        "POST",
        &path(machine.0),
        Some(EVE),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 403);
    let (status, _) = call(
        &served.base,
        "POST",
        &path(machine.0),
        Some(MALLORY),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = call(
        &served.base,
        "POST",
        &path(999),
        Some(DAN),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = call(
        &served.base,
        "POST",
        "/api/messages/x/reply",
        Some(DAN),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn a_writers_reply_closes_a_message_once_and_an_agents_answer_is_delivered_to_it() {
    let served = serve().await;
    let machine = served
        .store
        .send_request("widgets", Sender::Machine, "run it?", 10)
        .unwrap();
    let agent = served
        .store
        .send_request(
            "widgets",
            Sender::Agent {
                issue: "widgets#1".to_owned(),
                role: "developer".to_owned(),
            },
            "which of the two?",
            11,
        )
        .unwrap();
    let notice = served.store.send_notice("widgets", "fyi", 12).unwrap();
    let path = |id: u64| format!("/api/messages/{id}/reply");
    let said = json!({"body": "yes"});

    // The Coordinator answers a Decision request: a person does so only once it was passed to them.
    let (status, refused) = call(
        &served.base,
        "POST",
        &path(machine.0),
        Some(DAN),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 409);
    assert!(refused["message"].as_str().unwrap().contains("NotYours"));
    let escalation = served
        .store
        .escalate(machine, "the Coordinator is unsure", 20)
        .unwrap();

    // A writer answers the escalated request: it closes with its Escalation, and nothing is delivered, since no Agent asked.
    let (status, replied) = call(
        &served.base,
        "POST",
        &path(machine.0),
        Some(DAN),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(replied, json!({"closed": [machine.0, escalation.0]}));
    // The Event says who replied: Dan, the User who writes.
    let events = served.store.events(0, 1000).unwrap();
    let event = events
        .iter()
        .rfind(|event| event.kind == "message_replied")
        .unwrap();
    assert!(event.body.contains("\"user\":4"), "{}", event.body);
    let (_, closed) = get(
        &served,
        "/api/projects/widgets/inboxes/coordinator/messages?open=true",
        Some(DAN),
    )
    .await;
    assert_eq!(ids(&closed), [i64::try_from(agent.0).unwrap()]);
    // The first reply closes it: another is refused.
    let (status, refused) = call(
        &served.base,
        "POST",
        &path(machine.0),
        Some(BOB),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 409);
    assert!(refused["message"].as_str().unwrap().contains("NotOpen"));
    // What needs no reply is refused too.
    let (status, _) = call(
        &served.base,
        "POST",
        &path(notice.0),
        Some(DAN),
        Some(said.clone()),
    )
    .await;
    assert_eq!(status, 409);

    // The answer to an Agent's request, once it was escalated, is delivered to the Agent's Inbox.
    let agents_escalation = served.store.escalate(agent, "needs a person", 21).unwrap();
    let (status, replied) = call(
        &served.base,
        "POST",
        &path(agent.0),
        Some(BOB),
        Some(json!({"body": "the first"})),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(replied["closed"], json!([agent.0, agents_escalation.0]));
    let delivered = replied["delivered"].as_u64().unwrap();
    let message = served
        .store
        .message(jidoka_factory_store::MessageId(delivered))
        .unwrap()
        .unwrap();
    assert_eq!(message.body, "the first");
}

#[tokio::test]
async fn an_outposts_alert_is_not_replied_to() {
    let served = serve().await;
    let host = Subject {
        thing: Thing::Host,
        name: "h1".to_owned(),
        outpost: Some("o1".to_owned()),
        seen_by: None,
    };
    served
        .store
        .report_failure("disk_full", &host, &[], "out of disk", 10)
        .unwrap();
    let (status, refused) = call(
        &served.base,
        "POST",
        "/api/messages/1/reply",
        Some(ROOT),
        Some(json!({"body": "ok"})),
    )
    .await;
    assert_eq!(status, 409);
    let (status, _) = call(
        &served.base,
        "POST",
        "/api/messages/1/reply",
        Some(BOB),
        Some(json!({"body": "ok"})),
    )
    .await;
    assert_eq!(
        status, 404,
        "to one who is not a Factory admin it is not there"
    );
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("awaits no reply")
    );
}

/// The Course of `widgets#1` is at the optional Step `look` of the Pipeline `ui`, which asks the Coordinator whether it runs.
fn deciding(served: &Served) -> jidoka_factory_store::MessageId {
    use jidoka_factory_store::{Event, Inbox, Issue, MessageId, WorkerId};

    served
        .store
        .adopt_issue(
            &Issue {
                project: "widgets".to_owned(),
                number: 1,
                title: "t".to_owned(),
            },
            "triage",
            WorkerId("triage-widgets-1".to_owned()),
            1,
        )
        .unwrap();
    served
        .store
        .set_kinds("o1", &["claude-code".to_owned()])
        .unwrap();
    served
        .store
        .set_pipeline(
            &jidoka_factory_store::project_scope("widgets"),
            "ui",
            Some(
                &jidoka_factory_cli::pipelines::parse(
                    "[[steps]]\nname = \"write\"\nrole = \"writer\"\nroutes = { written = \"look\" }\n\n[[steps]]\nname = \"look\"\nrole = \"ui_reviewer\"\noptional = true\nends = [\"approved\", \"not_run\"]\n",
                )
                .unwrap(),
            ),
        )
        .unwrap();
    let driver =
        jidoka_factory_cli::drive::Driver::new(Arc::clone(&served.store), vec!["o1".to_owned()]);
    let done = |seq: u64, worker: &str, outcome: &str| {
        served
            .store
            .accept_events(
                "o1",
                &[Event {
                    seq,
                    at: 1,
                    kind: "agent_done".to_owned(),
                    body: json!({"worker": worker, "outcome": outcome}).to_string(),
                }],
            )
            .unwrap();
        assert!(driver.pass().1.is_none());
    };
    done(1, "triage-widgets-1", "ui");
    let writer = served
        .store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|one| one.key.role == "writer")
        .unwrap()
        .worker
        .0;
    done(2, &writer, "written");
    let asked = served
        .store
        .inbox(Some("widgets"), &Inbox::Coordinator, true, MessageId(0), 10)
        .unwrap();
    asked.first().unwrap().0
}

#[tokio::test]
async fn a_person_decides_a_step_once_it_was_passed_to_them_and_cannot_answer_it_with_text() {
    let served = serve().await;
    let request = deciding(&served);
    let decide = format!("/api/messages/{}/decide", request.0);
    let run = json!({"run": false});

    // Before it was passed to them it is the Coordinator's; and it is decided, not answered with text.
    let (status, refused) = call(&served.base, "POST", &decide, Some(DAN), Some(run.clone())).await;
    assert_eq!(status, 409);
    assert!(refused["message"].as_str().unwrap().contains("NotYours"));
    let (status, refused) = call(
        &served.base,
        "POST",
        &format!("/api/messages/{}/reply", request.0),
        Some(DAN),
        Some(json!({"body": "yes"})),
    )
    .await;
    assert_eq!(status, 409);
    assert!(refused["message"].as_str().unwrap().contains("decide it"));

    let escalation = served
        .store
        .escalate(request, "A person must decide", 20)
        .unwrap();
    let on_the_escalation = format!("/api/messages/{}/decide", escalation.0);
    let (status, refused) = call(
        &served.base,
        "POST",
        &format!("/api/messages/{}/reply", escalation.0),
        Some(DAN),
        Some(json!({"body": "yes"})),
    )
    .await;
    assert_eq!(
        (
            status,
            refused["message"].as_str().unwrap().contains("decide it")
        ),
        (409, true)
    );

    // Access decides who: no one, a reader, one who cannot see the Project, and a writer.
    assert_eq!(
        call(
            &served.base,
            "POST",
            &on_the_escalation,
            None,
            Some(run.clone())
        )
        .await
        .0,
        401
    );
    assert_eq!(
        call(
            &served.base,
            "POST",
            &on_the_escalation,
            Some(EVE),
            Some(run.clone())
        )
        .await
        .0,
        403
    );
    assert_eq!(
        call(
            &served.base,
            "POST",
            &on_the_escalation,
            Some(MALLORY),
            Some(run.clone())
        )
        .await
        .0,
        404
    );
    let (status, decided) = call(
        &served.base,
        "POST",
        &on_the_escalation,
        Some(DAN),
        Some(run.clone()),
    )
    .await;
    assert_eq!(status, 200, "{decided}");
    assert_eq!(decided, json!({"closed": [request.0, escalation.0]}));

    // The Course went on past the Step, and it is decided once.
    let course = served.store.course("widgets#1").unwrap().unwrap().state;
    assert_eq!(course, jidoka_domain::pipeline::State::Completed);
    let (status, _) = call(&served.base, "POST", &decide, Some(DAN), Some(run)).await;
    assert_eq!(status, 409);
    let (status, _) = call(
        &served.base,
        "POST",
        "/api/messages/9999/decide",
        Some(DAN),
        Some(json!({"run": true})),
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_projects_layer_says_of_a_role_what_an_admin_set_and_what_it_cannot_use_is_refused() {
    let served = serve().await;
    let path = "/api/projects/widgets/roles/developer";
    let said = json!({"section": "Build it.", "kind": "codex", "silentAfter": 10, "wait": 90});

    // Read Access reads, admin Access sets; no sign-in and no Access do neither.
    assert_eq!(get(&served, path, None).await.0, 401);
    assert_eq!(get(&served, path, Some(MALLORY)).await.0, 403);
    assert_eq!(get(&served, path, Some(EVE)).await, (200, json!({})));
    for user in [EVE, DAN, MALLORY] {
        let (status, _) = call(&served.base, "PUT", path, Some(user), Some(said.clone())).await;
        assert_eq!(status, 403, "{user}");
    }
    let (status, _) = call(&served.base, "PUT", path, None, Some(said.clone())).await;
    assert_eq!(status, 401);

    let (status, set) = call(&served.base, "PUT", path, Some(BOB), Some(said.clone())).await;
    assert_eq!((status, &set), (200, &said));
    assert_eq!(get(&served, path, Some(EVE)).await, (200, said.clone()));
    // The layers read what was set, for that Project alone.
    let resolved = jidoka_factory_cli::layers::resolve(
        &*served.store,
        &jidoka_factory_cli::layers::NoFiles,
        "widgets#1",
        "developer",
    )
    .unwrap();
    assert_eq!(
        (
            resolved.section.as_str(),
            resolved.silent_after,
            resolved.wait
        ),
        ("Build it.", 10 * 60_000, 90 * 60_000)
    );
    assert_eq!(
        jidoka_factory_cli::layers::resolve(
            &*served.store,
            &jidoka_factory_cli::layers::NoFiles,
            "gadgets#1",
            "developer"
        )
        .unwrap()
        .silent_after,
        jidoka_factory_cli::silence::LIMIT
    );

    // What the Factory cannot use is refused, and nothing of it is kept.
    for wrong in [
        json!({"kind": "gemini"}),
        json!({"silentAfter": 0}),
        json!({"silentAfter": 99999}),
        json!({"wait": -5}),
    ] {
        let (status, refused) =
            call(&served.base, "PUT", path, Some(BOB), Some(wrong.clone())).await;
        assert_eq!(status, 422, "{wrong}");
        assert!(refused["message"].as_str().is_some());
    }
    let (status, _) = call(
        &served.base,
        "PUT",
        "/api/projects/widgets/roles/a%20b",
        Some(BOB),
        Some(json!({"section": "x"})),
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(get(&served, path, Some(EVE)).await, (200, said));

    // Setting nothing removes what the layer said.
    let (status, cleared) = call(
        &served.base,
        "PUT",
        path,
        Some(BOB),
        Some(json!({"section": "  "})),
    )
    .await;
    assert_eq!((status, cleared), (200, json!({})));
    assert_eq!(
        served
            .store
            .role_setting(&jidoka_factory_store::project_scope("widgets"), "developer")
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_projects_layer_holds_the_pipelines_an_admin_set_and_only_what_is_a_pipeline() {
    let served = serve().await;
    let list = "/api/projects/widgets/pipelines";
    let one = "/api/projects/widgets/pipelines/ui";
    let body = a_pipeline();

    assert_eq!(get(&served, list, None).await.0, 401);
    assert_eq!(get(&served, list, Some(MALLORY)).await.0, 403);
    assert_eq!(
        get(&served, list, Some(EVE)).await,
        (200, json!({"names": []}))
    );
    assert_eq!(get(&served, one, Some(EVE)).await.0, 404);
    for user in [EVE, DAN] {
        let (status, _) = call(&served.base, "PUT", one, Some(user), Some(body.clone())).await;
        assert_eq!(status, 403);
        assert_eq!(
            call(&served.base, "DELETE", one, Some(user), None).await.0,
            403
        );
    }

    let (status, set) = call(&served.base, "PUT", one, Some(BOB), Some(body.clone())).await;
    assert_eq!((status, &set), (200, &body));
    assert_eq!(
        get(&served, list, Some(EVE)).await,
        (200, json!({"names": ["ui"]}))
    );
    assert_eq!(get(&served, one, Some(EVE)).await, (200, body.clone()));

    // What is not a Pipeline is refused, and the layer keeps the one it had.
    let too_many: Vec<Value> = (0..=200)
        .map(|n| json!({"name": format!("s{n}"), "role": "r", "routes": [{"outcome": "x"}]}))
        .collect();
    for wrong in [
        json!({"steps": too_many}),
        json!({"steps": []}),
        json!({"steps": [{"name": "a", "role": "r", "routes": []}]}),
        json!({"steps": [{"name": "a", "role": "r", "routes": [{"outcome": "x"}, {"outcome": "x"}]}]}),
    ] {
        let (status, refused) =
            call(&served.base, "PUT", one, Some(BOB), Some(wrong.clone())).await;
        assert_eq!(status, 422, "{wrong}");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("not a Pipeline")
        );
    }
    let (status, _) = call(
        &served.base,
        "PUT",
        "/api/projects/widgets/pipelines/a%20b",
        Some(BOB),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(get(&served, one, Some(EVE)).await, (200, body));

    // It is removed once, and then it is not there.
    assert_eq!(
        call(&served.base, "DELETE", one, Some(BOB), None).await.0,
        204
    );
    assert_eq!(get(&served, one, Some(EVE)).await.0, 404);
    assert_eq!(
        call(&served.base, "DELETE", one, Some(BOB), None).await.0,
        404
    );
    assert_eq!(
        get(&served, list, Some(EVE)).await,
        (200, json!({"names": []}))
    );
}

const GLOBAL_ROLE: &str = "/api/global/roles/developer";
const GLOBAL_PIPELINES: &str = "/api/global/pipelines";
const GLOBAL_PIPELINE: &str = "/api/global/pipelines/ui";

fn a_pipeline() -> Value {
    json!({"steps": [{"name": "write", "optional": false, "role": "writer", "routes": [{"outcome": "written"}]}]})
}

#[tokio::test]
async fn the_global_layer_is_a_factory_admins_alone() {
    let served = serve().await;
    let said = json!({"section": "Everywhere.", "silentAfter": 20});
    // A Project's admin is not a Factory admin; no one signed in is no one.
    for (method, path, sent) in [
        ("GET", GLOBAL_ROLE, None),
        ("PUT", GLOBAL_ROLE, Some(said)),
        ("GET", GLOBAL_PIPELINES, None),
        ("GET", GLOBAL_PIPELINE, None),
        ("PUT", GLOBAL_PIPELINE, Some(a_pipeline())),
        ("DELETE", GLOBAL_PIPELINE, None),
    ] {
        assert_eq!(
            call(&served.base, method, path, None, sent.clone()).await.0,
            401,
            "{path}"
        );
        for user in [BOB, EVE, DAN, MALLORY] {
            assert_eq!(
                call(&served.base, method, path, Some(user), sent.clone())
                    .await
                    .0,
                403,
                "{method} {path} {user}"
            );
        }
    }
}

#[tokio::test]
async fn a_factory_admin_sets_the_global_layer_and_every_change_of_a_layer_is_an_event() {
    let served = serve().await;
    let said = json!({"section": "Everywhere.", "silentAfter": 20});
    let body = a_pipeline();

    // What the Factory admin sets is what every Project falls back to.
    let (status, set) = call(
        &served.base,
        "PUT",
        GLOBAL_ROLE,
        Some(ROOT),
        Some(said.clone()),
    )
    .await;
    assert_eq!((status, &set), (200, &said));
    assert_eq!(
        get(&served, GLOBAL_ROLE, Some(ROOT)).await,
        (200, said.clone())
    );
    let resolved = jidoka_factory_cli::layers::resolve(
        &*served.store,
        &jidoka_factory_cli::layers::NoFiles,
        "widgets#1",
        "developer",
    )
    .unwrap();
    assert_eq!(resolved.silent_after, 20 * 60_000);
    let (status, _) = call(
        &served.base,
        "PUT",
        GLOBAL_ROLE,
        Some(ROOT),
        Some(json!({"kind": "gemini"})),
    )
    .await;
    assert_eq!(status, 422);
    let (status, _) = call(
        &served.base,
        "PUT",
        "/api/global/roles/a%20b",
        Some(ROOT),
        Some(said),
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(
        call(
            &served.base,
            "PUT",
            GLOBAL_PIPELINE,
            Some(ROOT),
            Some(body.clone())
        )
        .await
        .0,
        200
    );
    assert_eq!(
        get(&served, GLOBAL_PIPELINES, Some(ROOT)).await,
        (200, json!({"names": ["ui"]}))
    );
    assert_eq!(get(&served, GLOBAL_PIPELINE, Some(ROOT)).await, (200, body));
    assert_eq!(
        call(&served.base, "DELETE", GLOBAL_PIPELINE, Some(ROOT), None)
            .await
            .0,
        204
    );
    assert_eq!(
        call(&served.base, "DELETE", GLOBAL_PIPELINE, Some(ROOT), None)
            .await
            .0,
        404
    );
    assert_eq!(get(&served, GLOBAL_PIPELINE, Some(ROOT)).await.0, 404);

    // Each change that was made is an Event naming the layer and who made it; one that changed nothing, and one refused, are none.
    let changes: Vec<(String, Value)> = served
        .store
        .events(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| matches!(event.kind.as_str(), "role_changed" | "pipeline_changed"))
        .map(|event| (event.kind, serde_json::from_str(&event.body).unwrap()))
        .collect();
    assert_eq!(
        changes,
        [
            (
                "role_changed".to_owned(),
                json!({"scope": "global", "role": "developer", "by": ROOT, "set": true})
            ),
            (
                "pipeline_changed".to_owned(),
                json!({"scope": "global", "pipeline": "ui", "by": ROOT, "set": true})
            ),
            (
                "pipeline_changed".to_owned(),
                json!({"scope": "global", "pipeline": "ui", "by": ROOT, "set": false})
            ),
        ]
    );
}

#[tokio::test]
async fn the_thresholds_after_the_fault_of_a_host_are_set_with_a_role_and_never_cross() {
    let served = serve().await;
    let path = "/api/projects/widgets/roles/developer";
    let said = json!({"fastAfter": 3, "slowAfter": 9});
    let (status, set) = call(&served.base, "PUT", path, Some(BOB), Some(said.clone())).await;
    assert_eq!((status, &set), (200, &said));
    assert_eq!(get(&served, path, Some(EVE)).await, (200, said));
    let resolved = jidoka_factory_cli::layers::resolve(
        &*served.store,
        &jidoka_factory_cli::layers::NoFiles,
        "widgets#1",
        "developer",
    )
    .unwrap();
    assert_eq!(
        (resolved.fast_after, resolved.slow_after),
        (3 * 60_000, 9 * 60_000)
    );
    // The slow threshold is not before the fast one, and each is from a minute to a week; what is refused changes nothing.
    for wrong in [
        json!({"fastAfter": 9, "slowAfter": 3}),
        json!({"fastAfter": 0}),
        json!({"slowAfter": 99_999_999}),
    ] {
        let (status, refused) =
            call(&served.base, "PUT", path, Some(BOB), Some(wrong.clone())).await;
        assert_eq!(status, 422, "{wrong}");
        assert!(refused["message"].is_string());
    }
    assert_eq!(
        get(&served, path, Some(EVE)).await,
        (200, json!({"fastAfter": 3, "slowAfter": 9}))
    );
}

#[tokio::test]
async fn follow_up_replies_steer_without_closing_and_head_bound_decisions_refuse_stale_clicks() {
    let served = serve().await;
    let handoff = served
        .store
        .send_handoff_for_head("widgets", "deadbeef", "Approve merge?", 10)
        .unwrap();

    // Follow-up steers without closing the Handoff.
    let (status, body) = call(
        &served.base,
        "POST",
        &format!("/api/messages/{}/follow-up", handoff.0),
        Some(DAN),
        Some(json!({"body": "Did you check the migration?"})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], handoff.0);

    // Inbox listing returns headSha and persisted followUps, and message stays open.
    let (status, msgs) = get(
        &served,
        "/api/projects/widgets/inboxes/human/messages?open=true",
        Some(DAN),
    )
    .await;
    assert_eq!(status, 200);
    let arr = msgs.as_array().unwrap();
    let row = arr.iter().find(|m| m["id"] == handoff.0).unwrap();
    assert_eq!(row["open"], true);
    assert_eq!(row["headSha"], "deadbeef");
    assert_eq!(row["followUps"], json!(["Did you check the migration?"]));

    // Stale head click is refused with 409 Conflict, leaving Handoff open.
    let (status, _) = call(
        &served.base,
        "POST",
        &format!("/api/messages/{}/reply", handoff.0),
        Some(DAN),
        Some(json!({"body": "approve", "headSha": "oldcommit"})),
    )
    .await;
    assert_eq!(status, 409);

    // Matching head closes the Handoff cleanly.
    let (status, closed) = call(
        &served.base,
        "POST",
        &format!("/api/messages/{}/reply", handoff.0),
        Some(DAN),
        Some(json!({"body": "approve", "headSha": "deadbeef"})),
    )
    .await;
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["closed"], json!([handoff.0]));

    // Follow-up on closed Handoff returns 409 Conflict.
    let (status, _) = call(
        &served.base,
        "POST",
        &format!("/api/messages/{}/follow-up", handoff.0),
        Some(DAN),
        Some(json!({"body": "too late"})),
    )
    .await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn follow_up_validates_auth_body_and_escalation() {
    let served = serve().await;
    let handoff = served
        .store
        .send_handoff("widgets", "Approve?", 10)
        .unwrap();
    assert_eq!(
        call(
            &served.base,
            "POST",
            &format!("/api/messages/{}/follow-up", handoff.0),
            Some(DAN),
            Some(json!({"body": "   "})),
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(
            &served.base,
            "POST",
            &format!("/api/messages/{}/reply", handoff.0),
            Some(DAN),
            Some(json!({"body": ""})),
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(
            &served.base,
            "POST",
            &format!("/api/messages/{}/follow-up", handoff.0),
            None,
            Some(json!({"body": "hi"})),
        )
        .await
        .0,
        401
    );
    assert_eq!(
        call(
            &served.base,
            "POST",
            &format!("/api/messages/{}/follow-up", handoff.0),
            Some(EVE),
            Some(json!({"body": "hi"})),
        )
        .await
        .0,
        403
    );
    assert_eq!(
        call(
            &served.base,
            "POST",
            "/api/messages/9999/follow-up",
            Some(DAN),
            Some(json!({"body": "hi"})),
        )
        .await
        .0,
        404
    );

    // Follow-up on a DecisionRequest returns 409 NotFollowUpable; on its Escalation returns 200.
    let req = served
        .store
        .send_request("widgets", Sender::Machine, "ask?", 12)
        .unwrap();
    assert_eq!(
        call(
            &served.base,
            "POST",
            &format!("/api/messages/{}/follow-up", req.0),
            Some(DAN),
            Some(json!({"body": "steer"})),
        )
        .await
        .0,
        409
    );
    let esc = served.store.escalate(req, "need human", 13).unwrap();
    assert_eq!(
        call(
            &served.base,
            "POST",
            &format!("/api/messages/{}/follow-up", esc.0),
            Some(DAN),
            Some(json!({"body": "steer escalation"})),
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn completed_course_escalation_is_flagged_stale() {
    let served = serve().await;
    served
        .store
        .adopt_issue(
            &jidoka_factory_store::Issue {
                project: "widgets".into(),
                number: 77,
                title: "t".into(),
            },
            "triage",
            jidoka_factory_store::WorkerId("triage-widgets-77".into()),
            15,
        )
        .unwrap();
    served
        .store
        .advance(
            "o1",
            1,
            Some(&jidoka_factory_store::Advance {
                issue: "widgets#77".into(),
                course: jidoka_factory_store::CourseRow {
                    pipeline: "dev".into(),
                    definition: jidoka_factory_cli::pipelines::parse(
                        "[[steps]]\nname = \"work\"\nrole = \"developer\"\nends = [\"done\"]\n",
                    )
                    .unwrap(),
                    state: jidoka_domain::pipeline::State::Completed,
                    visits: vec![],
                },
                next: None,
                close: true,
                decision: None,
            }),
            16,
        )
        .unwrap();
    let req = served
        .store
        .send_request(
            "widgets",
            Sender::Agent {
                issue: "widgets#77".into(),
                role: "developer".into(),
            },
            "need help",
            17,
        )
        .unwrap();
    let esc = served.store.escalate(req, "please decide", 18).unwrap();
    let (status, msgs) = get(
        &served,
        "/api/projects/widgets/inboxes/human/messages?open=true",
        Some(DAN),
    )
    .await;
    assert_eq!(status, 200);
    let esc_row = msgs
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == esc.0)
        .unwrap();
    assert_eq!(esc_row["stale"], true);
}
