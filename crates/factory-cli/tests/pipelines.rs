//! The Pipelines of an issue by the layers of the configuration, and the JSON a layer writes them in.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Mutex;

use jidoka_domain::pipeline::dev;
use jidoka_factory_cli::layers::{Files, NoFiles};
use jidoka_factory_cli::pipelines::{PIPELINES_FILE, built_in, names, parse, resolve};
use jidoka_factory_store::{GLOBAL, Store, project_scope};
use jidoka_factory_store_sqlite::Sqlite;

const DOCS: &str = r#"[[steps]]
name = "write"
role = "writer"
routes = { written = "publish" }

[[steps]]
name = "publish"
role = "merger"
ends = ["published"]
"#;

/// The same Pipeline as a Project's repository holds it, named `docs`.
const DOCS_FILE: &str = r#"[[docs.steps]]
name = "write"
role = "writer"
routes = { written = "publish" }

[[docs.steps]]
name = "publish"
role = "merger"
ends = ["published"]
"#;

/// A repository with one file, that of the Project `widgets`.
struct Repo(Mutex<Option<String>>);

impl Files for Repo {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        Ok((project == "widgets" && path == PIPELINES_FILE)
            .then(|| self.0.lock().unwrap().clone())
            .flatten())
    }
}

#[test]
fn evidence_lookup_distinguishes_an_unscoped_issue_from_an_unreachable_project() {
    use jidoka_factory_cli::layers::LayerError;
    use jidoka_factory_cli::pipelines::step_evidence;
    struct Offline;
    impl Files for Offline {
        fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
            Err("Forge offline".to_owned())
        }
    }
    assert!(matches!(
        step_evidence(&Offline, "local", "dev", "develop"),
        Ok(None)
    ));
    assert!(matches!(
        step_evidence(&Offline, "p#1", "dev", "develop"),
        Err(LayerError::Files(why)) if why == "Forge offline"
    ));
}

#[test]
fn the_code_has_the_dev_pipeline_and_a_pipeline_is_read_from_toml() {
    assert_eq!(built_in()["dev"], dev());
    let docs = parse(DOCS).unwrap();
    assert_eq!(docs.steps().count(), 2);
    assert_eq!(docs.role_of(docs.first_step()), Some("writer"));
    assert!(!docs.has_factory_merge());

    let store = Sqlite::memory().unwrap();
    let repo = Repo(Mutex::new(Some(
        include_str!("../../../.jidoka/pipelines.toml").replace("[dev.", "[configured."),
    )));
    assert_eq!(
        resolve(&store, &repo, "widgets#1", "configured").unwrap(),
        Some(dev())
    );
}

#[test]
fn what_is_not_a_pipeline_is_refused_with_why() {
    for text in [
        "not toml",
        "",
        "steps = []",
        "[[steps]]\nrole = \"r\"\nends = [\"a\"]\n",
        "[[steps]]\nname = \"a\"\nends = [\"x\"]\n",
        "[[steps]]\nname = \"a\"\nrole = \"r\"\n",
        "[[steps]]\nname = \"a\"\nrole = \"r\"\nroutes = { x = 3 }\n",
        "[[steps]]\nname = \"a\"\nrole = \"r\"\nends = [3]\n",
        "[[steps]]\nname = \"a\"\nrole = \"r\"\nfactory_merge = \"true\"\nends = [\"merged\"]\n",
        // A route to a Step that is not there.
        "[[steps]]\nname = \"a\"\nrole = \"r\"\nroutes = { x = \"nowhere\" }\n",
        // A Step that only leads back to itself has no way out.
        "[[steps]]\nname = \"a\"\nrole = \"r\"\nroutes = { x = \"a\" }\n",
        // An outcome that both goes on and ends the Pipeline.
        "[[steps]]\nname = \"a\"\nrole = \"r\"\nroutes = { x = \"a\" }\nends = [\"x\"]\n",
    ] {
        assert!(parse(text).is_err(), "{text}");
    }
}

