//! The authorization-code flow against stand-in Forges: what is asked of a Forge, and what is made of what it answers.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jidoka_auth::{Account, Attempt, ForgeLogin, LoginFailure};
use jidoka_auth_forge::{Config, Forges, Kind};
use serde_json::{Value, json};

/// What a stand-in Forge was asked.
#[derive(Debug, Clone)]
struct Asked {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    form: BTreeMap<String, String>,
}

/// A Forge on loopback.
struct StandIn {
    url: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}

/// A Forge that answers each request as `answer` says, given its own address.
fn stand_in(answer: impl Fn(&str, &Asked) -> (u16, String) + Send + 'static) -> StandIn {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (kept, own) = (Arc::clone(&asked), url.clone());
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            let seen = Asked {
                method: request.method().as_str().to_owned(),
                path: request.url().to_owned(),
                headers: request
                    .headers()
                    .iter()
                    .map(|header| {
                        (
                            header.field.as_str().as_str().to_lowercase(),
                            header.value.as_str().to_owned(),
                        )
                    })
                    .collect(),
                form: form_urlencoded::parse(body.as_bytes())
                    .map(|(name, value)| (name.into_owned(), value.into_owned()))
                    .collect(),
            };
            let (status, text) = answer(&own, &seen);
            kept.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(seen);
            drop(
                request.respond(
                    tiny_http::Response::from_string(text)
                        .with_status_code(status)
                        .with_header(
                            tiny_http::Header::from_bytes("Content-Type", "application/json")
                                .unwrap(),
                        ),
                ),
            );
        }
    });
    StandIn { url, asked }
}

fn config(kind: Kind, url: &str) -> Config {
    Config {
        name: "forge".to_owned(),
        kind,
        url: url.to_owned(),
        api: (kind == Kind::Github).then(|| url.to_owned()),
        client_id: "client".to_owned(),
        client_secret: "secret".to_owned(),
        issuer: None,
        pkce: true,
    }
}

fn attempt() -> Attempt {
    Attempt {
        state: "the-state".to_owned(),
        nonce: "the-nonce".to_owned(),
        verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_owned(),
    }
}

const REDIRECT: &str = "https://factory.example/api/sign-in/forge/callback";

/// An ID token whose claims are these: the signature is not read, so it is not made.
fn id_token(claims: &Value) -> String {
    let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    format!("{}.{}.sig", part(&json!({"alg": "RS256"})), part(claims))
}

fn claims(url: &str) -> Value {
    json!({
        "iss": url, "aud": "client", "sub": "42", "nonce": "the-nonce",
        "exp": 4_000_000_000_i64, "preferred_username": "bob"
    })
}

fn token_answer(claims: &Value) -> (u16, String) {
    (
        200,
        json!({"access_token": "t0ken", "id_token": id_token(claims)}).to_string(),
    )
}

/// What a Forge of this kind says of a code, when it is well, with `change` made to the claims of the ID token.
fn says(kind: Kind, change: impl Fn(&mut Value) + Send + 'static) -> StandIn {
    stand_in(move |url, asked| {
        if asked.method == "POST" {
            let mut claims = claims(url);
            change(&mut claims);
            token_answer(&claims)
        } else {
            let _ = kind;
            (
                200,
                json!({"sub": "42", "preferred_username": "bob"}).to_string(),
            )
        }
    })
}

fn exchange(forges: &Forges, code: &str) -> Result<Account, LoginFailure> {
    let attempt = attempt();
    let location = forges.authorize_url("forge", REDIRECT, &attempt).unwrap();
    let (authorized_at, _) = location.split_once('?').unwrap();
    forges.identify("forge", REDIRECT, code, &attempt, authorized_at)
}

fn identify(kind: Kind, served: &StandIn) -> Result<Account, LoginFailure> {
    exchange(&Forges::new(vec![config(kind, &served.url)]), "the-code")
}

