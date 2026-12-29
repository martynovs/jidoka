//! The UI API, served on loopback and called as a browser or a Manager on another machine would.

#![expect(
    clippy::unwrap_used,
    clippy::panic_in_result_fn,
    reason = "the helpers of a test: a failed step is a failed test, and a store that gives way is the case"
)]

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_factory_cli::ui::Ui;
use jidoka_factory_store::{Event, Key, People as _, Store, WorkerId};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::{Value, json};

struct Served {
    base: String,
    store: Arc<Sqlite>,
    task: tokio::task::JoinHandle<()>,
}

fn admins() -> Vec<(String, String)> {
    vec![("gitlab".to_owned(), "root".to_owned())]
}

/// The first User, `root`, is a Factory admin when `admin` says so, and the sign-in, when there is one, knows every request as theirs.
async fn build(signed_in: bool, admin: bool) -> Served {
    let store = Arc::new(Sqlite::memory().unwrap());
    let named = if admin { admins() } else { Vec::new() };
    store
        .change_directory(&admins(), 1, "set up", &mut |directory| {
            directory
                .forge_sign_in(
                    &jidoka_auth::Account {
                        forge: "gitlab".to_owned(),
                        id: "1".to_owned(),
                        username: "root".to_owned(),
                    },
                    1,
                )
                .map(drop)
        })
        .unwrap();
    let mut ui = Ui::new(
        Arc::clone(&store),
        BTreeSet::from(["o1".to_owned(), "o2".to_owned()]),
    );
    if signed_in {
        ui = ui.signed_in_by(Arc::new(Anyone), named);
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = ui.router();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Served { base, store, task }
}

/// A Factory whose admin is the one that every request is from.
async fn serve() -> Served {
    build(true, true).await
}

async fn get(base: &str, path: &str) -> (u16, Value) {
    let url = format!("{base}{path}");
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = agent.get(&url).call().unwrap();
        let status = response.status().as_u16();
        let body: Value = response.body_mut().read_json().unwrap_or(Value::Null);
        (status, body)
    })
    .await
    .unwrap()
}

fn key(issue: &str) -> Key {
    Key {
        issue: issue.to_owned(),
        role: "developer".to_owned(),
    }
}

#[tokio::test]
async fn the_factory_says_it_is_up_and_what_it_holds() {
    let served = serve().await;
    assert_eq!(
        get(&served.base, "/api/health").await,
        (200, json!({"status": "ok"}))
    );
    let url = format!("{}/", served.base);
    let (html_status, html_body) = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = agent.get(&url).call().unwrap();
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().unwrap();
        (status, body)
    })
    .await
    .unwrap();
    assert_eq!(html_status, 200);
    assert!(html_body.contains("<title>Jidoka Factory</title>"));
    assert_eq!(get(&served.base, "/api/commands").await, (200, json!([])));

    served
        .store
        .place(&key("i1"), WorkerId("w1".into()), 1)
        .unwrap();
    served
        .store
        .place(&key("i2"), WorkerId("w2".into()), 2)
        .unwrap();
    let (status, commands) = get(&served.base, "/api/commands").await;
    assert_eq!(status, 200);
    assert_eq!(
        commands,
        json!([
            {"id": 1, "issue": "i1", "role": "developer", "worker": "w1"},
            {"id": 2, "issue": "i2", "role": "developer", "worker": "w2"},
        ])
    );

    let events: Vec<Event> = (1..=3)
        .map(|seq| Event {
            seq,
            at: 1_000 + i64::try_from(seq).unwrap(),
            kind: "worker_started".into(),
            body: "{}".into(),
        })
        .collect();
    served.store.accept_events("o1", &events).unwrap();
    let (_, outposts) = get(&served.base, "/api/outposts").await;
    assert_eq!(
        outposts,
        json!([{"id": "o1", "held": 3}, {"id": "o2", "held": 0}])
    );

    let (status, seen) = get(&served.base, "/api/outposts/o1/events?after=1").await;
    assert_eq!(status, 200);
    assert_eq!(
        seen,
        json!([
            {"seq": 2, "at": 1002, "kind": "worker_started", "body": "{}"},
            {"seq": 3, "at": 1003, "kind": "worker_started", "body": "{}"},
        ])
    );
    assert_eq!(
        get(&served.base, "/api/outposts/o1/events")
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        3,
        "after defaults to the start"
    );
    served.task.abort();
}

