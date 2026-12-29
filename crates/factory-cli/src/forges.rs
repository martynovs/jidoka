//! The Forges a person may sign in with, as the store holds them: read again at every call, so that a Forge a Factory admin sets or removes is
//! offered or not at the next one, each with the secret of its application opened as it is used.

use std::sync::Arc;

use jidoka_auth::{Account, Attempt, ForgeLogin, LoginFailure};
use jidoka_auth_forge::{Draft, Forges, config_of};
use jidoka_factory_store::{ForgeRow, Registry, forge_secret};
use jidoka_secrets::Vault;

/// The Forges that the store holds.
pub struct Stored<S> {
    store: Arc<S>,
    vault: Option<Arc<Vault>>,
}

impl<S: Registry> Stored<S> {
    /// The Forges of `store`, their secrets opened by `vault`.
    #[must_use]
    pub fn new(store: Arc<S>, vault: Option<Arc<Vault>>) -> Self {
        Self { store, vault }
    }

    /// The Forges as they are now: one whose secret does not open is not offered, and is said in the log.
    fn current(&self) -> Forges {
        let rows = self.store.sign_in_forges().unwrap_or_else(|error| {
            tracing::warn!(%error, "the Forges to sign in with could not be read");
            Vec::new()
        });
        Forges::new(
            rows.iter()
                .filter_map(|row| match self.config_of(row) {
                    Ok(config) => Some(config),
                    Err(why) => {
                        tracing::warn!(forge = %row.name, %why, "a Forge to sign in with cannot be used");
                        None
                    }
                })
                .collect(),
        )
    }

    fn config_of(&self, row: &ForgeRow) -> Result<jidoka_auth_forge::Config, String> {
        let name = forge_secret(&row.name);
        let sealed = self
            .store
            .secret(&name)
            .map_err(|error| error.to_string())?
            .ok_or("it has no secret")?;
        let vault = self
            .vault
            .as_ref()
            .ok_or("the Factory has no secret seed to open its secret with")?;
        let secret = vault
            .open(&name, &sealed)
            .map_err(|error| format!("its secret does not open: {error}"))?;
        let draft = Draft {
            name: row.name.clone(),
            kind: row.kind.clone(),
            url: row.url.clone(),
            api: row.api.clone(),
            client_id: row.client_id.clone(),
            issuer: row.issuer.clone(),
            pkce: row.pkce,
        };
        config_of(&draft, secret.expose()).map_err(|error| error.0)
    }
}

impl<S: Registry> ForgeLogin for Stored<S> {
    fn forges(&self) -> Vec<(String, String)> {
        self.current().forges()
    }

    fn authorize_url(&self, forge: &str, redirect_uri: &str, attempt: &Attempt) -> Option<String> {
        self.current().authorize_url(forge, redirect_uri, attempt)
    }

    fn identify(
        &self,
        forge: &str,
        redirect_uri: &str,
        code: &str,
        attempt: &Attempt,
        authorized_at: &str,
    ) -> Result<Account, LoginFailure> {
        self.current()
            .identify(forge, redirect_uri, code, attempt, authorized_at)
    }
}
