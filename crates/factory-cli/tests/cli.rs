//! The `jidoka-factory` command line: one run of the binary, started from its environment alone, and the rest in process, where a run
//! costs nothing.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::io::{BufRead as _, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run_to};

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

/// A run, in process: what it said, and how it ended (a refused command line is an error too). It ends as soon as it is up.
async fn factory(arguments: &[&str]) -> (anyhow::Result<()>, String) {
    let all = std::iter::once("jidoka-factory").chain(arguments.iter().copied());
    let cli = match Cli::try_parse_from(all) {
        Ok(cli) => cli,
        Err(error) => return (Err(error.into()), String::new()),
    };
    let mut out = Vec::new();
    let result = run_to(cli, &mut out, std::future::ready(())).await;
    (result, String::from_utf8(out).unwrap())
}

fn dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("jidoka-factory-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The binary, started with nothing but its environment, says its endpoint id and where its UI API is, answers there, and ends cleanly when
/// it is interrupted. Returns the endpoint id.
fn started_by_its_environment(dir: &std::path::Path) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_jidoka-factory"))
        .env("JIDOKA_DB", dir.join("factory.db"))
        .env("JIDOKA_SECRET_SEED", SEED)
        .env("JIDOKA_BIND", "127.0.0.1:0")
        .env("JIDOKA_HTTP", "127.0.0.1:0")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut id = None;
    let mut address = None;
    for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        id = id.or_else(|| line.strip_prefix("endpoint id ").map(str::to_owned));
        address = line.strip_prefix("http address ").map(str::to_owned);
        if address.is_some() {
            break;
        }
    }
    let address = address.expect("it says where the UI API is");
    // The address is bound when it is said, so the call waits to be served; once it is, the Factory serves and waits to be interrupted.
    let answer = ureq::get(format!("http://{address}/api/health"))
        .call()
        .unwrap()
        .body_mut()
        .read_to_string()
        .unwrap();
    assert_eq!(answer, r#"{"status":"ok"}"#);
    let interrupted = Command::new("sh")
        .args(["-c", &format!("kill -INT {}", child.id())])
        .status()
        .unwrap();
    assert!(interrupted.success());
    assert!(child.wait().unwrap().success(), "it ends cleanly");
    id.expect("it says its endpoint id")
}

