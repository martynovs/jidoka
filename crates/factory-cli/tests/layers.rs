//! The layers of the configuration of a Role: the default in the code, the global default, the Project's file in its repository and the
//! Project's override, the highest that says a setting winning, each setting on its own.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Mutex;

use jidoka_domain::agent::AgentKind;
use jidoka_factory_cli::layers::{Files, NoFiles, ROLES_FILE, project_of, resolve};
use jidoka_factory_store::{GLOBAL, RoleSetting, Store, project_scope};
use jidoka_factory_store_sqlite::Sqlite;

/// A repository with one file, that of the Project `widgets`.
struct Repo(Mutex<Option<String>>);

impl Files for Repo {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        Ok((project == "widgets" && path == ROLES_FILE)
            .then(|| self.0.lock().unwrap().clone())
            .flatten())
    }
}

fn setting(section: Option<&str>, kind: Option<&str>) -> RoleSetting {
    RoleSetting {
        section: section.map(str::to_owned),
        kind: kind.map(str::to_owned),
        ..Default::default()
    }
}

#[test]
fn a_role_with_nothing_said_is_what_the_code_says() {
    let store = Sqlite::memory().unwrap();
    let resolved = resolve(&store, &NoFiles, "widgets#1", "developer").unwrap();
    assert!(resolved.section.starts_with("Do the work in your Worktree"));
    assert_eq!(resolved.kind, AgentKind::ClaudeCode);
    let stranger = resolve(&store, &NoFiles, "widgets#1", "ui_reviewer").unwrap();
    assert!(stranger.section.starts_with("Do the work of your Role"));
}

#[test]
fn each_layer_wins_over_the_ones_below_it() {
    let store = Sqlite::memory().unwrap();
    let repo = Repo(Mutex::new(None));
    let section = |store: &Sqlite, repo: &Repo| {
        resolve(store, repo, "widgets#1", "developer")
            .unwrap()
            .section
    };
    store
        .set_role_setting(GLOBAL, "developer", &setting(Some("global"), None))
        .unwrap();
    assert_eq!(section(&store, &repo), "global");
    *repo.0.lock().unwrap() = Some("[developer]\nsection = \"repository\"".to_owned());
    assert_eq!(
        section(&store, &repo),
        "repository",
        "the repository over the global default"
    );
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &setting(Some("override"), None),
        )
        .unwrap();
    assert_eq!(
        section(&store, &repo),
        "override",
        "the Project's override over its repository"
    );
    // Another Project's override, and another Project's repository, are not this Project's.
    assert_eq!(
        resolve(&store, &repo, "gadgets#1", "developer")
            .unwrap()
            .section,
        "global"
    );
}

#[test]
fn a_layer_that_says_only_the_kind_leaves_the_section_to_the_layers_below() {
    let store = Sqlite::memory().unwrap();
    store
        .set_role_setting(
            GLOBAL,
            "developer",
            &setting(Some("global"), Some("claude-code")),
        )
        .unwrap();
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &setting(None, Some("codex")),
        )
        .unwrap();
    let resolved = resolve(&store, &NoFiles, "widgets#1", "developer").unwrap();
    assert_eq!(resolved.section, "global");
    assert_eq!(resolved.kind, AgentKind::Codex);
}

#[test]
fn a_kind_the_factory_does_not_know_is_said_by_no_layer() {
    let store = Sqlite::memory().unwrap();
    store
        .set_role_setting(GLOBAL, "developer", &setting(None, Some("pi")))
        .unwrap();
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &setting(None, Some("gemini")),
        )
        .unwrap();
    assert_eq!(
        resolve(&store, &NoFiles, "widgets#1", "developer")
            .unwrap()
            .kind,
        AgentKind::Pi,
        "the next layer down says"
    );
}

#[test]
fn a_file_that_is_not_what_it_should_be_says_nothing() {
    let store = Sqlite::memory().unwrap();
    for text in [
        "not toml",
        "[1, 2]",
        "developer = \"text\"",
        "[developer]\nsection = 3\nkind = []",
        "[reviewer]\nsection = \"for another Role\"",
    ] {
        let repo = Repo(Mutex::new(Some(text.to_owned())));
        let resolved = resolve(&store, &repo, "widgets#1", "developer").unwrap();
        assert!(
            resolved.section.starts_with("Do the work in your Worktree"),
            "{text}"
        );
    }
}