#[test]
fn the_browser_is_sent_to_the_forges_page_with_a_pkce_challenge_that_the_verifier_answers() {
    let forges = Forges::new(vec![
        config(Kind::Gitlab, "https://gitlab.example"),
        Config {
            name: "codeberg".to_owned(),
            ..config(Kind::Forgejo, "https://codeberg.example")
        },
        Config {
            name: "gh".to_owned(),
            ..config(Kind::Github, "https://github.com")
        },
        Config {
            name: "ghes".to_owned(),
            pkce: false,
            ..config(Kind::Github, "https://ghes.example")
        },
    ]);
    assert_eq!(
        forges.forges(),
        [
            ("forge".to_owned(), "gitlab".to_owned()),
            ("codeberg".to_owned(), "forgejo".to_owned()),
            ("gh".to_owned(), "github".to_owned()),
            ("ghes".to_owned(), "github".to_owned()),
        ]
    );
    let url = forges.authorize_url("forge", REDIRECT, &attempt()).unwrap();
    assert!(
        url.starts_with("https://gitlab.example/oauth/authorize?"),
        "{url}"
    );
    for pair in [
        "response_type=code",
        "client_id=client",
        "redirect_uri=https%3A%2F%2Ffactory.example%2Fapi%2Fsign-in%2Fforge%2Fcallback",
        "state=the-state",
        "scope=openid+profile",
        "nonce=the-nonce",
        // The vector of RFC 7636, appendix B.
        "code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
        "code_challenge_method=S256",
    ] {
        assert!(url.contains(pair), "{pair} in {url}");
    }
    let codeberg = forges
        .authorize_url("codeberg", REDIRECT, &attempt())
        .unwrap();
    assert!(codeberg.starts_with("https://codeberg.example/login/oauth/authorize?"));
    // GitHub issues no ID token: no scope and no nonce. An Enterprise Server that takes no challenge is sent none.
    let github = forges.authorize_url("gh", REDIRECT, &attempt()).unwrap();
    assert!(github.starts_with("https://github.com/login/oauth/authorize?"));
    assert!(!github.contains("scope") && !github.contains("nonce"));
    assert!(github.contains("code_challenge_method=S256"));
    let enterprise = forges.authorize_url("ghes", REDIRECT, &attempt()).unwrap();
    assert!(!enterprise.contains("code_challenge"), "{enterprise}");
    assert_eq!(forges.authorize_url("nowhere", REDIRECT, &attempt()), None);
}