#[tokio::test]
async fn what_the_factory_holds_inside_is_a_factory_admins_to_see_and_no_one_elses() {
    // No sign-in at all, and a User who is not an admin: neither sees a Command, an Outpost or an Event.
    let nobody = build(false, false).await;
    let member = build(true, false).await;
    for path in ["/api/commands", "/api/outposts", "/api/outposts/o1/events"] {
        assert_eq!(get(&nobody.base, path).await.0, 401, "{path}");
        assert_eq!(get(&member.base, path).await.0, 403, "{path}");
    }
    assert_eq!(get(&nobody.base, "/api/health").await.0, 200);
    nobody.task.abort();
    member.task.abort();
}

#[tokio::test]
async fn an_unknown_outpost_a_bad_cursor_and_a_failing_store_are_answered_as_such() {
    let served = serve().await;
    assert_eq!(
        get(&served.base, "/api/outposts/nobody/events").await.0,
        404
    );
    assert_eq!(
        get(&served.base, "/api/outposts/o1/events?after=soon")
            .await
            .0,
        400
    );
    let (status, document) = get(&served.base, "/api/openapi.json").await;
    assert_eq!(status, 200);
    assert!(document["paths"]["/api/health"].is_object(), "{document}");
    served.task.abort();
}

/// A store that fails every call, and one whose numbers do not fit the contract's.
struct Unwell(bool);

/// A Forge that is there, for what needs one.
struct OneForge;

impl jidoka_auth::ForgeLogin for OneForge {
    fn forges(&self) -> Vec<(String, String)> {
        vec![("gitlab".to_owned(), "gitlab".to_owned())]
    }
    fn authorize_url(&self, _: &str, _: &str, _: &jidoka_auth::Attempt) -> Option<String> {
        Some("https://gitlab.example/authorize".to_owned())
    }
    fn identify(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &jidoka_auth::Attempt,
        _: &str,
    ) -> Result<jidoka_auth::Account, jidoka_auth::LoginFailure> {
        Err(jidoka_auth::LoginFailure::Refused("none".to_owned()))
    }
}

/// A sign-in that knows every request: the first User.
struct Anyone;

impl jidoka_factory_cli::ui::Callers for Anyone {
    fn user<'a>(&'a self, _: &'a http::request::Parts) -> jidoka_factory_cli::ui::CallerFuture<'a> {
        Box::pin(std::future::ready(Some(jidoka_auth::UserId(1))))
    }
}

fn sick() -> jidoka_factory_store::Error {
    jidoka_factory_store::Error::Storage("the disk is gone".to_owned())
}

include!("support/merge_failure.rs");
failing_merges!(Unwell, sick);

