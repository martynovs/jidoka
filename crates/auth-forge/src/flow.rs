//! The authorization-code flow: where the browser goes, and what a code stands for.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jidoka_auth::{Account, Attempt, ForgeLogin, LoginFailure, forge_endpoint, github_api};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::config::{Config, Kind};

/// How far a clock may differ from the Forge's when an ID token's time is read.
const SKEW_SECONDS: i64 = 60;

/// The Forges, signed in with over `ureq`.
pub struct Forges {
    configs: Vec<Config>,
    agent: ureq::Agent,
}

impl Forges {
    /// The Forges of a configuration.
    #[must_use]
    pub fn new(configs: Vec<Config>) -> Self {
        // A redirect is not followed: a Forge that answers with one is not answering a request of ours.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            // What a Forge is sent, the client secret among it, goes to the Forge and by no proxy that the environment names.
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(30)))
            // The certificates the machine trusts, so a Forge behind a private authority that the machine knows is reached.
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        Self { configs, agent }
    }

    fn config(&self, forge: &str) -> Option<&Config> {
        self.configs.iter().find(|config| config.name == forge)
    }
}

fn oauth_paths(kind: Kind) -> (&'static str, &'static str, Option<&'static str>) {
    match kind {
        Kind::Gitlab => ("/oauth/authorize", "/oauth/token", Some("/oauth/userinfo")),
        Kind::Forgejo | Kind::Gitea => (
            "/login/oauth/authorize",
            "/login/oauth/access_token",
            Some("/login/oauth/userinfo"),
        ),
        Kind::Github => ("/login/oauth/authorize", "/login/oauth/access_token", None),
    }
}

/// The PKCE challenge of a verifier: its SHA-256, in base64url without padding.
fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn query(pairs: &[(&str, &str)]) -> String {
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        serializer.append_pair(name, value);
    }
    serializer.finish()
}

impl ForgeLogin for Forges {
    fn forges(&self) -> Vec<(String, String)> {
        self.configs
            .iter()
            .map(|config| (config.name.clone(), config.kind.name().to_owned()))
            .collect()
    }

    fn authorize_url(&self, forge: &str, redirect_uri: &str, attempt: &Attempt) -> Option<String> {
        let config = self.config(forge)?;
        let url = forge_endpoint(&config.url)?;
        let base = url.as_str().trim_end_matches('/');
        let (authorize, _, _) = oauth_paths(config.kind);
        let challenge = challenge(&attempt.verifier);
        let mut pairs = vec![
            ("response_type", "code"),
            ("client_id", config.client_id.as_str()),
            ("redirect_uri", redirect_uri),
            ("state", attempt.state.as_str()),
        ];
        if config.kind.openid() {
            pairs.push(("scope", "openid profile"));
            pairs.push(("nonce", attempt.nonce.as_str()));
        }
        if config.pkce {
            pairs.push(("code_challenge", challenge.as_str()));
            pairs.push(("code_challenge_method", "S256"));
        }
        Some(format!("{base}{authorize}?{}", query(&pairs)))
    }

    fn identify(
        &self,
        forge: &str,
        redirect_uri: &str,
        code: &str,
        attempt: &Attempt,
        authorized_at: &str,
    ) -> Result<Account, LoginFailure> {
        let (config, url) = self
            .config(forge)
            .and_then(|config| forge_endpoint(&config.url).map(|url| (config, url)))
            .ok_or_else(|| LoginFailure::Refused("no such Forge".to_owned()))?;
        let base = url.as_str().trim_end_matches('/');
        let (authorize, token_path, userinfo) = oauth_paths(config.kind);
        if authorized_at.strip_suffix(authorize) != Some(base) {
            return Err(LoginFailure::Refused(
                "the Forge's sign-in address has changed".to_owned(),
            ));
        }
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.as_str()),
        ];
        if config.pkce {
            form.push(("code_verifier", attempt.verifier.as_str()));
        }
        let answer = answered(
            self.agent
                .post(format!("{base}{token_path}"))
                .header("Accept", "application/json")
                .send_form(form),
        )?;
        let token = answer
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| LoginFailure::Unreadable("the answer has no access token".to_owned()))?;
        // The token is used for the one read of who it is, and no longer.
        let (id, username) = if let Some(userinfo) = userinfo {
            self.openid(
                config,
                &format!("{base}{userinfo}"),
                &answer,
                token,
                attempt,
            )?
        } else {
            let api = forge_endpoint(github_api(config.api.as_deref()))
                .ok_or_else(|| LoginFailure::Refused("no such Forge API".to_owned()))?;
            self.github(api.as_str().trim_end_matches('/'), token)?
        };
        Ok(Account {
            forge: config.name.clone(),
            id,
            username,
        })
    }
}