#[test]
fn the_binary_is_started_by_its_environment_and_keeps_its_endpoint_id() {
    let dir = dir("env");
    let id = started_by_its_environment(&dir);
    assert_eq!(id.len(), 64, "{id}");
    assert_eq!(started_by_its_environment(&dir), id);
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_says_what_it_does_and_refuses_what_it_does_not_know() {
    let (help, _) = factory(&["--help"]).await;
    assert!(help.unwrap_err().to_string().contains("JIDOKA_SECRET_SEED"));
    assert!(factory(&["nonsense"]).await.0.is_err());
    assert!(
        factory(&["--db", "/nonexistent/x/y.db", "--secret-seed", SEED])
            .await
            .0
            .is_err()
    );
}

/// Lets a test read what a command says as it says it.
struct Said(tokio::sync::mpsc::UnboundedSender<String>);

impl Write for Said {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        drop(self.0.send(String::from_utf8_lossy(bytes).into_owned()));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn it_serves_the_ui_api_and_says_where() {
    let dir = dir("http");
    let cli = Cli::try_parse_from([
        "jidoka-factory",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--secret-seed",
        SEED,
        "--bind",
        "127.0.0.1:0",
        "--http",
        "127.0.0.1:0",
    ])
    .unwrap();
    let (said, mut lines) = tokio::sync::mpsc::unbounded_channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        run_to(cli, &mut Said(said), async {
            drop(stopped.await);
        })
        .await
    });
    let mut seen = String::new();
    let address = loop {
        seen.push_str(&lines.recv().await.expect("it says where the UI API is"));
        if seen.ends_with('\n')
            && let Some(address) = seen
                .lines()
                .find_map(|line| line.strip_prefix("http address "))
        {
            break address.to_owned();
        }
    };
    let answer = tokio::task::spawn_blocking(move || {
        ureq::get(format!("http://{address}/api/health"))
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(answer, r#"{"status":"ok"}"#);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn a_ui_address_that_cannot_be_bound_stops_it() {
    let dir = dir("http-bad");
    let (result, _) = factory(&[
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--secret-seed",
        SEED,
        "--http",
        "not an address",
    ])
    .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("the UI API address")
    );
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_needs_one_engine_for_its_store_and_no_more() {
    let (neither, _) = factory(&["--secret-seed", SEED]).await;
    assert!(
        neither
            .unwrap_err()
            .to_string()
            .contains("--db (SQLite) or --postgres")
    );
    let (both, _) = factory(&[
        "--secret-seed",
        SEED,
        "--db",
        "x.db",
        "--postgres",
        "postgres://nobody@127.0.0.1:1/none",
    ])
    .await;
    assert!(both.unwrap_err().to_string().contains("one of them"));
}

#[tokio::test]
async fn the_seeds_of_the_environment_seal_the_secrets_and_a_new_seed_seals_the_old_ones_again_at_start()
 {
    use std::sync::Arc;

    use jidoka_factory_store::{ProjectRow, Registry as _};
    use jidoka_factory_store_sqlite::Sqlite;
    use jidoka_secrets::{Secret, Seed, Vault};

    const OLD: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";
    const NEW: &str = "T6vN0oXb2RiW9hQe3ZkMp7DyAcF5uLj8";
    let vault_of = |seeds: &[&str]| {
        let seeds: Vec<Secret> = seeds.iter().map(|seed| Secret::new(seed)).collect();
        Vault::new(Arc::new(Seed::new(&seeds).unwrap()))
    };
    let dir = dir("seeds");
    let db = dir.join("factory.db");
    let db_text = db.display().to_string();
    {
        let store = Sqlite::open(&db).unwrap();
        let project = ProjectRow {
            id: "widgets".to_owned(),
            forge: "forgejo".to_owned(),
            url: "https://forge.example".to_owned(),
            repo: "acme/widgets".to_owned(),
            close_on_completion: true,
            token_last_four: String::new(),
        };
        let sealed = vault_of(&[OLD])
            .seal(
                "project/widgets/token",
                &Secret::new("a token that is long"),
            )
            .unwrap();
        store.set_project(&project, Some(&sealed)).unwrap();
    }

    // Started with a new seed and the old one, the Factory seals what it holds under the new one, and the old one can then be dropped.
    let (started, _) = factory(&[
        "--db",
        &db_text,
        "--secret-seed",
        NEW,
        "--secret-seed-previous",
        OLD,
    ])
    .await;
    started.unwrap();
    let sealed = Sqlite::open(&db)
        .unwrap()
        .secret("project/widgets/token")
        .unwrap()
        .unwrap();
    let new = vault_of(&[NEW]);
    assert_eq!(sealed.key, new.current());
    assert_eq!(
        new.open("project/widgets/token", &sealed).unwrap().expose(),
        "a token that is long"
    );

    // A secret sealed under a seed that was dropped too early cannot be sealed again: it is said so, and the Factory still starts.
    {
        let store = Sqlite::open(&db).unwrap();
        let gadgets = ProjectRow {
            id: "gadgets".to_owned(),
            forge: "forgejo".to_owned(),
            url: "https://forge.example".to_owned(),
            repo: "acme/gadgets".to_owned(),
            close_on_completion: true,
            token_last_four: String::new(),
        };
        let lost = vault_of(&["Z3mQ8wXn5Vb1Rk7Ty2Hc9Dj4Lp6Gs0A"])
            .seal(
                "project/gadgets/token",
                &Secret::new("a token that is long"),
            )
            .unwrap();
        store.set_project(&gadgets, Some(&lost)).unwrap();
    }
    let (started, _) = factory(&["--db", &db_text, "--secret-seed", NEW]).await;
    started.unwrap();

    // Old seeds without the one that seals now, and a seed that says nothing, are refused.
    let (refused, _) = factory(&["--db", &db_text, "--secret-seed-previous", OLD]).await;
    assert!(refused.unwrap_err().to_string().contains("need the seed"));
    let (empty, _) = factory(&["--db", &db_text, "--secret-seed", "  "]).await;
    assert!(empty.unwrap_err().to_string().contains("empty"));
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn the_link_to_the_outposts_needs_the_seed_that_its_key_is_sealed_under() {
    let dir = dir("no-seed");
    let (result, _) = factory(&["--db", &dir.join("factory.db").display().to_string()]).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("needs a secret seed")
    );
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn admin_subcommands_adopt_a_project_and_mint_an_enrolment_code() {
    use jidoka_factory_store::{Enrolments as _, Registry as _};
    use jidoka_factory_store_sqlite::Sqlite;

    let dir = dir("admin-subcommands");
    let db = dir.join("factory.db");
    let db_text = db.display().to_string();

    let (added, add_out) = factory(&[
        "--db",
        &db_text,
        "--secret-seed",
        SEED,
        "add-project",
        "--id",
        "demo",
        "--forge",
        "github",
        "--url",
        "https://api.github.com",
        "--repo",
        "acme/demo",
        "--token",
        "ghp_1234567890abcdef",
    ])
    .await;
    added.unwrap();
    assert!(add_out.contains("project demo configured (github acme/demo)"));

    let store = Sqlite::open(&db).unwrap();
    let projects = store.projects().unwrap();
    let project = projects.iter().find(|row| row.id == "demo").unwrap();
    assert_eq!(project.forge, "github");
    assert_eq!(project.repo, "acme/demo");
    assert_eq!(project.token_last_four, "cdef");
    assert!(project.close_on_completion);
    assert!(store.secret("project/demo/token").unwrap().is_some());

    let (minted, enrol_out) = factory(&[
        "--db",
        &db_text,
        "--secret-seed",
        SEED,
        "enrol-code",
        "--owner",
        "github:admin",
    ])
    .await;
    minted.unwrap();
    let code = enrol_out.trim();
    assert!(code.len() >= 8, "expected enrolment code, got {code:?}");
    assert_eq!(store.list_enrolments(None, 0).unwrap().len(), 1);

    let (bad_forge, _) = factory(&[
        "--db",
        &db_text,
        "--secret-seed",
        SEED,
        "add-project",
        "--id",
        "demo",
        "--forge",
        "bitbucket",
        "--url",
        "https://api.example.com",
        "--repo",
        "acme/demo",
        "--token",
        "tok_1234567890",
    ])
    .await;
    assert!(bad_forge.unwrap_err().to_string().contains("bitbucket"));

    drop(std::fs::remove_dir_all(dir));
}
