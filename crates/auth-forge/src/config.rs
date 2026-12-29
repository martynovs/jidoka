//! The Forges a person may sign in with, as the Factory is told them.

use jidoka_auth::forge_endpoint;

/// The kind of a Forge: what its endpoints are called, and whether it answers with an ID token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    /// The kind that a name says: `github`, `gitlab`, `forgejo` or `gitea`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Github, Self::Gitlab, Self::Forgejo, Self::Gitea]
            .into_iter()
            .find(|kind| kind.name() == name)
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
    /// What the Forge says its ID tokens are issued by, when it is not its address.
    pub issuer: Option<String>,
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

/// What a Forge to sign in with is told to be, before its secret is joined to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// The name the Factory gives it: letters, digits, `.`, `_` and `-`.
    pub name: String,
    /// The name of its kind: `github`, `gitlab`, `forgejo` or `gitea`.
    pub kind: String,
    /// Its address.
    pub url: String,
    /// The API of a GitHub that is not github.com.
    pub api: Option<String>,
    /// The id of the OAuth application registered on the Forge for the Factory.
    pub client_id: String,
    /// What the Forge says its ID tokens are issued by, if it is not its address.
    pub issuer: Option<String>,
    /// Whether the Forge takes a PKCE challenge.
    pub pkce: bool,
}

/// The Forge to sign in with that a draft and a secret make.
///
/// # Errors
/// [`ConfigError`] when the name is empty or does not fit a path, the kind is not one, an address is not `https` (or `http` to this machine),
/// the client id or the secret is empty, or a GitHub that is not github.com does not say where its API is.
pub fn config_of(draft: &Draft, client_secret: &str) -> Result<Config, ConfigError> {
    // A name is a segment of a path of the UI API and the `forge` of an invitation: letters, digits, `.`, `_` and `-`.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if draft.name.is_empty() || !draft.name.chars().all(plain) {
        return Err(ConfigError(format!(
            "{:?}: a Forge needs a name of its own, of letters, digits, `.`, `_` and `-`",
            draft.name
        )));
    }
    let name = &draft.name;
    let kind = Kind::from_name(&draft.kind)
        .ok_or_else(|| ConfigError(format!("{name}: {:?} is not a kind of Forge", draft.kind)))?;
    let url = draft.url.trim_end_matches('/').to_owned();
    let unfit = |field: &str| {
        ConfigError(format!(
            "{name}: {field} is not https or local http with a host and no credentials, query, or fragment"
        ))
    };
    let address = forge_endpoint(&url)
        .filter(|address| secure(address.as_str()))
        .ok_or_else(|| unfit("Forge URL"))?;
    let api = draft
        .api
        .as_ref()
        .map(|api| api.trim_end_matches('/').to_owned());
    // GitHub's API is not at its address: the one of github.com is known, and an Enterprise Server's is said.
    if kind == Kind::Github && api.is_none() && address.as_str() != "https://github.com/" {
        return Err(ConfigError(format!(
            "{name}: a GitHub that is not github.com says where its API is"
        )));
    }
    if let Some(api) = &api
        && !forge_endpoint(api).is_some_and(|address| secure(address.as_str()))
    {
        return Err(unfit("API URL"));
    }
    if draft.client_id.trim().is_empty() || client_secret.trim().is_empty() {
        return Err(ConfigError(format!(
            "{name}: a Forge needs the id and the secret of its OAuth application"
        )));
    }
    Ok(Config {
        name: draft.name.clone(),
        kind,
        issuer: draft
            .issuer
            .as_ref()
            .map(|issuer| issuer.trim_end_matches('/').to_owned()),
        url,
        api,
        client_id: draft.client_id.clone(),
        client_secret: client_secret.trim().to_owned(),
        pkce: draft.pkce,
    })
}
