//! The first sign-in of a Factory that has none, from its environment: the Forge, its first admin and the OAuth application, read once.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run_to};
use jidoka_factory_cli::initial::Initial;
use jidoka_factory_store::{Registry as _, forge_secret};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_secrets::Secret;

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

fn dir(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("jidoka-initial-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// A run of the Factory with these arguments, which ends as soon as it is up.
async fn factory(arguments: &[&str]) -> anyhow::Result<()> {
    let all = std::iter::once("jidoka-factory").chain(arguments.iter().copied());
    let cli = Cli::try_parse_from(all).unwrap();
    run_to(cli, &mut Vec::new(), std::future::ready(())).await
}

fn initial(forge: &str) -> Initial {
    Initial {
        forge: forge.to_owned(),
        user: "sergey".to_owned(),
        client_id: "the-id".to_owned(),
        client_secret: Secret::new("the-secret"),
    }
}

#[test]
fn the_forge_is_named_by_its_host_and_its_kind_by_its_address() {
    let named = |address: &str| initial(address).name().unwrap();
    assert_eq!(named("https://Git.Pve.Local"), "git.pve.local");
    assert_eq!(named("http://localhost:3000"), "localhost");
    assert_eq!(named("https://git.example/some/path"), "git.example");
    initial("git.example").name().unwrap_err();
    initial("https://").name().unwrap_err();
    assert_eq!(initial("https://github.com").kind(), "github");
    assert_eq!(initial("https://gitlab.example").kind(), "gitlab");
    assert_eq!(initial("https://git.pve.local").kind(), "forgejo");
    assert_eq!(
        initial("https://git.pve.local").admin().unwrap(),
        ("git.pve.local".to_owned(), "sergey".to_owned())
    );
}

#[test]
fn the_first_sign_in_is_all_four_or_none() {
    let (forge, user, id) = (
        "https://git.pve.local".to_owned(),
        "sergey".to_owned(),
        "id".to_owned(),
    );
    let secret = Secret::new("secret");
    assert!(Initial::of(None, None, None, None).unwrap().is_none());
    let all = Initial::of(Some(&forge), Some(&user), Some(&id), Some(&secret))
        .unwrap()
        .unwrap();
    assert_eq!(all.forge, "https://git.pve.local");
    for partly in [
        Initial::of(Some(&forge), None, None, None),
        Initial::of(Some(&forge), Some(&user), Some(&id), None),
        Initial::of(None, Some(&user), Some(&id), Some(&secret)),
    ] {
        assert!(partly.unwrap_err().to_string().contains("needs all of"));
    }
}

#[tokio::test]
async fn a_factory_with_no_sign_in_forge_keeps_the_one_it_is_told_and_seals_its_secret_and_only_once()
 {
    let dir = dir("keeps");
    let db = dir.join("factory.db").display().to_string();
    let said = |id: &'static str| {
        vec![
            "--db",
            db.as_str(),
            "--secret-seed",
            SEED,
            "--initial-forge",
            "https://git.pve.local",
            "--initial-user",
            "sergey",
            "--initial-client-id",
            id,
            "--initial-client-secret",
            "the-secret-cret",
        ]
    };
    factory(&said("the-id")).await.unwrap();
    let store = Sqlite::open(&dir.join("factory.db")).unwrap();
    let forges = store.sign_in_forges().unwrap();
    assert_eq!(forges.len(), 1);
    let forge = forges.first().unwrap();
    assert_eq!(
        (
            forge.name.as_str(),
            forge.kind.as_str(),
            forge.client_id.as_str()
        ),
        ("git.pve.local", "forgejo", "the-id")
    );
    assert_eq!(forge.secret_last_four, "cret");
    assert!(forge.pkce);
    assert!(
        store
            .secret(&forge_secret("git.pve.local"))
            .unwrap()
            .is_some()
    );

    // What the environment says again changes nothing: the Forge is the Factory's from then on.
    factory(&said("another-id")).await.unwrap();
    let forges = Sqlite::open(&dir.join("factory.db"))
        .unwrap()
        .sign_in_forges()
        .unwrap();
    assert_eq!(forges.first().unwrap().client_id, "the-id");

    // Restarting with bootstrap settings cannot bring back a removed Forge.
    assert!(store.remove_sign_in_forge("git.pve.local").unwrap());
    factory(&said("another-id")).await.unwrap();
    assert_eq!(store.sign_in_forges().unwrap(), Vec::new());
    assert_eq!(store.secret(&forge_secret("git.pve.local")).unwrap(), None);
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn a_first_sign_in_that_cannot_be_kept_stops_the_factory_with_why() {
    let dir = dir("refused");
    let db = dir.join("factory.db").display().to_string();
    let mut arguments = vec![
        "--db",
        db.as_str(),
        "--initial-forge",
        "https://git.pve.local",
        "--initial-user",
        "sergey",
        "--initial-client-id",
        "id",
        "--initial-client-secret",
        "secret",
    ];
    // Its secret is kept sealed, so there is a seed or no first sign-in.
    let error = factory(&arguments).await.unwrap_err();
    assert!(error.to_string().contains("needs a secret seed"), "{error}");
    arguments.extend(["--secret-seed", SEED]);
    // A Forge at an address that is not https is not one to sign in with.
    let http = arguments.iter().map(|argument| {
        if *argument == "https://git.pve.local" {
            "http://git.example"
        } else {
            argument
        }
    });
    let error = factory(&http.collect::<Vec<_>>()).await.unwrap_err();
    assert!(error.to_string().contains("not https"), "{error}");
    // One of the four without the rest says so.
    let error = factory(&["--db", db.as_str(), "--initial-user", "sergey"])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("needs all of"), "{error}");
    drop(std::fs::remove_dir_all(dir));
}