#[test]
fn an_openid_forge_says_who_a_code_is_by_its_id_token_and_is_asked_for_nothing_it_does_not_need() {
    for kind in [Kind::Gitlab, Kind::Gitea, Kind::Forgejo] {
        let served = says(kind, |_| {});
        let account = identify(kind, &served).unwrap();
        assert_eq!(
            (
                account.forge.as_str(),
                account.id.as_str(),
                account.username.as_str()
            ),
            ("forge", "42", "bob")
        );
        let asked = served.asked.lock().unwrap().clone();
        assert_eq!(
            asked.len(),
            1,
            "the ID token says it all: no userinfo is asked"
        );
        assert_eq!(asked[0].method, "POST");
        let token_path = if kind == Kind::Gitlab {
            "/oauth/token"
        } else {
            "/login/oauth/access_token"
        };
        assert_eq!(asked[0].path, token_path);
        assert_eq!(asked[0].headers["accept"], "application/json");
        for (name, value) in [
            ("grant_type", "authorization_code"),
            ("code", "the-code"),
            ("redirect_uri", REDIRECT),
            ("client_id", "client"),
            ("client_secret", "secret"),
            (
                "code_verifier",
                "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            ),
        ] {
            assert_eq!(asked[0].form[name], value, "{name}");
        }
    }
    // An audience may be a list, an issuer may have a slash the configuration has not, and a Forge that takes no challenge is sent no verifier.
    let served = says(Kind::Gitlab, |claims| {
        claims["aud"] = json!(["other", "client"]);
        claims["iss"] = json!(format!("{}/", claims["iss"].as_str().unwrap()));
    });
    assert_eq!(identify(Kind::Gitlab, &served).unwrap().id, "42");
    let forges = Forges::new(vec![Config {
        url: format!("{}/.", served.url),
        ..config(Kind::Gitlab, &served.url)
    }]);
    assert_eq!(exchange(&forges, "c").unwrap().id, "42");
    let served = says(Kind::Gitlab, |_| {});
    let forges = Forges::new(vec![Config {
        pkce: false,
        ..config(Kind::Gitlab, &served.url)
    }]);
    exchange(&forges, "c").unwrap();
    assert!(
        !served.asked.lock().unwrap()[0]
            .form
            .contains_key("code_verifier")
    );
}

#[test]
fn a_username_the_id_token_leaves_out_is_read_from_the_userinfo_for_the_same_subject() {
    let without = |claims: &mut Value| {
        claims.as_object_mut().unwrap().remove("preferred_username");
    };
    let served = says(Kind::Forgejo, without);
    let account = identify(Kind::Forgejo, &served).unwrap();
    assert_eq!(
        (account.id.as_str(), account.username.as_str()),
        ("42", "bob")
    );
    let asked = served.asked.lock().unwrap().clone();
    assert_eq!(
        (asked[1].method.as_str(), asked[1].path.as_str()),
        ("GET", "/login/oauth/userinfo")
    );
    assert_eq!(asked[1].headers["authorization"], "Bearer t0ken");

    // The userinfo of another subject, or with no username at all, says nothing of this one.
    let other = stand_in(|url, asked| {
        if asked.method == "POST" {
            let mut claims = claims(url);
            claims.as_object_mut().unwrap().remove("preferred_username");
            token_answer(&claims)
        } else {
            (
                200,
                json!({"sub": "43", "preferred_username": "mallory"}).to_string(),
            )
        }
    });
    assert!(matches!(
        identify(Kind::Gitlab, &other),
        Err(LoginFailure::Refused(_))
    ));
    let nameless = stand_in(|url, asked| {
        if asked.method == "POST" {
            let mut claims = claims(url);
            claims.as_object_mut().unwrap().remove("preferred_username");
            token_answer(&claims)
        } else {
            (200, json!({"sub": "42"}).to_string())
        }
    });
    assert!(matches!(
        identify(Kind::Gitlab, &nameless),
        Err(LoginFailure::Unreadable(_))
    ));
}

#[test]
fn github_is_asked_who_the_token_is_and_its_numeric_id_is_the_account() {
    let served = stand_in(|_, asked| {
        if asked.method == "POST" {
            (
                200,
                json!({"access_token": "gh-token", "token_type": "bearer"}).to_string(),
            )
        } else {
            (
                200,
                json!({"id": 9_007_199_254_740_993_u64, "login": "octocat"}).to_string(),
            )
        }
    });
    let account = identify(Kind::Github, &served).unwrap();
    assert_eq!(
        (account.id.as_str(), account.username.as_str()),
        ("9007199254740993", "octocat")
    );
    let asked = served.asked.lock().unwrap().clone();
    assert_eq!(asked[0].path, "/login/oauth/access_token");
    assert_eq!(asked[1].path, "/user");
    assert_eq!(asked[1].headers["authorization"], "Bearer gh-token");
    assert_eq!(asked[1].headers["user-agent"], "jidoka");
    assert_eq!(asked[1].headers["accept"], "application/vnd.github+json");
    for (user, why) in [
        (json!({"login": "octocat"}), "no id"),
        (json!({"id": 1}), "no login"),
        (json!({"id": "1", "login": "x"}), "a text id"),
    ] {
        let served = stand_in(move |_, asked| {
            if asked.method == "POST" {
                (200, json!({"access_token": "t"}).to_string())
            } else {
                (200, user.to_string())
            }
        });
        assert!(
            matches!(
                identify(Kind::Github, &served),
                Err(LoginFailure::Unreadable(_))
            ),
            "{why}"
        );
    }
}

#[test]
fn an_id_token_that_fails_a_check_or_a_forge_that_does_not_answer_well_is_no_account() {
    type Change = Box<dyn Fn(&mut Value) + Send>;
    let changes: Vec<(&str, Change)> = vec![
        (
            "another issuer",
            Box::new(|c| c["iss"] = json!("https://evil.example")),
        ),
        (
            "no issuer",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("iss");
            }),
        ),
        (
            "another audience",
            Box::new(|c| c["aud"] = json!("someone-elses")),
        ),
        (
            "an audience list without us",
            Box::new(|c| c["aud"] = json!(["a", "b"])),
        ),
        (
            "no audience",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("aud");
            }),
        ),
        ("expired", Box::new(|c| c["exp"] = json!(1_000_000_000))),
        (
            "no expiry",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("exp");
            }),
        ),
        (
            "another nonce",
            Box::new(|c| c["nonce"] = json!("replayed")),
        ),
        (
            "no nonce",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("nonce");
            }),
        ),
        (
            "no subject",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("sub");
            }),
        ),
        ("an empty subject", Box::new(|c| c["sub"] = json!(""))),
        (
            "a subject past 255",
            Box::new(|c| c["sub"] = json!("x".repeat(256))),
        ),
        (
            "a subject that is not ASCII",
            Box::new(|c| c["sub"] = json!("é")),
        ),
    ];
    for (why, change) in changes {
        let served = says(Kind::Gitlab, change);
        assert!(
            matches!(
                identify(Kind::Gitlab, &served),
                Err(LoginFailure::Refused(_))
            ),
            "{why}"
        );
    }
}