#[test]
fn an_issue_with_no_project_has_only_the_global_and_the_code() {
    let store = Sqlite::memory().unwrap();
    store
        .set_role_setting(GLOBAL, "developer", &setting(Some("global"), None))
        .unwrap();
    assert_eq!(
        resolve(&store, &NoFiles, "no-project", "developer")
            .unwrap()
            .section,
        "global"
    );
    assert_eq!(project_of("widgets#12"), Some("widgets"));
    assert_eq!(project_of("a#b#3"), Some("a#b"));
    assert_eq!(project_of("none"), None);
}

#[test]
fn a_section_with_nothing_in_it_is_no_section() {
    let store = Sqlite::memory().unwrap();
    store
        .set_role_setting(GLOBAL, "developer", &setting(Some("global"), None))
        .unwrap();
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &setting(Some("  \n"), None),
        )
        .unwrap();
    assert_eq!(
        resolve(&store, &NoFiles, "widgets#1", "developer")
            .unwrap()
            .section,
        "global"
    );
}

#[test]
fn a_file_that_could_not_be_read_stops_the_layers_and_one_too_long_says_nothing() {
    use jidoka_factory_cli::layers::{LayerError, MAX_FILE};
    struct Down(Result<Option<String>, String>);
    impl Files for Down {
        fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
            self.0.clone()
        }
    }
    let store = Sqlite::memory().unwrap();
    let down = Down(Err("no answer".to_owned()));
    assert!(matches!(
        resolve(&store, &down, "widgets#1", "developer"),
        Err(LayerError::Files(_))
    ));
    assert!(
        resolve(&store, &down, "no-project", "developer").is_ok(),
        "no Project, no repository to ask"
    );
    let huge = Down(Ok(Some(format!(
        "[developer]\nsection = \"{}\"",
        "x".repeat(MAX_FILE)
    ))));
    let resolved = resolve(&store, &huge, "widgets#1", "developer").unwrap();
    assert!(resolved.section.starts_with("Do the work in your Worktree"));
    // A failure of the Forge is told as a failure of the store to whoever asks for a Brief.
    let error: jidoka_factory_store::Error = LayerError::Files("no answer".to_owned()).into();
    assert!(error.to_string().contains("could not be read"));
}

#[test]
fn a_store_that_fails_is_a_failure_of_the_layers_and_is_told_as_it_was() {
    use jidoka_factory_cli::layers::LayerError;
    let dir = std::env::temp_dir().join(format!("jidoka-layers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("factory.db");
    let store = Sqlite::open(&file).unwrap();
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("DROP TABLE role_settings;")
        .unwrap();
    let failure = resolve(&store, &NoFiles, "widgets#1", "developer").unwrap_err();
    assert!(matches!(failure, LayerError::Store(_)));
    let text = failure.to_string();
    assert!(text.contains("storage"), "{text}");
    let back: jidoka_factory_store::Error = failure.into();
    assert!(
        matches!(back, jidoka_factory_store::Error::Storage(_)),
        "{back}"
    );
    drop(std::fs::remove_dir_all(dir));
}

fn limits(silent_after: Option<u32>, wait: Option<u32>) -> RoleSetting {
    RoleSetting {
        silent_after,
        wait,
        ..RoleSetting::default()
    }
}

#[test]
fn how_long_a_worker_may_be_silent_and_wait_are_the_highest_layers_and_default_to_the_factorys() {
    use jidoka_factory_cli::silence::{LIMIT, WAIT};

    let store = Sqlite::memory().unwrap();
    let repo = Repo(Mutex::new(None));
    let of = |store: &Sqlite, repo: &Repo| {
        let resolved = resolve(store, repo, "widgets#1", "developer").unwrap();
        (resolved.silent_after, resolved.wait)
    };
    assert_eq!(of(&store, &repo), (LIMIT, WAIT));
    // Each limit is said on its own by the highest layer that says it.
    store
        .set_role_setting(GLOBAL, "developer", &limits(Some(10), Some(120)))
        .unwrap();
    assert_eq!(of(&store, &repo), (10 * 60_000, 120 * 60_000));
    *repo.0.lock().unwrap() = Some("[developer]\nsilent_after = 20".to_owned());
    assert_eq!(of(&store, &repo), (20 * 60_000, 120 * 60_000));
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &limits(None, Some(5)),
        )
        .unwrap();
    assert_eq!(of(&store, &repo), (20 * 60_000, 5 * 60_000));
    // Another Role, and another Project, have their own.
    assert_eq!(
        resolve(&store, &repo, "widgets#1", "reviewer")
            .unwrap()
            .silent_after,
        LIMIT
    );
    assert_eq!(
        resolve(&store, &repo, "gadgets#1", "developer")
            .unwrap()
            .wait,
        120 * 60_000
    );
}

#[test]
fn a_limit_that_is_not_from_a_minute_to_a_week_is_said_by_no_layer() {
    use jidoka_factory_cli::layers::MAX_MINUTES;
    use jidoka_factory_cli::silence::LIMIT;

    let store = Sqlite::memory().unwrap();
    store
        .set_role_setting(GLOBAL, "developer", &limits(Some(15), None))
        .unwrap();
    for wrong in [
        "[developer]\nsilent_after = 0".to_owned(),
        format!("[developer]\nsilent_after = {}", MAX_MINUTES + 1),
        "[developer]\nsilent_after = -3".to_owned(),
        "[developer]\nsilent_after = \"soon\"".to_owned(),
        "[developer]\nsilent_after = 1.5".to_owned(),
        "[developer]\nsilent_after = 99999999999".to_owned(),
    ] {
        let repo = Repo(Mutex::new(Some(wrong.clone())));
        assert_eq!(
            resolve(&store, &repo, "widgets#1", "developer")
                .unwrap()
                .silent_after,
            15 * 60_000,
            "{wrong}: the layer below says"
        );
    }
    // One a layer of the database holds that is out of range is no limit either.
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &limits(Some(0), None),
        )
        .unwrap();
    store
        .set_role_setting(GLOBAL, "developer", &RoleSetting::default())
        .unwrap();
    assert_eq!(
        resolve(&store, &NoFiles, "widgets#1", "developer")
            .unwrap()
            .silent_after,
        LIMIT
    );
}

