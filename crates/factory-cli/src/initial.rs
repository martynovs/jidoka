//! The first sign-in of a Factory that has none: the Forge a person signs in with, and who that is. Signing in needs a Forge and the OAuth
//! application the Factory is registered as on it, and setting a Forge through the UI API needs a Factory admin who is signed in, so a fresh
//! Factory is told these by its environment. They are read when the Factory has no sign-in Forge, and never again: what a Factory admin
//! then sets through the UI API is the Forge's, and the environment says nothing more of it.

use anyhow::{Context as _, Result};
use jidoka_auth_forge::{Draft, config_of};
use jidoka_factory_store::{ForgeRow, Registry, forge_secret};
use jidoka_secrets::{Secret, Vault};

/// The first sign-in, as the deployment names it.
#[derive(Debug, Clone)]
pub struct Initial {
    /// The address of the Forge, `https://host` (or `http://localhost:port`).
    pub forge: String,
    /// The username on it of the first Factory admin.
    pub user: String,
    /// The id of the OAuth application registered on the Forge for the Factory.
    pub client_id: String,
    /// Its secret.
    pub client_secret: Secret,
}

impl Initial {
    /// What the arguments say: all four, or none; one without the others is a mistake that is said.
    ///
    /// # Errors
    /// When some of the four are given and not all.
    pub fn of(
        forge: Option<&String>,
        user: Option<&String>,
        client_id: Option<&String>,
        client_secret: Option<&Secret>,
    ) -> Result<Option<Self>> {
        match (forge, user, client_id, client_secret) {
            (None, None, None, None) => Ok(None),
            (Some(forge), Some(user), Some(client_id), Some(client_secret)) => Ok(Some(Self {
                forge: forge.trim_end_matches('/').to_owned(),
                user: user.clone(),
                client_id: client_id.clone(),
                client_secret: client_secret.clone(),
            })),
            _ => anyhow::bail!(
                "the first sign-in needs all of --initial-forge, --initial-user, --initial-client-id and --initial-client-secret"
            ),
        }
    }

    /// The name the Factory gives the Forge: its host, which is what a person sees in the address of the sign-in.
    ///
    /// # Errors
    /// When the address has no host.
    pub fn name(&self) -> Result<String> {
        let host = self
            .forge
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
            .map(|authority| authority.split(':').next().unwrap_or_default())
            .filter(|host| !host.is_empty())
            .with_context(|| format!("{}: the address of a Forge is https://host", self.forge))?;
        Ok(host.to_ascii_lowercase())
    }

    /// The kind of Forge its address says: GitHub and GitLab by their names, and any other is a Forgejo, which Gitea speaks as well.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        let lower = self.forge.to_ascii_lowercase();
        if lower.contains("github") {
            "github"
        } else if lower.contains("gitlab") {
            "gitlab"
        } else {
            "forgejo"
        }
    }

    /// The Factory admin that this names, by the name of the Forge and the username.
    ///
    /// # Errors
    /// When the address has no host.
    pub fn admin(&self) -> Result<(String, String)> {
        Ok((self.name()?, self.user.clone()))
    }

    /// Keep the Forge, with its secret sealed, when the Factory has none; whether it was kept. A Forge that is there is left as it is.
    ///
    /// # Errors
    /// When the Forge is not one the sign-in can use, the Factory has no seed to seal the secret with, or the store fails.
    pub fn keep<S: Registry>(&self, store: &S, vault: Option<&Vault>) -> Result<bool> {
        if !store.sign_in_forges()?.is_empty() {
            return Ok(false);
        }
        let vault =
            vault.context("the first sign-in needs a secret seed: its secret is kept sealed")?;
        let name = self.name()?;
        let secret = self.client_secret.expose().trim();
        let made = config_of(
            &Draft {
                name: name.clone(),
                kind: self.kind().to_owned(),
                url: self.forge.clone(),
                api: None,
                client_id: self.client_id.clone(),
                issuer: None,
                pkce: true,
            },
            secret,
        )
        .map_err(|error| anyhow::anyhow!(error.0))?;
        let row = ForgeRow {
            name: made.name,
            kind: made.kind.name().to_owned(),
            url: made.url,
            api: made.api,
            client_id: made.client_id,
            issuer: None,
            pkce: made.pkce,
            secret_last_four: String::new(),
        };
        let sealed = vault.seal(&forge_secret(&name), &Secret::new(secret))?;
        store.set_sign_in_forge(&row, Some(&sealed))?;
        Ok(true)
    }
}