#[test]
fn a_forge_that_does_not_answer_well_is_no_account_and_says_how() {
    // What the token endpoint says: a refusal, an outage, what is not JSON, a token with no access token or no ID token, a malformed ID token.
    let answers: Vec<(&str, u16, &str, &str)> = vec![
        ("a refusal", 400, r#"{"error":"invalid_grant"}"#, "Refused"),
        ("a 401", 401, "{}", "Refused"),
        ("an outage", 503, "{}", "Unreachable"),
        ("a limit", 429, "{}", "Unreachable"),
        ("not JSON", 200, "<html>", "Unreadable"),
        ("a list", 200, "[]", "Unreadable"),
        (
            "no access token",
            200,
            r#"{"id_token":"a.b.c"}"#,
            "Unreadable",
        ),
        ("no ID token", 200, r#"{"access_token":"t"}"#, "Unreadable"),
        (
            "one part",
            200,
            r#"{"access_token":"t","id_token":"abc"}"#,
            "Unreadable",
        ),
        (
            "four parts",
            200,
            r#"{"access_token":"t","id_token":"a.b.c.d"}"#,
            "Unreadable",
        ),
        (
            "not base64",
            200,
            r#"{"access_token":"t","id_token":"a.!!!.c"}"#,
            "Unreadable",
        ),
        (
            "not JSON claims",
            200,
            r#"{"access_token":"t","id_token":"a.bm90IGpzb24.c"}"#,
            "Unreadable",
        ),
    ];
    for (why, status, body, kind) in answers {
        let served = stand_in(move |_, _| (status, body.to_owned()));
        let failure = identify(Kind::Gitlab, &served).unwrap_err();
        let named = match failure {
            LoginFailure::Refused(_) => "Refused",
            LoginFailure::Unreachable(_) => "Unreachable",
            LoginFailure::Unreadable(_) => "Unreadable",
        };
        assert_eq!(named, kind, "{why}");
    }
    // A Forge nobody is at, and a name that is no Forge's.
    let nowhere = Forges::new(vec![config(Kind::Gitlab, "http://127.0.0.1:1")]);
    assert!(matches!(
        exchange(&nowhere, "c"),
        Err(LoginFailure::Unreachable(_))
    ));
    assert!(matches!(
        nowhere.identify("other", REDIRECT, "c", &attempt(), ""),
        Err(LoginFailure::Refused(_))
    ));
}

#[test]
fn a_redirect_from_the_token_endpoint_is_not_followed() {
    let served = stand_in(|_, _| (302, String::new()));
    assert!(matches!(
        identify(Kind::Gitlab, &served),
        Err(LoginFailure::Refused(_))
    ));
    assert_eq!(served.asked.lock().unwrap().len(), 1);
}