/// A repository that counts how often it is asked, and whose file is what `says` holds.
struct Asked {
    times: std::sync::atomic::AtomicUsize,
    says: Mutex<Result<Option<String>, String>>,
}

impl Files for Asked {
    fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
        self.times.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.says
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[test]
fn a_file_is_asked_of_the_repository_once_in_the_while_it_is_remembered_and_what_failed_is_asked_again()
 {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use jidoka_factory_cli::layers::Remembered;

    let repo = Arc::new(Asked {
        times: 0.into(),
        says: Mutex::new(Err("the Forge did not answer".to_owned())),
    });
    let remembered = Remembered::new(
        Arc::clone(&repo) as Arc<dyn Files>,
        Duration::from_secs(600),
    );
    // What the Forge did not answer is not remembered.
    assert_eq!(
        remembered.read("widgets", ROLES_FILE),
        Err("the Forge did not answer".to_owned())
    );
    assert_eq!(
        remembered.read("widgets", ROLES_FILE),
        Err("the Forge did not answer".to_owned())
    );
    assert_eq!(repo.times.load(Ordering::SeqCst), 2);
    // What it answered is, even when there is no such file; each file of each Project on its own.
    *repo.says.lock().unwrap() = Ok(None);
    assert_eq!(remembered.read("widgets", ROLES_FILE), Ok(None));
    *repo.says.lock().unwrap() = Ok(Some("{}".to_owned()));
    assert_eq!(remembered.read("widgets", ROLES_FILE), Ok(None));
    assert_eq!(repo.times.load(Ordering::SeqCst), 3);
    assert_eq!(
        remembered.read("gadgets", ROLES_FILE),
        Ok(Some("{}".to_owned()))
    );
    assert_eq!(repo.times.load(Ordering::SeqCst), 4);

    // For no time at all it remembers nothing.
    let forgetful = Remembered::new(Arc::clone(&repo) as Arc<dyn Files>, Duration::ZERO);
    forgetful.read("widgets", ROLES_FILE).unwrap();
    assert_eq!(
        forgetful.read("widgets", ROLES_FILE),
        Ok(Some("{}".to_owned()))
    );
    assert_eq!(repo.times.load(Ordering::SeqCst), 6);
}

#[test]
fn how_long_after_the_fault_of_a_host_a_role_places_work_and_stays_are_the_highest_layers_and_never_cross()
 {
    use jidoka_factory_cli::hosts::{FAST, SLOW};

    let store = Sqlite::memory().unwrap();
    let repo = Repo(Mutex::new(None));
    let of = |store: &Sqlite, repo: &Repo| {
        let resolved = resolve(store, repo, "widgets#1", "developer").unwrap();
        (resolved.fast_after, resolved.slow_after)
    };
    let thresholds = |fast_after, slow_after| RoleSetting {
        fast_after,
        slow_after,
        ..RoleSetting::default()
    };
    assert_eq!(of(&store, &repo), (FAST, SLOW));
    // Each is said on its own by the highest layer that says it, and the repository's file says them too.
    store
        .set_role_setting(GLOBAL, "developer", &thresholds(Some(2), Some(30)))
        .unwrap();
    assert_eq!(of(&store, &repo), (2 * 60_000, 30 * 60_000));
    *repo.0.lock().unwrap() = Some("[developer]\nfast_after = 4".to_owned());
    assert_eq!(of(&store, &repo), (4 * 60_000, 30 * 60_000));
    // A slow threshold before the fast one is the fast one: a Worker does not stay longer than work is placed.
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &thresholds(None, Some(1)),
        )
        .unwrap();
    assert_eq!(of(&store, &repo), (4 * 60_000, 4 * 60_000));
    // What is not from a minute to a week is said by no layer.
    *repo.0.lock().unwrap() = Some("[developer]\nfast_after = 0\nslow_after = 99999999".to_owned());
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &RoleSetting::default(),
        )
        .unwrap();
    assert_eq!(of(&store, &repo), (2 * 60_000, 30 * 60_000));
}

