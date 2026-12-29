//! The Projects the Factory tracks, through the UI API: a Factory admin lists, sets and removes them, and says each one's token, which is
//! sealed at once and never read back ([ADR 0010](../../../../docs/adr/0010-secrets-are-envelope-encrypted.md)). Each change is an Event.

use axum::http::StatusCode;
use jidoka_auth::UserId;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::{Error, ProjectRow, Sealed, project_token};
use jidoka_secrets::Secret;

use super::config::{Shared, factory_admin, name_ok, refused};
use super::{Backing, Ui, blocking, failure, kept, refuse};
use crate::clock;

/// The kinds of Forge a Project may be on.
const KINDS: [&str; 4] = ["forgejo", "gitea", "github", "gitlab"];

/// The longest token that is a token.
const MAX_TOKEN: usize = 4096;

fn view(row: ProjectRow) -> wire::ProjectView {
    wire::ProjectView {
        id: row.id,
        forge: row.forge,
        url: row.url,
        repo: row.repo,
        close_on_completion: row.close_on_completion,
        token_last_four: row.token_last_four,
    }
}

/// The Project a setting says, checked as the Factory will use it.
fn row_of(id: &str, setting: &wire::ProjectSetting) -> Result<ProjectRow, Refused> {
    if !KINDS.contains(&setting.forge.as_str()) {
        return Err(refused(&format!("a Forge is one of {}", KINDS.join(", "))));
    }
    let url = setting.url.trim_end_matches('/');
    if !jidoka_auth_forge::secure(url) {
        return Err(refused(
            "the address of a Forge is https, or http to this machine",
        ));
    }
    let named = setting.repo.rsplit_once('/').is_some_and(|(owner, name)| {
        !owner.is_empty() && !name.is_empty() && !setting.repo.chars().any(char::is_whitespace)
    });
    if !named || setting.repo.len() > 200 {
        return Err(refused("a repository is owner/name"));
    }
    Ok(ProjectRow {
        id: id.to_owned(),
        forge: setting.forge.clone(),
        url: url.to_owned(),
        repo: setting.repo.clone(),
        close_on_completion: setting.close_on_completion.unwrap_or(true),
        token_last_four: String::new(),
    })
}

/// The token a setting says, sealed for its Project's row: none when the setting leaves it out.
fn sealed_token<S>(
    ui: &Shared<S>,
    id: &str,
    token: Option<&str>,
) -> Result<Option<Sealed>, Refused> {
    let Some(token) = token.map(str::trim) else {
        return Ok(None);
    };
    if token.is_empty() || token.len() > MAX_TOKEN {
        return Err(refused(&format!(
            "a token is text of at most {MAX_TOKEN} characters"
        )));
    }
    let vault = ui
        .vault
        .as_ref()
        .ok_or_else(|| refused("the Factory has no secret seed to seal a token with"))?;
    vault
        .seal(&project_token(id), &Secret::new(token))
        .map(Some)
        .map_err(|error| failure(&error.to_string()))
}

async fn list<S: Backing + 'static>(ui: &Shared<S>) -> Result<wire::ProjectList, Refused> {
    let rows = blocking(&ui.store, S::projects).await?;
    Ok(wire::ProjectList {
        projects: rows.into_iter().map(view).collect(),
    })
}

async fn read<S: Backing + 'static>(
    ui: &Shared<S>,
    id: String,
) -> Result<wire::ProjectView, Refused> {
    let rows = blocking(&ui.store, S::projects).await?;
    rows.into_iter()
        .find(|row| row.id == id)
        .map(view)
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "the Factory tracks no such Project"))
}

async fn set<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    id: String,
    setting: wire::ProjectSetting,
) -> Result<wire::ProjectView, Refused> {
    name_ok(&id)?;
    let row = row_of(&id, &setting)?;
    let sealed = sealed_token(ui, &id, setting.token.as_deref())?;
    let others = blocking(&ui.store, S::projects).await?;
    if let Some(other) = others
        .iter()
        .find(|other| other.id != id && other.url == row.url && other.repo == row.repo)
    {
        return Err(refused(&format!(
            "{} has this repository already",
            other.id
        )));
    }
    let changed =
        serde_json::json!({"project": id, "by": user.0, "set": true, "token": sealed.is_some()});
    let saved = kept(&ui.store, move |store| {
        store.set_project(&row, sealed.as_ref())?;
        store.record_change("project_changed", &changed.to_string(), clock::now_ms())?;
        store.projects()
    })
    .await?
    .map_err(|error| match error {
        Error::ProjectRepository => refused(&error.to_string()),
        _ => failure(&error.to_string()),
    })?;
    saved
        .into_iter()
        .find(|row| row.id == id)
        .map(view)
        .ok_or_else(|| failure("the Project was not kept"))
}

async fn remove<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    id: String,
) -> Result<(), Refused> {
    let changed = serde_json::json!({"project": id, "by": user.0, "set": false});
    let removed = blocking(&ui.store, move |store| {
        let removed = store.remove_project(&id)?;
        if removed {
            store.record_change("project_changed", &changed.to_string(), clock::now_ms())?;
        }
        Ok(removed)
    })
    .await?;
    if removed {
        Ok(())
    } else {
        Err(refuse(
            StatusCode::NOT_FOUND,
            "the Factory tracks no such Project",
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ListProjects for Ui<S> {
    fn list_projects_handler(&self) -> Option<jidoka_api::list_projects::Call> {
        let ui = self.shared();
        Some(jidoka_api::list_projects::call(move |request, _| {
            let ui = ui.clone();
            async move {
                factory_admin(&ui, &request).await?;
                list(&ui).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ReadProject for Ui<S> {
    fn read_project_handler(&self) -> Option<jidoka_api::read_project::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_project::call(move |request, input| {
            let ui = ui.clone();
            async move {
                factory_admin(&ui, &request).await?;
                read(&ui, input.project).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::SetProject for Ui<S> {
    fn set_project_handler(&self) -> Option<jidoka_api::set_project::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_project::call(move |request, input| {
            let ui = ui.clone();
            async move {
                let user = factory_admin(&ui, &request).await?;
                set(&ui, user, input.project, input.body).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::RemoveProject for Ui<S> {
    fn remove_project_handler(&self) -> Option<jidoka_api::remove_project::Call> {
        let ui = self.shared();
        Some(jidoka_api::remove_project::call(move |request, input| {
            let ui = ui.clone();
            async move {
                let user = factory_admin(&ui, &request).await?;
                remove(&ui, user, input.project).await
            }
        }))
    }
}