impl Store for Unwell {
    fn agent_pins(&self) -> Result<jidoka_factory_store::AgentPins, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_agent_pins(
        &self,
        _: &[jidoka_factory_store::AgentPin],
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn change_settings(
        &self,
        _: &jidoka_factory_store::Settings,
        _: Option<&[jidoka_factory_store::AgentPin]>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::AgentPins, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn advertise(
        &self,
        _: &str,
        _: &jidoka_factory_store::Advertisement,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn place(
        &self,
        _: &Key,
        _: WorkerId,
        _: i64,
    ) -> Result<jidoka_factory_store::CommandId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn supersede(
        &self,
        _: &Key,
        _: WorkerId,
        _: i64,
    ) -> Result<jidoka_factory_store::CommandId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn claimed_target(
        &self,
        _: &WorkerId,
    ) -> Result<Option<jidoka_factory_store::ClaimTarget>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn current_offered(
        &self,
        _: &str,
        _: jidoka_factory_store::CommandId,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn defer_worker_event(&self, _: &str, _: u64) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn deferred_worker_events(
        &self,
        _: &str,
    ) -> Result<Vec<jidoka_factory_store::Event>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn claim_for(
        &self,
        _: &str,
        _: jidoka_factory_store::CommandId,
        _: Option<&jidoka_factory_store::ClaimTarget>,
        _: Option<&str>,
        _: bool,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::Answer>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn adopt_issue(
        &self,
        _: &jidoka_factory_store::Issue,
        _: &str,
        _: WorkerId,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::CommandId>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn commands_after(
        &self,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        if self.0 {
            Ok(vec![jidoka_factory_store::Stored {
                id: jidoka_factory_store::CommandId(u64::MAX),
                key: key("i1"),
                worker: WorkerId("w".into()),
            }])
        } else {
            Err(sick())
        }
    }
    fn superseded_after(
        &self,
        _: u64,
        _: u32,
    ) -> Result<Vec<(u64, WorkerId)>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn accept_events(&self, _: &str, _: &[Event]) -> Result<u64, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn held(&self, _: &str) -> Result<u64, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn events(&self, _: u64, _: u32) -> Result<Vec<Event>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn outpost_events(
        &self,
        _: &str,
        _: u64,
        _: u32,
    ) -> Result<Vec<Event>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn done_decision(&self, _: &str, _: u64) -> Result<Option<bool>, jidoka_factory_store::Error> {
        Err(sick())
    }

    fn course(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::CourseRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn active_courses(
        &self,
    ) -> Result<Vec<(String, jidoka_factory_store::CourseRow)>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn worker_standing(
        &self,
        _: &WorkerId,
    ) -> Result<Option<(Key, bool)>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn worker_outpost(&self, _: &WorkerId) -> Result<Option<String>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn driven(&self, _: &str) -> Result<u64, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn advance(
        &self,
        _: &str,
        _: u64,
        _: Option<&jidoka_factory_store::Advance>,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }

    fn record_change(&self, _: &str, _: &str, _: i64) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn hear(
        &self,
        _: &WorkerId,
        _: i64,
        _: Option<i64>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn unwait(&self, _: &WorkerId, _: i64) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn prepare_worker(
        &self,
        _: &str,
        _: &jidoka_factory_store::Preparation<'_>,
        _: &dyn Fn() -> i64,
    ) -> Result<Option<jidoka_factory_store::PreparationDecision>, jidoka_factory_store::Error>
    {
        Err(sick())
    }
    fn expire_preparations(&self, _: i64) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn current_workers(
        &self,
    ) -> Result<Vec<jidoka_factory_store::Current>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn touch_outpost(&self, _: &str, _: i64, _: i64) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn outpost_contact(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::Contact>, jidoka_factory_store::Error> {
        Err(sick())
    }

    fn available_hosts(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Vec<String>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_kinds(&self, _: &str, _: &[String]) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn kinds(&self, _: &str) -> Result<Vec<String>, jidoka_factory_store::Error> {
        Err(sick())
    }

    fn issue(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::Issue>, jidoka_factory_store::Error> {
        Err(sick())
    }

    fn set_role_setting(
        &self,
        _: &str,
        _: &str,
        _: &jidoka_factory_store::RoleSetting,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn role_setting(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::RoleSetting>, jidoka_factory_store::Error> {
        Err(sick())
    }

    fn set_pipeline(
        &self,
        _: &str,
        _: &str,
        _: Option<&jidoka_domain::pipeline::Pipeline>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pipeline(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_domain::pipeline::Pipeline>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pipeline_names(&self, _: &str) -> Result<Vec<String>, jidoka_factory_store::Error> {
        Err(sick())
    }
}

#[tokio::test]
async fn a_store_that_fails_or_does_not_fit_is_a_server_error() {
    for numbers in [false, true] {
        let ui = Ui::new(Arc::new(Unwell(numbers)), BTreeSet::from(["o1".to_owned()]))
            .signed_in_by(Arc::new(Anyone), vec![])
            .at_origin("https://factory.example")
            .forges_by(Arc::new(OneForge));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = ui.router();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        assert_eq!(get(&base, "/api/commands").await.0, 500);
        assert_eq!(get(&base, "/api/outposts").await.0, 500);
        assert_eq!(get(&base, "/api/outposts/o1/events").await.0, 500);
        assert_eq!(get(&base, "/api/health").await.0, 200);
        // A signed-in User whose Access cannot be looked up is a server error, whether the store fails or gives way.
        assert_eq!(get(&base, "/api/projects/p/failures").await.0, 500);
        // A first sign-in whose attempt cannot be kept, or taken, is a server error too.
        assert_eq!(get(&base, "/api/sign-in/gitlab/start").await.0, 500);
        task.abort();
    }
}

#[tokio::test]
async fn serve_runs_the_ui_api_next_to_the_link_until_it_is_stopped() {
    use clap::Parser as _;
    use jidoka_factory_cli::app::{Cli, run};

    let dir = std::env::temp_dir().join(format!("jidoka-serve-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let arguments = vec![
        "jidoka-factory".to_owned(),
        "--db".to_owned(),
        dir.join("factory.db").display().to_string(),
        "--secret-seed".to_owned(),
        SEED.to_owned(),
        "--bind".to_owned(),
        "127.0.0.1:0".to_owned(),
        "--http".to_owned(),
        format!("127.0.0.1:{port}"),
    ];
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        run(Cli::parse_from(arguments), async {
            drop(stopped.await);
        })
        .await
        .unwrap();
    });
    let base = format!("http://127.0.0.1:{port}");
    let mut up = false;
    for _ in 0..2000 {
        let attempt = tokio::task::spawn_blocking({
            let url = format!("{base}/api/health");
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
    stop.send(()).unwrap();
    serving.await.unwrap();
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn the_commands_are_listed_whole_however_many_pages_they_take() {
    let served = serve().await;
    for number in 0..1001 {
        served
            .store
            .place(
                &key(&format!("i{number}")),
                WorkerId(format!("w{number}")),
                1,
            )
            .unwrap();
    }
    let (status, commands) = get(&served.base, "/api/commands").await;
    assert_eq!(status, 200);
    assert_eq!(commands.as_array().unwrap().len(), 1001);
    served.task.abort();
}

impl jidoka_factory_store::Messages for Unwell {
    fn send_request(
        &self,
        _: &str,
        _: jidoka_factory_store::Sender,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn send_handoff(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn send_handoff_for_head(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn record_checks_awaiting_approval(
        &self,
        _: &str,
        _: &str,
        _: &[String],
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn send_notice(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn send_input(
        &self,
        _: &str,
        _: jidoka_factory_store::Inbox,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn send_reply(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn escalate(
        &self,
        _: jidoka_factory_store::MessageId,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn follow_up(
        &self,
        _: jidoka_factory_store::MessageId,
        _: Option<jidoka_auth::UserId>,
        _: &str,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn reply_for_head(
        &self,
        _: jidoka_factory_store::MessageId,
        _: jidoka_factory_store::Replier,
        _: Option<jidoka_auth::UserId>,
        _: Option<&str>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Replied, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn message_extras(
        &self,
        _: jidoka_factory_store::MessageId,
    ) -> Result<jidoka_factory_store::MessageExtras, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn reply(
        &self,
        _: jidoka_factory_store::MessageId,
        _: jidoka_factory_store::Replier,
        _: Option<jidoka_auth::UserId>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Replied, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn decide(
        &self,
        _: jidoka_factory_store::MessageId,
        _: &jidoka_factory_store::Advance,
        _: jidoka_factory_store::Replier,
        _: Option<jidoka_auth::UserId>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Replied, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn message(
        &self,
        _: jidoka_factory_store::MessageId,
    ) -> Result<Option<jidoka_factory_store::Message>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn inbox(
        &self,
        _: Option<&str>,
        _: &jidoka_factory_store::Inbox,
        _: bool,
        _: jidoka_factory_store::MessageId,
        _: u32,
    ) -> Result<
        Vec<(
            jidoka_factory_store::MessageId,
            jidoka_factory_store::Message,
        )>,
        jidoka_factory_store::Error,
    > {
        Err(sick())
    }
}

impl jidoka_factory_store::Failures for Unwell {
    fn provisioning_failure(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::FailureId>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn report_failure(
        &self,
        _: &str,
        _: &jidoka_factory_store::Subject,
        _: &[String],
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Reported, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn resolve_failure(
        &self,
        _: jidoka_factory_store::FailureId,
        _: jidoka_factory_store::Resolution,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn failure(
        &self,
        _: jidoka_factory_store::FailureId,
    ) -> Result<Option<jidoka_factory_store::Failure>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn failures(
        &self,
        _: Option<&str>,
        _: bool,
        _: jidoka_factory_store::FailureId,
        _: u32,
    ) -> Result<
        Vec<(
            jidoka_factory_store::FailureId,
            jidoka_factory_store::Failure,
        )>,
        jidoka_factory_store::Error,
    > {
        Err(sick())
    }
    fn project_failures(
        &self,
        _: &str,
        _: bool,
        _: jidoka_factory_store::FailureId,
        _: u32,
    ) -> Result<
        Vec<(
            jidoka_factory_store::FailureId,
            jidoka_factory_store::Failure,
        )>,
        jidoka_factory_store::Error,
    > {
        Err(sick())
    }
}

impl jidoka_factory_store::People for Unwell {
    fn directory(
        &self,
        _: &jidoka_factory_store::Admins,
    ) -> Result<jidoka_factory_store::Directory, jidoka_factory_store::Error> {
        // A store whose call does not finish, which is another way for it to fail.
        assert!(!self.0, "the store gave way");
        Err(sick())
    }
    fn change_directory(
        &self,
        _: &jidoka_factory_store::Admins,
        _: i64,
        _: &str,
        _: &mut dyn FnMut(
            &mut jidoka_factory_store::Directory,
        ) -> Result<(), jidoka_factory_store::AccessRefusal>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn register_passkey(
        &self,
        _: &jidoka_factory_store::Admins,
        _: i64,
        _: jidoka_auth::UserId,
        _: &[u8],
        _: &str,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn passkey_records(
        &self,
        _: jidoka_auth::UserId,
    ) -> Result<Vec<(Vec<u8>, String)>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn update_passkey_record(&self, _: &[u8], _: &str) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::Enrolments for Unwell {
    fn create_enrolment(
        &self,
        _: &str,
        _: jidoka_auth::UserId,
        _: &[u8; 32],
        _: i64,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn list_enrolments(
        &self,
        _: Option<jidoka_auth::UserId>,
        _: i64,
    ) -> Result<Vec<jidoka_factory_store::Enrolment>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn cancel_enrolment(
        &self,
        _: &str,
        _: jidoka_auth::UserId,
        _: bool,
        _: i64,
    ) -> Result<jidoka_factory_store::CancelEnrolment, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn redeem_enrolment(
        &self,
        _: &jidoka_factory_store::Admins,
        _: &str,
        _: &[u8; 32],
        _: i64,
    ) -> Result<
        Result<jidoka_auth::UserId, jidoka_factory_store::EnrolRefusal>,
        jidoka_factory_store::Error,
    > {
        Err(sick())
    }
    fn record_enrolment_refusal(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn count_enrolment_refusals(&self, _: i64) -> Result<u32, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn reregister_outpost(&self, _: &str, _: i64) -> Result<u64, jidoka_factory_store::Error> {
        Err(sick())
    }
}

#[tokio::test]
async fn without_a_sign_in_nothing_that_needs_access_is_answered() {
    let served = build(false, false).await;
    assert_eq!(
        get(&served.base, "/api/projects/widgets/failures").await.0,
        401
    );
    assert_eq!(
        get(&served.base, "/api/outposts/o1/inbox/messages").await.0,
        401
    );
}

impl jidoka_factory_store::Findings for Unwell {
    fn record_finding(
        &self,
        _: &jidoka_factory_store::NewFinding,
        _: i64,
    ) -> Result<u64, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn open_findings(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<Vec<jidoka_factory_store::StoredFinding>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn update_finding(
        &self,
        _: u64,
        _: jidoka_domain::finding::FindingStatus,
        _: u32,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn close_non_blocking(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<usize, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_review_head(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn review_head(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ReviewHead>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn record_post_merge_actions(
        &self,
        _: &str,
        _: &[jidoka_domain::finding::PostMergeAction],
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn post_merge_actions(
        &self,
        _: &str,
    ) -> Result<Vec<jidoka_domain::finding::PostMergeAction>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn advance_with_findings(
        &self,
        _: &str,
        _: u64,
        _: Option<&jidoka_factory_store::Advance>,
        _: Option<&jidoka_factory_store::FindingsCommit>,
        _: Option<jidoka_factory_store::OutpostPlacement<'_>>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::Quotas for Unwell {
    fn set_capabilities(
        &self,
        _: &str,
        _: &[jidoka_domain::strategy::Capability],
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(jidoka_factory_store::Error::Storage("down".to_owned()))
    }
    fn capabilities(
        &self,
    ) -> Result<Vec<jidoka_domain::strategy::Capability>, jidoka_factory_store::Error> {
        Err(jidoka_factory_store::Error::Storage("down".to_owned()))
    }
    fn upsert_quotas(
        &self,
        _: &[jidoka_domain::strategy::QuotaReport],
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(jidoka_factory_store::Error::Storage("down".to_owned()))
    }
    fn quotas(
        &self,
    ) -> Result<
        std::collections::BTreeMap<
            jidoka_domain::strategy::SubscriptionId,
            jidoka_domain::strategy::QuotaReport,
        >,
        jidoka_factory_store::Error,
    > {
        Err(jidoka_factory_store::Error::Storage("down".to_owned()))
    }
}

impl jidoka_factory_store::Intents for Unwell {
    fn record_intent(
        &self,
        _: &jidoka_factory_store::ForgeIntent,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn intent_by_id(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ForgeIntent>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pending_intents(
        &self,
        _: &str,
    ) -> Result<Vec<jidoka_factory_store::ForgeIntent>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn complete_intent(&self, _: &str, _: i64) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::SignIns for Unwell {
    fn sign_in(
        &self,
        _: &jidoka_auth::SignInId,
        _: jidoka_auth::UserId,
        _: jidoka_auth::Method,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn look_up_sign_in(
        &self,
        _: &jidoka_auth::SignInId,
        _: i64,
        _: jidoka_auth::Lifetime,
    ) -> Result<Option<jidoka_auth::UserId>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn sign_out(
        &self,
        _: &jidoka_auth::SignInId,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn sweep_sign_ins(
        &self,
        _: i64,
        _: jidoka_auth::Lifetime,
    ) -> Result<usize, jidoka_factory_store::Error> {
        assert!(!self.0, "the store gave way");
        Err(sick())
    }
    fn sign_ins_of(
        &self,
        _: jidoka_auth::UserId,
    ) -> Result<Vec<(jidoka_auth::SignInId, jidoka_auth::SignIn)>, jidoka_factory_store::Error>
    {
        Err(sick())
    }
}

impl jidoka_factory_store::Pendings for Unwell {
    fn keep_pending(
        &self,
        _: &jidoka_auth::PendingId,
        _: &jidoka_auth::Pending,
    ) -> Result<(), jidoka_factory_store::Error> {
        assert!(!self.0, "the store gave way");
        Err(sick())
    }
    fn take_pending(
        &self,
        _: &jidoka_auth::PendingId,
        _: &str,
        _: i64,
    ) -> Result<Option<String>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn sweep_pendings(&self, _: i64) -> Result<usize, jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::Registry for Unwell {
    fn keep_secret(
        &self,
        _: &str,
        _: &jidoka_factory_store::Sealed,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn settings(&self) -> Result<jidoka_factory_store::Settings, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_settings(
        &self,
        _: &jidoka_factory_store::Settings,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn sign_in_forges(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn forge_identities(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeIdentity>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn has_sign_in_forge_history(&self) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_sign_in_forge(
        &self,
        _: &jidoka_factory_store::ForgeRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn remove_sign_in_forge(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn projects(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ProjectRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_project(
        &self,
        _: &jidoka_factory_store::ProjectRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn remove_project(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn secret(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::Sealed>, jidoka_factory_store::Error> {
        Err(sick())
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
        Err(sick())
    }
}

#[tokio::test]
async fn what_has_ended_is_swept_and_a_sweep_that_fails_or_gives_way_is_logged_and_goes_on() {
    use jidoka_auth::{Method, Pending, PendingId, SignInId, UserId};
    use jidoka_factory_cli::app::sweep_once;
    use jidoka_factory_store::{Dynamic, Pendings, SignIns};

    let store = Arc::new(Dynamic::new(
        jidoka_factory_store_sqlite::Sqlite::memory().unwrap(),
    ));
    // A sign-in that ended long ago and an attempt that did, and one of each that has not.
    let now = jidoka_factory_cli::clock::now_ms();
    store
        .sign_in(&SignInId("old".into()), UserId(1), Method::Forge, 1)
        .unwrap();
    store
        .sign_in(&SignInId("new".into()), UserId(1), Method::Forge, now)
        .unwrap();
    let pending = |expires| Pending {
        kind: "forge-sign-in".into(),
        payload: String::new(),
        expires,
    };
    store
        .keep_pending(&PendingId("old".into()), &pending(1))
        .unwrap();
    store
        .keep_pending(&PendingId("new".into()), &pending(now + 1_000_000))
        .unwrap();
    sweep_once(&store).await;
    assert_eq!(store.sign_ins_of(UserId(1)).unwrap().len(), 1);
    assert_eq!(
        store
            .take_pending(&PendingId("old".into()), "forge-sign-in", 0)
            .unwrap(),
        None
    );
    assert!(
        store
            .take_pending(&PendingId("new".into()), "forge-sign-in", 0)
            .unwrap()
            .is_some()
    );
    // A store that fails, and one that gives way, are logged.
    sweep_once(&Arc::new(Dynamic::new(Unwell(false)))).await;
    sweep_once(&Arc::new(Dynamic::new(Unwell(true)))).await;
}

#[tokio::test]
async fn the_registered_outposts_are_read_again_and_a_store_that_fails_or_gives_way_leaves_them_as_they_were()
 {
    use jidoka_factory_cli::app::keep_outposts;
    use jidoka_factory_cli::outposts::Outposts;
    use jidoka_factory_store::{Dynamic, People as _};

    let outposts = Outposts::fixed(["kept".to_owned()]);
    // A store that fails, and one that gives way, are logged, and what was there stays.
    keep_outposts(&Arc::new(Dynamic::new(Unwell(false))), &[], &outposts).await;
    keep_outposts(&Arc::new(Dynamic::new(Unwell(true))), &[], &outposts).await;
    assert_eq!(outposts.ids(), ["kept"]);
    assert!(outposts.contains("kept") && !outposts.contains("other"));

    // A store that works says which Outposts a User registered, and no others.
    let store = Arc::new(Dynamic::new(
        jidoka_factory_store_sqlite::Sqlite::memory().unwrap(),
    ));
    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let root = jidoka_auth::Account {
        forge: "gitlab".to_owned(),
        id: "1".to_owned(),
        username: "root".to_owned(),
    };
    store
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let user = directory.forge_sign_in(&root, 1)?;
            directory.register_outpost(user, "o1")
        })
        .unwrap();
    keep_outposts(&store, &admins, &outposts).await;
    assert_eq!(outposts.ids(), ["o1"]);
}

impl jidoka_factory_store::Fleet for Unwell {
    fn set_hosts(&self, _: &str, _: &[(String, u32)]) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn hosts(&self) -> Result<Vec<jidoka_factory_store::HostRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_hosts_with_vitals(
        &self,
        _: &str,
        _: &[(String, u32, Option<jidoka_factory_store::HostVitals>)],
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn set_fault(
        &self,
        _: &str,
        _: &str,
        _: Option<i64>,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn bind(
        &self,
        _: &jidoka_factory_store::WorkerId,
        _: &str,
        _: &str,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn adopt_placed_issue(
        &self,
        _: &jidoka_factory_store::Issue,
        _: &str,
        _: &jidoka_factory_store::WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::CommandId>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn replace_on_host(
        &self,
        _: &jidoka_factory_store::Key,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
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
        Err(sick())
    }
    fn bound(&self) -> Result<Vec<jidoka_factory_store::Bound>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn commands_for(
        &self,
        _: &str,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pending_project_commands(
        &self,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn routed_to(
        &self,
        _: jidoka_factory_store::CommandId,
    ) -> Result<Option<String>, jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::Usage for Unwell {
    fn record_usage(
        &self,
        _: &str,
        _: u64,
        _: &jidoka_domain::usage::UsageRecord,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn usage_records(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<jidoka_domain::usage::UsageRecord>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn placed_workers(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<jidoka_domain::usage::WorkerMeta>, jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::Updates for Unwell {
    fn record_outpost_version(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn outpost_versions(
        &self,
    ) -> Result<Vec<jidoka_factory_store::OutpostVersionRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn request_update(
        &self,
        _: &jidoka_factory_store::NewUpdateRequest,
    ) -> Result<jidoka_factory_store::UpdateQueued, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pending_update_for_outpost(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::UpdateRequestRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pending_update_for_factory(
        &self,
    ) -> Result<Option<jidoka_factory_store::UpdateRequestRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn mark_update_in_progress(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn complete_update(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn fail_update(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn list_updates(
        &self,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::UpdateRequestRow>, jidoka_factory_store::Error> {
        Err(sick())
    }
}

impl jidoka_factory_store::Managers for Unwell {
    fn live_requests(
        &self,
        _: i64,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn end_request(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn open_request(
        &self,
        _: &jidoka_factory_store::ManagerRequest,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(sick())
    }
    fn manager_request(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn pending_requests(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn answer_request(
        &self,
        _: &str,
        _: Option<jidoka_auth::UserId>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn issue_token(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(sick())
    }
    fn manager_of(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::Manager>, jidoka_factory_store::Error> {
        Err(sick())
    }
}
