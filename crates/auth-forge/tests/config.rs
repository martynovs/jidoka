//! The configuration of the Forges to sign in with.

use std::io::{Error, ErrorKind};
use std::path::Path;

use jidoka_auth_forge::{Kind, from_json};

fn secret(path: &Path) -> std::io::Result<String> {
    match path.to_str() {
        Some("secret.txt") => Ok("  the-secret\n".to_owned()),
        _ => Err(Error::new(ErrorKind::NotFound, "no such file")),
    }
}

#[test]
fn forges_are_read_with_their_secrets_and_what_the_forge_does_not_say_is_its_address() {
    let forges = from_json(
        r#"[
            {"name": "gitlab", "kind": "gitlab", "url": "https://gitlab.example/", "client_id": "a", "client_secret_file": "secret.txt"},
            {"name": "gh", "kind": "github", "url": "https://github.com", "api": "https://api.github.com/", "client_id": "b", "client_secret_file": "secret.txt", "pkce": true},
            {"name": "ghes", "kind": "github", "url": "https://ghes.example", "api": "https://ghes.example/api/v3", "client_id": "c", "client_secret_file": "secret.txt", "pkce": false},
            {"name": "own", "kind": "forgejo", "url": "http://127.0.0.1:3000", "client_id": "d", "client_secret_file": "secret.txt", "issuer": "https://forge.example/"}
        ]"#,
        secret,
    )
    .unwrap();
    assert_eq!(forges.len(), 4);
    assert_eq!(forges[0].url, "https://gitlab.example");
    assert_eq!(forges[0].issuer, "https://gitlab.example");
    assert_eq!(forges[0].client_secret, "the-secret");
    assert!(forges[0].pkce && forges[0].kind.openid());
    assert_eq!(forges[1].api.as_deref(), Some("https://api.github.com"));
    assert!(!forges[1].kind.openid());
    assert!(!forges[2].pkce);
    assert_eq!(forges[3].issuer, "https://forge.example");
    assert_eq!(
        [Kind::Github, Kind::Gitlab, Kind::Forgejo, Kind::Gitea].map(Kind::name),
        ["github", "gitlab", "forgejo", "gitea"]
    );
}

#[test]
fn what_is_not_a_configuration_of_forges_is_refused_with_what_is_wrong() {
    let entry = |name: &str, url: &str, secret: &str| {
        format!(
            r#"[{{"name": "{name}", "kind": "gitlab", "url": "{url}", "client_id": "a", "client_secret_file": "{secret}"}}]"#
        )
    };
    for (text, said) in [
        ("not json".to_owned(), "JSON list"),
        (entry("", "https://x.example", "secret.txt"), "name of its own"),
        (entry("a", "http://forge.example", "secret.txt"), "not https"),
        (entry("a", "http://127.0.0.1.evil.example", "secret.txt"), "not https"),
        (entry("a", "http://localhost:x@evil.example", "secret.txt"), "not https"),
        (entry("a", "http://127.0.0.1:80@evil.example/", "secret.txt"), "not https"),
        (entry("a", "https://good.example@evil.example", "secret.txt"), "not https"),
        (entry("a", "https://x.example", "missing.txt"), "no such file"),
        (
            r#"[{"name":"a","kind":"gitlab","url":"https://x.example","client_id":"a","client_secret_file":"secret.txt"},
                {"name":"a","kind":"gitea","url":"https://y.example","client_id":"b","client_secret_file":"secret.txt"}]"#
                .to_owned(),
            "name of its own",
        ),
        (
            r#"[{"name":"a","kind":"github","url":"https://github.com","api":"http://api.example","client_id":"a","client_secret_file":"secret.txt"}]"#
                .to_owned(),
            "not https",
        ),
    ] {
        let error = from_json(&text, secret).unwrap_err();
        assert!(error.to_string().contains(said), "{text}: {error}");
    }
    // Loopback over plain http is allowed, as a Forge beside the Factory and the tests are.
    for url in [
        "http://localhost",
        "http://localhost:3000/",
        "http://[::1]:3000",
        "http://127.0.0.1",
    ] {
        from_json(&entry("a", url, "secret.txt"), secret).unwrap();
    }
}

#[test]
fn a_name_that_does_not_fit_a_path_is_refused_and_the_secret_is_never_shown() {
    let named = |name: &str| {
        format!(
            r#"[{{"name": "{name}", "kind": "gitlab", "url": "https://x.example", "client_id": "a", "client_secret_file": "secret.txt"}}]"#
        )
    };
    for bad in ["a/b", "a b", "a?b", "a#b", "é", "a%2Fb"] {
        assert!(from_json(&named(bad), secret).is_err(), "{bad}");
    }
    let forges = from_json(&named("my-forge_2.example"), secret).unwrap();
    let shown = format!("{:?}", forges[0]);
    assert!(!shown.contains("the-secret"), "{shown}");
    assert!(shown.contains("hidden") && shown.contains("my-forge_2.example"));
}

#[test]
fn a_github_that_is_not_github_com_says_where_its_api_is() {
    let github = |url: &str, api: &str| {
        format!(
            r#"[{{"name": "gh", "kind": "github", "url": "{url}", {api} "client_id": "a", "client_secret_file": "secret.txt"}}]"#
        )
    };
    from_json(&github("https://github.com", ""), secret).unwrap();
    let error = from_json(&github("https://ghes.example", ""), secret).unwrap_err();
    assert!(
        error.to_string().contains("says where its API is"),
        "{error}"
    );
    from_json(
        &github(
            "https://ghes.example",
            r#""api": "https://ghes.example/api/v3","#,
        ),
        secret,
    )
    .unwrap();
}
