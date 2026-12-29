//! The configuration of the Forges to sign in with.

use jidoka_auth_forge::{Draft, Kind, config_of};

fn draft(name: &str, kind: &str, url: &str) -> Draft {
    Draft {
        name: name.to_owned(),
        kind: kind.to_owned(),
        url: url.to_owned(),
        api: None,
        client_id: "a".to_owned(),
        issuer: None,
        pkce: true,
    }
}

#[test]
fn a_forge_is_made_with_its_secret_and_what_the_forge_does_not_say_is_its_address() {
    let gitlab = config_of(
        &draft("gitlab", "gitlab", "https://GitLab.example:443/"),
        "  the-secret\n",
    )
    .unwrap();
    assert_eq!(gitlab.url, "https://GitLab.example:443");
    assert_eq!(gitlab.issuer, None);
    assert_eq!(gitlab.client_secret, "the-secret");
    assert!(gitlab.pkce && gitlab.kind.openid());

    let github = Draft {
        api: Some("https://api.github.com/".to_owned()),
        ..draft("gh", "github", "https://github.com")
    };
    let github = config_of(&github, "s").unwrap();
    assert_eq!(github.api.as_deref(), Some("https://api.github.com"));
    assert!(!github.kind.openid());

    let own = Draft {
        issuer: Some("https://forge.example/".to_owned()),
        pkce: false,
        ..draft("own", "forgejo", "http://127.0.0.1:3000")
    };
    let own = config_of(&own, "s").unwrap();
    assert_eq!(own.issuer.as_deref(), Some("https://forge.example"));
    assert!(!own.pkce);
    assert_eq!(
        [Kind::Github, Kind::Gitlab, Kind::Forgejo, Kind::Gitea].map(Kind::name),
        ["github", "gitlab", "forgejo", "gitea"]
    );
    assert_eq!(Kind::from_name("gitea"), Some(Kind::Gitea));
    assert_eq!(Kind::from_name("svn"), None);
}

#[test]
fn what_is_not_a_forge_to_sign_in_with_is_refused_with_what_is_wrong() {
    let with_api = |api: &str| Draft {
        api: Some(api.to_owned()),
        ..draft("a", "github", "https://github.com")
    };
    let with_id = |id: &str| Draft {
        client_id: id.to_owned(),
        ..draft("a", "gitlab", "https://x.example")
    };
    for (made, secret, said) in [
        (
            draft("", "gitlab", "https://x.example"),
            "s",
            "name of its own",
        ),
        (draft("a", "svn", "https://x.example"), "s", "not a kind"),
        (
            draft("a", "gitlab", "http://forge.example"),
            "s",
            "not https",
        ),
        (
            draft("a", "gitlab", "http://127.0.0.1.evil.example"),
            "s",
            "not https",
        ),
        (
            draft("a", "gitlab", "http://localhost:x@evil.example"),
            "s",
            "not https",
        ),
        (
            draft("a", "gitlab", "http://127.0.0.1:80@evil.example/"),
            "s",
            "not https",
        ),
        (
            draft("a", "gitlab", "https://good.example@evil.example"),
            "s",
            "not https",
        ),
        (
            draft("a", "gitlab", "https://x.example"),
            "  ",
            "id and the secret",
        ),
        (with_id(" "), "s", "id and the secret"),
        (with_api("http://api.example"), "s", "not https"),
        (
            with_api("https://api.example?instance=other"),
            "s",
            "not https",
        ),
        (
            draft("a", "gitlab", "https://x.example#instance"),
            "s",
            "not https",
        ),
    ] {
        let error = config_of(&made, secret).unwrap_err();
        assert!(error.to_string().contains(said), "{made:?}: {error}");
    }
    let url = "https://gitlab.example?token=never-print";
    for (draft, field) in [
        (draft("a", "gitlab", url), "Forge URL"),
        (with_api(url), "API URL"),
    ] {
        let error = config_of(&draft, "s").unwrap_err().to_string();
        assert!(error.contains(field));
        assert!(!error.contains("never-print"));
    }
    // Loopback over plain http is allowed, as a Forge beside the Factory and the tests are.
    for url in [
        "http://localhost",
        "http://localhost:3000/",
        "http://[::1]:3000",
        "http://127.0.0.1",
    ] {
        config_of(&draft("a", "gitlab", url), "s").unwrap();
    }
}

#[test]
fn a_name_that_does_not_fit_a_path_is_refused_and_the_secret_is_never_shown() {
    for bad in ["a/b", "a b", "a?b", "a#b", "é", "a%2Fb"] {
        assert!(
            config_of(&draft(bad, "gitlab", "https://x.example"), "s").is_err(),
            "{bad}"
        );
    }
    let forge = config_of(
        &draft("my-forge_2.example", "gitlab", "https://x.example"),
        "the-secret",
    )
    .unwrap();
    let shown = format!("{forge:?}");
    assert!(!shown.contains("the-secret"), "{shown}");
    assert!(shown.contains("hidden") && shown.contains("my-forge_2.example"));
}

#[test]
fn a_github_that_is_not_github_com_says_where_its_api_is() {
    config_of(&draft("gh", "github", "https://GitHub.COM:443/"), "s").unwrap();
    let error = config_of(&draft("gh", "github", "https://ghes.example"), "s").unwrap_err();
    assert!(
        error.to_string().contains("says where its API is"),
        "{error}"
    );
    let ghes = Draft {
        api: Some("https://ghes.example/api/v3".to_owned()),
        ..draft("gh", "github", "https://ghes.example")
    };
    config_of(&ghes, "s").unwrap();
}