#[test]
fn each_layer_wins_over_the_ones_below_it_by_name() {
    let store = Sqlite::memory().unwrap();
    let repo = Repo(Mutex::new(None));
    let first_role = |store: &Sqlite, repo: &Repo, name: &str| {
        resolve(store, repo, "widgets#1", name)
            .unwrap()
            .map(|pipeline| pipeline.role_of(pipeline.first_step()).unwrap().to_owned())
    };
    assert_eq!(first_role(&store, &repo, "dev").as_deref(), Some("planner"));
    assert_eq!(
        first_role(&store, &repo, "docs"),
        None,
        "the code has no such Pipeline"
    );

    store
        .set_pipeline(GLOBAL, "docs", Some(&parse(DOCS).unwrap()))
        .unwrap();
    assert_eq!(first_role(&store, &repo, "docs").as_deref(), Some("writer"));
    // The global default replaces the Pipeline of the code of the same name, whole.
    store
        .set_pipeline(GLOBAL, "dev", Some(&parse(DOCS).unwrap()))
        .unwrap();
    assert_eq!(first_role(&store, &repo, "dev").as_deref(), Some("writer"));

    *repo.0.lock().unwrap() = Some(DOCS_FILE.replace("writer", "author"));
    assert_eq!(
        first_role(&store, &repo, "docs").as_deref(),
        Some("author"),
        "the repository over the global default"
    );
    let override_ = DOCS.replace("writer", "scribe");
    store
        .set_pipeline(
            &project_scope("widgets"),
            "docs",
            Some(&parse(&override_).unwrap()),
        )
        .unwrap();
    assert_eq!(
        first_role(&store, &repo, "docs").as_deref(),
        Some("scribe"),
        "the Project's override over its repository"
    );
    // Another Project has none of this Project's layers.
    assert_eq!(
        resolve(&store, &repo, "gadgets#1", "docs")
            .unwrap()
            .map(|p| p.role_of(p.first_step()).unwrap().to_owned())
            .as_deref(),
        Some("writer")
    );
}

#[test]
fn a_file_whose_pipeline_is_not_one_says_nothing_and_the_next_layer_does() {
    let store = Sqlite::memory().unwrap();
    store
        .set_pipeline(GLOBAL, "docs", Some(&parse(DOCS).unwrap()))
        .unwrap();
    let repo = Repo(Mutex::new(Some(
        "other = \"text\"\n\n[docs]\nsteps = []\n\n[[ok.steps]]\nname = \"a\"\nrole = \"r\"\nends = [\"x\"]\n".to_owned(),
    )));
    let found = resolve(&store, &repo, "widgets#1", "docs")
        .unwrap()
        .unwrap();
    assert_eq!(found.role_of(found.first_step()), Some("writer"));
    assert!(
        resolve(&store, &repo, "widgets#1", "other")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        names(&store, &repo, "widgets#1").unwrap(),
        ["dev", "docs", "ok"]
    );
    assert_eq!(
        names(&store, &NoFiles, "no-project").unwrap(),
        ["dev", "docs"]
    );
}

#[test]
fn a_repository_file_that_is_not_an_object_of_pipelines_says_nothing() {
    let store = Sqlite::memory().unwrap();
    for text in ["not json", "[1, 2]", "3"] {
        let repo = Repo(Mutex::new(Some(text.to_owned())));
        assert_eq!(
            names(&store, &repo, "widgets#1").unwrap(),
            ["dev"],
            "{text}"
        );
    }
}

#[test]
fn a_pipeline_with_more_steps_than_a_layer_may_hold_is_no_pipeline() {
    use jidoka_factory_cli::pipelines::MAX_STEPS;
    let chain = |count: usize| {
        (0..count)
            .map(|number| {
                if number + 1 < count {
                    format!(
                        "[[steps]]\nname = \"s{number}\"\nrole = \"r\"\nroutes = {{ done = \"s{}\" }}\n",
                        number + 1
                    )
                } else {
                    format!("[[steps]]\nname = \"s{number}\"\nrole = \"r\"\nends = [\"done\"]\n")
                }
            })
            .collect::<String>()
    };
    parse(&chain(MAX_STEPS)).unwrap();
    assert!(
        parse(&chain(MAX_STEPS + 1))
            .unwrap_err()
            .contains("at most")
    );
}

/// A repository whose Forge cannot be asked, or whose file is too long to be read.
struct Unreadable(Result<Option<String>, String>);

impl Files for Unreadable {
    fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
        self.0.clone()
    }
}

#[test]
fn a_file_that_could_not_be_read_is_not_a_file_that_says_nothing() {
    use jidoka_factory_cli::layers::{LayerError, MAX_FILE};
    let store = Sqlite::memory().unwrap();
    store
        .set_pipeline(GLOBAL, "docs", Some(&parse(DOCS).unwrap()))
        .unwrap();
    let down = Unreadable(Err("the Forge did not answer".to_owned()));
    assert!(matches!(
        resolve(&store, &down, "widgets#1", "docs"),
        Err(LayerError::Files(_))
    ));
    assert!(matches!(
        names(&store, &down, "widgets#1"),
        Err(LayerError::Files(_))
    ));
    // A file longer than a layer may be says nothing, as no file does.
    let huge = Unreadable(Ok(Some(format!(
        "pad = \"{}\"\n{}",
        "x".repeat(MAX_FILE),
        DOCS_FILE.replace("writer", "huge")
    ))));
    let found = resolve(&store, &huge, "widgets#1", "docs")
        .unwrap()
        .unwrap();
    assert_eq!(found.role_of(found.first_step()), Some("writer"));
}
