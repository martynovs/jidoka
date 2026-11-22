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
    fn read(&self, project: &str, path: &str) -> Option<String> {
        (project == "widgets" && path == ROLES_FILE)
            .then(|| self.0.lock().unwrap().clone())
            .flatten()
    }
}

fn setting(section: Option<&str>, kind: Option<&str>) -> RoleSetting {
    RoleSetting {
        section: section.map(str::to_owned),
        kind: kind.map(str::to_owned),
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
    *repo.0.lock().unwrap() = Some(r#"{"developer": {"section": "repository"}}"#.to_owned());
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
        "not json",
        "[1, 2]",
        r#"{"developer": "text"}"#,
        r#"{"developer": {"section": 3, "kind": []}}"#,
        r#"{"reviewer": {"section": "for another Role"}}"#,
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
