//! The Forges a person may sign in with, through the UI API: a Factory admin lists, sets and removes them, and says the secret of each one's
//! OAuth application, which is sealed at once and never read back ([ADR 0010](../../../../docs/adr/0010-secrets-are-envelope-encrypted.md)).
//! What is set is checked as the sign-in will use it. Each change is an Event.

use axum::http::StatusCode;
use jidoka_auth::UserId;
use jidoka_auth_forge::Draft;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::{Error, ForgeRow, Sealed, forge_secret};
use jidoka_secrets::Secret;

use super::config::{Shared, factory_admin, refused};
use super::{Backing, Ui, blocking, failure, kept, refuse};
use crate::clock;

/// The longest secret that is one.
const MAX_SECRET: usize = 4096;

fn view(row: ForgeRow) -> wire::SignInForgeView {
    wire::SignInForgeView {
        name: row.name,
        kind: row.kind,
        url: row.url,
        api: row.api,
        client_id: row.client_id,
        issuer: row.issuer,
        pkce: row.pkce,
        secret_last_four: row.secret_last_four,
    }
}

/// The Forge a setting says, checked as the sign-in will use it. A secret is joined to it for the check: the one that comes with the
/// setting, or, when the Forge keeps the one it has, a stand-in.
fn row_of(
    name: &str,
    setting: &wire::SignInForgeSetting,
    secret: &str,
) -> Result<ForgeRow, Refused> {
    let draft = Draft {
        name: name.to_owned(),
        kind: setting.kind.clone(),
        url: setting.url.clone(),
        api: setting.api.clone(),
        client_id: setting.client_id.clone(),
        issuer: setting.issuer.clone(),
        pkce: setting.pkce.unwrap_or(true),
    };
    let made = jidoka_auth_forge::config_of(&draft, secret).map_err(|error| refused(&error.0))?;
    Ok(ForgeRow {
        name: made.name,
        kind: made.kind.name().to_owned(),
        url: made.url,
        api: made.api,
        client_id: made.client_id,
        issuer: made.issuer,
        pkce: made.pkce,
        secret_last_four: String::new(),
    })
}

/// The secret a setting says, sealed for its Forge's row: none when the setting leaves it out.
fn sealed_secret<S>(
    ui: &Shared<S>,
    name: &str,
    secret: Option<&str>,
) -> Result<Option<Sealed>, Refused> {
    let Some(secret) = secret.map(str::trim) else {
        return Ok(None);
    };
    if secret.is_empty() || secret.len() > MAX_SECRET {
        return Err(refused(&format!(
            "a secret is text of at most {MAX_SECRET} characters"
        )));
    }
    let vault = ui
        .vault
        .as_ref()
        .ok_or_else(|| refused("the Factory has no secret seed to seal a secret with"))?;
    vault
        .seal(&forge_secret(name), &Secret::new(secret))
        .map(Some)
        .map_err(|error| failure(&error.to_string()))
}

async fn list<S: Backing + 'static>(ui: &Shared<S>) -> Result<wire::SignInForgeList, Refused> {
    let rows = blocking(&ui.store, S::sign_in_forges).await?;
    Ok(wire::SignInForgeList {
        forges: rows.into_iter().map(view).collect(),
    })
}

async fn read<S: Backing + 'static>(
    ui: &Shared<S>,
    name: String,
) -> Result<wire::SignInForgeView, Refused> {
    let rows = blocking(&ui.store, S::sign_in_forges).await?;
    rows.into_iter()
        .find(|row| row.name == name)
        .map(view)
        .ok_or_else(|| {
            refuse(
                StatusCode::NOT_FOUND,
                "no person may sign in with such a Forge",
            )
        })
}

async fn set<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    name: String,
    setting: wire::SignInForgeSetting,
) -> Result<wire::SignInForgeView, Refused> {
    let sealed = sealed_secret(ui, &name, setting.client_secret.as_deref())?;
    let held = blocking(&ui.store, S::sign_in_forges).await?;
    // A Forge that keeps the secret it has needs to have one.
    let keeps = held
        .iter()
        .any(|row| row.name == name && !row.secret_last_four.is_empty());
    let secret = match (&setting.client_secret, keeps) {
        (Some(secret), _) => secret.trim(),
        (None, true) => "kept",
        (None, false) => return Err(refused("a new Forge needs the secret of its application")),
    };
    let row = row_of(&name, &setting, secret)?;
    let changed =
        serde_json::json!({"forge": name, "by": user.0, "set": true, "secret": sealed.is_some()});
    let saved = kept(&ui.store, move |store| {
        store.set_sign_in_forge(&row, sealed.as_ref())?;
        store.record_change("forge_changed", &changed.to_string(), clock::now_ms())?;
        store.sign_in_forges()
    })
    .await?
    .map_err(|error| match error {
        Error::ForgeAuthority => refused(&error.to_string()),
        _ => failure(&error.to_string()),
    })?;
    saved
        .into_iter()
        .find(|row| row.name == name)
        .map(view)
        .ok_or_else(|| failure("the Forge was not kept"))
}

async fn remove<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    name: String,
) -> Result<(), Refused> {
    let changed = serde_json::json!({"forge": name, "by": user.0, "set": false});
    let removed = blocking(&ui.store, move |store| {
        let removed = store.remove_sign_in_forge(&name)?;
        if removed {
            store.record_change("forge_changed", &changed.to_string(), clock::now_ms())?;
        }
        Ok(removed)
    })
    .await?;
    if removed {
        Ok(())
    } else {
        Err(refuse(
            StatusCode::NOT_FOUND,
            "no person may sign in with such a Forge",
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ListSignInForges for Ui<S> {
    fn list_sign_in_forges_handler(&self) -> Option<jidoka_api::list_sign_in_forges::Call> {
        let ui = self.shared();
        Some(jidoka_api::list_sign_in_forges::call(move |request, _| {
            let ui = ui.clone();
            async move {
                factory_admin(&ui, &request).await?;
                list(&ui).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ReadSignInForge for Ui<S> {
    fn read_sign_in_forge_handler(&self) -> Option<jidoka_api::read_sign_in_forge::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_sign_in_forge::call(
            move |request, input| {
                let ui = ui.clone();
                async move {
                    factory_admin(&ui, &request).await?;
                    read(&ui, input.name).await
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::SetSignInForge for Ui<S> {
    fn set_sign_in_forge_handler(&self) -> Option<jidoka_api::set_sign_in_forge::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_sign_in_forge::call(
            move |request, input| {
                let ui = ui.clone();
                async move {
                    let user = factory_admin(&ui, &request).await?;
                    set(&ui, user, input.name, input.body).await
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::RemoveSignInForge for Ui<S> {
    fn remove_sign_in_forge_handler(&self) -> Option<jidoka_api::remove_sign_in_forge::Call> {
        let ui = self.shared();
        Some(jidoka_api::remove_sign_in_forge::call(
            move |request, input| {
                let ui = ui.clone();
                async move {
                    let user = factory_admin(&ui, &request).await?;
                    remove(&ui, user, input.name).await
                }
            },
        ))
    }
}
