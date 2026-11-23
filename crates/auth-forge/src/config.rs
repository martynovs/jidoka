//! The Forges a person may sign in with, as the deployment's configuration names them.

use std::path::Path;

use serde::Deserialize;

/// The kind of a Forge: what its endpoints are called, and whether it answers with an ID token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// GitHub, github.com or an Enterprise Server: OAuth, and the API is asked who the token is.
    Github,
    /// GitLab: `OpenID` Connect.
    Gitlab,
    /// Forgejo: `OpenID` Connect.
    Forgejo,
    /// Gitea: `OpenID` Connect.
    Gitea,
}

impl Kind {
    /// The name that the sign-in page lists.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitlab => "gitlab",
            Self::Forgejo => "forgejo",
            Self::Gitea => "gitea",
        }
    }

    /// Whether the Forge answers with an ID token.
    #[must_use]
    pub fn openid(self) -> bool {
        self != Self::Github
    }
}

/// A Forge to sign in with.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    /// The name the Factory gives it: the `forge` of an invitation and of an account.
    pub name: String,
    /// What kind it is.
    pub kind: Kind,
    /// Its address, without a trailing slash: `https://gitlab.example`, or `https://github.com` for GitHub.
    pub url: String,
    /// The API of a GitHub, which is not at its address: `https://api.github.com`, or `{url}/api/v3` of an Enterprise Server.
    pub api: Option<String>,
    /// The id of the OAuth application registered on the Forge for the Factory.
    pub client_id: String,
    /// Its secret: a token that the Factory keeps as secrets are kept, and never shows.
    pub client_secret: String,
    /// What the Forge says its ID tokens are issued by: its address unless the Forge says another.
    pub issuer: String,
    /// Whether the Forge takes a PKCE challenge: all do but an Enterprise Server of GitHub.
    pub pkce: bool,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The secret is a token: it is never shown, not even in a failed test.
        f.debug_struct("Config")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("url", &self.url)
            .field("api", &self.api)
            .field("client_id", &self.client_id)
            .field("client_secret", &"<hidden>")
            .field("issuer", &self.issuer)
            .field("pkce", &self.pkce)
            .finish()
    }
}

/// What is wrong with the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[derive(Deserialize)]
struct Entry {
    name: String,
    kind: Kind,
    url: String,
    #[serde(default)]
    api: Option<String>,
    client_id: String,
    client_secret_file: String,
    #[serde(default)]
    issuer: Option<String>,
    #[serde(default = "yes")]
    pkce: bool,
}

fn yes() -> bool {
    true
}

/// Whether an address is `https`, or `http` to this machine, which the Factory's own tests and a Forge beside it may be.
#[must_use]
pub fn secure(url: &str) -> bool {
    // A host with a user in front of it (`http://localhost:x@evil.example`) is not the host it starts with.
    let authority = url
        .split_once("://")
        .map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""));
    if authority.contains(['@', '\\', ' ']) {
        return false;
    }
    url.starts_with("https://")
        || ["http://127.0.0.1", "http://localhost", "http://[::1]"]
            .iter()
            .any(|own| {
                url.strip_prefix(own)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            })
}

/// The Forges of a configuration: a JSON list of `{name, kind, url, client_id, client_secret_file, issuer?, api?, pkce?}`, the secret read by
/// `read_secret` from the file named.
///
/// # Errors
/// [`ConfigError`] when the text is not such a list, a name is empty or twice, an address is not `https` (or `http` to this machine), or a
/// secret cannot be read.
pub fn from_json(
    text: &str,
    read_secret: impl Fn(&Path) -> std::io::Result<String>,
) -> Result<Vec<Config>, ConfigError> {
    let entries: Vec<Entry> = serde_json::from_str(text).map_err(|error| {
        ConfigError(format!(
            "the Forges to sign in with are a JSON list: {error}"
        ))
    })?;
    let mut seen = std::collections::BTreeSet::new();
    entries
        .into_iter()
        .map(|entry| {
            // A name is a segment of a path of the UI API and the `forge` of an invitation: letters, digits, `.`, `_` and `-`.
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
            if entry.name.is_empty()
                || !entry.name.chars().all(plain)
                || !seen.insert(entry.name.clone())
            {
                return Err(ConfigError(format!(
                    "{:?}: a Forge needs a name of its own, of letters, digits, `.`, `_` and `-`",
                    entry.name
                )));
            }
            let url = entry.url.trim_end_matches('/').to_owned();
            if !secure(&url) {
                return Err(ConfigError(format!("{}: {url} is not https", entry.name)));
            }
            let api = entry.api.map(|api| api.trim_end_matches('/').to_owned());
            // GitHub's API is not at its address: the one of github.com is known, and an Enterprise Server's is said.
            if entry.kind == Kind::Github && api.is_none() && url != "https://github.com" {
                return Err(ConfigError(format!(
                    "{}: a GitHub that is not github.com says where its API is",
                    entry.name
                )));
            }
            if let Some(api) = &api
                && !secure(api)
            {
                return Err(ConfigError(format!("{}: {api} is not https", entry.name)));
            }
            let secret = read_secret(Path::new(&entry.client_secret_file)).map_err(|error| {
                ConfigError(format!(
                    "{}: {}: {error}",
                    entry.name, entry.client_secret_file
                ))
            })?;
            Ok(Config {
                name: entry.name,
                kind: entry.kind,
                issuer: entry.issuer.map_or_else(
                    || url.clone(),
                    |issuer| issuer.trim_end_matches('/').to_owned(),
                ),
                url,
                api,
                client_id: entry.client_id,
                client_secret: secret.trim().to_owned(),
                pkce: entry.pkce,
            })
        })
        .collect()
}