/// What a request to a Forge came to: a transport failure or a `5xx` or a `429` is the Forge being out of reach, any other `4xx` its refusal,
/// and an answer that is not JSON is what the Factory cannot read.
fn answered(
    sent: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Value, LoginFailure> {
    let mut response = sent.map_err(|error| LoginFailure::Unreachable(error.to_string()))?;
    let status = response.status().as_u16();
    let body: Value = response.body_mut().read_json().unwrap_or(Value::Null);
    match status {
        200..=299 => {
            if body.is_object() {
                Ok(body)
            } else {
                Err(LoginFailure::Unreadable(format!(
                    "HTTP {status} with no JSON object"
                )))
            }
        }
        429 | 500..=599 => Err(LoginFailure::Unreachable(format!("HTTP {status}"))),
        _ => {
            let why = body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("no reason given");
            Err(LoginFailure::Refused(format!("HTTP {status}: {why}")))
        }
    }
}

/// The text of a field of a JSON object.
fn text<'a>(object: &'a Value, name: &str) -> Option<&'a str> {
    object
        .get(name)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// The claims of an ID token that came straight from the token endpoint over TLS, whose signature `OpenID` Connect Core 3.1.3.7 lets a client skip.
fn claims_of(id_token: &str) -> Result<Value, LoginFailure> {
    let unreadable = |what: &str| LoginFailure::Unreadable(format!("the ID token {what}"));
    let mut parts = id_token.split('.');
    let (Some(_header), Some(payload), Some(_signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(unreadable("is not three parts"));
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|error| unreadable(&format!("is not base64url: {error}")))?;
    serde_json::from_slice(&bytes).map_err(|error| unreadable(&format!("is not JSON: {error}")))
}

/// The seconds since the epoch.
fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

impl Forges {
    fn issuer_matches(config: &Config, issuer: &str) -> bool {
        let expected = config.issuer.as_deref().unwrap_or(&config.url);
        issuer.trim_end_matches('/') == expected
            || (config.issuer.is_none()
                && forge_endpoint(issuer)
                    .is_some_and(|issuer| forge_endpoint(expected).as_ref() == Some(&issuer)))
    }

    /// Who an `OpenID` Connect Forge says the token is: the ID token, checked, and the username from it or from the userinfo.
    fn openid(
        &self,
        config: &Config,
        userinfo: &str,
        answer: &Value,
        token: &str,
        attempt: &Attempt,
    ) -> Result<(String, String), LoginFailure> {
        let refused = |what: &str| LoginFailure::Refused(format!("the ID token {what}"));
        let id_token = text(answer, "id_token")
            .ok_or_else(|| LoginFailure::Unreadable("the answer has no ID token".to_owned()))?;
        let claims = claims_of(id_token)?;
        if !text(&claims, "iss").is_some_and(|issuer| Self::issuer_matches(config, issuer)) {
            return Err(refused("is of another issuer"));
        }
        let audience = match claims.get("aud") {
            Some(Value::String(one)) => one == &config.client_id,
            Some(Value::Array(many)) => many
                .iter()
                .any(|one| one.as_str() == Some(&config.client_id)),
            _ => false,
        };
        if !audience {
            return Err(refused("is not for this client"));
        }
        let expires = claims.get("exp").and_then(Value::as_i64);
        if expires.is_none_or(|exp| exp + SKEW_SECONDS < now_seconds()) {
            return Err(refused("has expired"));
        }
        if text(&claims, "nonce") != Some(attempt.nonce.as_str()) {
            return Err(refused("is not for this attempt"));
        }
        let subject = text(&claims, "sub")
            .filter(|sub| sub.len() <= 255 && sub.is_ascii())
            .ok_or_else(|| refused("names no subject"))?
            .to_owned();
        if let Some(username) = text(&claims, "preferred_username") {
            return Ok((subject, username.to_owned()));
        }
        // No username in the ID token (Forgejo and Gitea give it only with the `profile` scope): the userinfo says it, for the same subject.
        let info = answered(
            self.agent
                .get(userinfo)
                .header("Accept", "application/json")
                .header("Authorization", &format!("Bearer {token}"))
                .call(),
        )?;
        if text(&info, "sub") != Some(subject.as_str()) {
            return Err(refused("and the userinfo are of different subjects"));
        }
        let username = text(&info, "preferred_username")
            .or_else(|| text(&info, "nickname"))
            .ok_or_else(|| LoginFailure::Unreadable("the Forge gives no username".to_owned()))?;
        Ok((subject, username.to_owned()))
    }

    /// Who GitHub says the token is: its numeric id, which is immutable, and its login.
    fn github(&self, api: &str, token: &str) -> Result<(String, String), LoginFailure> {
        let user = answered(
            self.agent
                .get(&format!("{api}/user"))
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28")
                .header("User-Agent", "jidoka")
                .header("Authorization", &format!("Bearer {token}"))
                .call(),
        )?;
        let id = user
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| LoginFailure::Unreadable("the user has no id".to_owned()))?;
        let login = text(&user, "login")
            .ok_or_else(|| LoginFailure::Unreadable("the user has no login".to_owned()))?;
        Ok((id.to_string(), login.to_owned()))
    }
}