#[test]
fn roles_toml_parses_model_effort_subscription_and_strategy_candidates() {
    use jidoka_domain::strategy::SubscriptionId;

    let store = Sqlite::memory().unwrap();
    let files = Repo(Mutex::new(Some(
        r#"
[developer]
kind = "codex"
model = "gpt-5"
effort = "high"
subscription = "sub-codex"

[[developer.candidates]]
kind = "codex"
model = "gpt-5"
effort = "high"
subscription = "sub-codex"
max_utilization_pct = 85

[[developer.candidates]]
kind = "pi"
model = "gemini-neon"
effort = "medium"
subscription = "sub-agy"
"#
        .to_owned(),
    )));
    let resolved = resolve(&store, &files, "widgets#1", "developer").unwrap();
    assert_eq!(resolved.kind, AgentKind::Codex);
    assert_eq!(resolved.model.as_deref(), Some("gpt-5"));
    assert_eq!(resolved.effort.as_deref(), Some("high"));
    assert_eq!(resolved.subscription.as_deref(), Some("sub-codex"));
    assert_eq!(resolved.candidates.len(), 2);
    assert_eq!(resolved.candidates[0].max_utilization_pct, 85);
    assert_eq!(
        resolved.candidates[1].subscription,
        Some(SubscriptionId::new("sub-agy"))
    );
    assert_eq!(resolved.candidates[1].max_utilization_pct, 90);
}

#[test]
fn project_candidates_override_disables_repository_rotation() {
    use jidoka_domain::strategy::CandidateOrder;
    use jidoka_factory_store::RoleCandidate;

    let store = Sqlite::memory().unwrap();
    let files = Repo(Mutex::new(Some(
        "[developer]\nrotation = \"issue\"\n".to_owned(),
    )));
    // Project override without candidates preserves repository rotation.
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &RoleSetting {
                kind: Some("codex".to_owned()),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    assert_eq!(
        resolve(&store, &files, "widgets#1", "developer")
            .unwrap()
            .rotation,
        CandidateOrder::RotateByIssue
    );
    // Project override with explicit candidates disables repository rotation.
    store
        .set_role_setting(
            &project_scope("widgets"),
            "developer",
            &RoleSetting {
                candidates: Some(vec![RoleCandidate {
                    kind: "codex".to_owned(),
                    model: "gpt-6.2-sol".to_owned(),
                    effort: None,
                    subscription: None,
                    max_utilization_pct: None,
                }]),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    assert_eq!(
        resolve(&store, &files, "widgets#1", "developer")
            .unwrap()
            .rotation,
        CandidateOrder::Ordered
    );
}
