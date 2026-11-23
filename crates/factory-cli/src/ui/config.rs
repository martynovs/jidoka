//! The configuration of a Project through the UI API ([work](../../../../docs/work.md#configuration-and-briefs)): what the Project's own layer
//! says of a Role, and the Pipelines it holds. Anyone who may read the Project reads them; setting or removing one needs admin Access to it.
//! What is set is checked as the Factory will use it, so that a layer never holds what its readers refuse.

use std::sync::Arc;

use axum::http::StatusCode;
use jidoka_auth::{Access, ProjectId, UserId};
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_domain::agent::AgentKind;
use jidoka_factory_store::{RoleSetting, project_scope};

use super::{Backing, Ui, blocking, caller, forbidden, refuse};
use crate::layers::{MAX_FILE, MAX_MINUTES};
use crate::pipelines;

/// The longest name of a Role or a Pipeline.
const MAX_NAME: usize = 64;

/// What a person may need of a Project's configuration.
#[derive(Clone, Copy)]
enum Need {
    Read,
    Admin,
}

/// The User, once they have the Access that `need` says to the Project.
async fn allowed<S: Backing + 'static>(
    ui: &Shared<S>,
    request: &http::request::Parts,
    project: &str,
    need: Need,
) -> Result<UserId, Refused> {
    let (user, directory) = caller(&ui.store, &ui.callers, &ui.admins, request).await?;
    let project = ProjectId(project.to_owned());
    match need {
        Need::Read if !directory.may_read(user, &project) => {
            Err(forbidden("read Access to the Project is needed"))
        }
        Need::Admin if directory.access(user, &project) != Some(Access::Admin) => {
            Err(forbidden("admin Access to the Project is needed"))
        }
        _ => Ok(user),
    }
}

fn refused(why: &str) -> Refused {
    refuse(StatusCode::UNPROCESSABLE_ENTITY, why)
}

/// A name of a Role or a Pipeline the layers can hold: letters, digits, `-`, `_` and `.`, at most `MAX_NAME`.
fn name_ok(name: &str) -> Result<(), Refused> {
    if name.is_empty()
        || name.len() > MAX_NAME
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(refused(&format!(
            "a name is letters, digits, - _ and ., at most {MAX_NAME}"
        )));
    }
    Ok(())
}

fn view(setting: Option<RoleSetting>) -> wire::RoleView {
    let setting = setting.unwrap_or_default();
    let minutes = |minutes: Option<u32>| minutes.and_then(|minutes| i32::try_from(minutes).ok());
    wire::RoleView {
        section: setting.section,
        kind: setting.kind,
        silent_after: minutes(setting.silent_after),
        wait: minutes(setting.wait),
    }
}

/// A limit in minutes as the layers hold it, or why it is not one.
fn minutes(name: &str, said: Option<i32>) -> Result<Option<u32>, Refused> {
    said.map(|minutes| {
        u32::try_from(minutes)
            .ok()
            .filter(|minutes| (1..=MAX_MINUTES).contains(minutes))
            .ok_or_else(|| refused(&format!("{name} is from 1 to {MAX_MINUTES} minutes")))
    })
    .transpose()
}

/// What a body says of a Role, as the layers hold it.
fn setting_of(said: wire::RoleView) -> Result<RoleSetting, Refused> {
    if let Some(kind) = &said.kind
        && AgentKind::from_name(kind).is_none()
    {
        let known: Vec<&str> = AgentKind::ALL.iter().map(|kind| kind.name()).collect();
        return Err(refused(&format!(
            "{kind:?} is not a kind of Agent: {}",
            known.join(", ")
        )));
    }
    let section = said.section.filter(|text| !text.trim().is_empty());
    if section.as_ref().is_some_and(|text| text.len() > MAX_FILE) {
        return Err(refused("the section is too long"));
    }
    Ok(RoleSetting {
        section,
        kind: said.kind,
        silent_after: minutes("silentAfter", said.silent_after)?,
        wait: minutes("wait", said.wait)?,
    })
}

impl<S: Backing + 'static> jidoka_api::ReadRole for Ui<S> {
    fn read_role_handler(&self) -> Option<jidoka_api::read_role::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_role::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Read).await?;
                name_ok(&input.role)?;
                let scope = project_scope(&input.project);
                let setting = blocking(&ui.store, move |store| {
                    store.role_setting(&scope, &input.role)
                })
                .await?;
                Ok(view(setting))
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::SetRole for Ui<S> {
    fn set_role_handler(&self) -> Option<jidoka_api::set_role::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_role::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Admin).await?;
                name_ok(&input.role)?;
                let setting = setting_of(input.body)?;
                let scope = project_scope(&input.project);
                let role = input.role;
                blocking(&ui.store, move |store| {
                    store.set_role_setting(&scope, &role, &setting)?;
                    store.role_setting(&scope, &role)
                })
                .await
                .map(view)
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ListPipelines for Ui<S> {
    fn list_pipelines_handler(&self) -> Option<jidoka_api::list_pipelines::Call> {
        let ui = self.shared();
        Some(jidoka_api::list_pipelines::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Read).await?;
                let scope = project_scope(&input.project);
                let names = blocking(&ui.store, move |store| store.pipeline_names(&scope)).await?;
                Ok(wire::PipelineNames { names })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ReadPipeline for Ui<S> {
    fn read_pipeline_handler(&self) -> Option<jidoka_api::read_pipeline::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_pipeline::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Read).await?;
                name_ok(&input.name)?;
                let scope = project_scope(&input.project);
                let name = input.name;
                let held = blocking(&ui.store, move |store| store.pipeline(&scope, &name)).await?;
                held.map(|body| wire::PipelineBody { body }).ok_or_else(|| {
                    refuse(StatusCode::NOT_FOUND, "the layer holds no such Pipeline")
                })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::SetPipeline for Ui<S> {
    fn set_pipeline_handler(&self) -> Option<jidoka_api::set_pipeline::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_pipeline::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Admin).await?;
                name_ok(&input.name)?;
                let text = input.body.body;
                if text.len() > MAX_FILE {
                    return Err(refused("the Pipeline is too long"));
                }
                pipelines::parse(&text)
                    .map_err(|why| refused(&format!("not a Pipeline: {why}")))?;
                let scope = project_scope(&input.project);
                let name = input.name;
                let kept = text.clone();
                blocking(&ui.store, move |store| {
                    store.set_pipeline(&scope, &name, Some(&kept))
                })
                .await?;
                Ok(wire::PipelineBody { body: text })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ClearPipeline for Ui<S> {
    fn clear_pipeline_handler(&self) -> Option<jidoka_api::clear_pipeline::Call> {
        let ui = self.shared();
        Some(jidoka_api::clear_pipeline::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Admin).await?;
                name_ok(&input.name)?;
                let scope = project_scope(&input.project);
                let name = input.name;
                let removed = blocking(&ui.store, move |store| {
                    let held = store.pipeline(&scope, &name)?;
                    if held.is_some() {
                        store.set_pipeline(&scope, &name, None)?;
                    }
                    Ok(held.is_some())
                })
                .await?;
                if removed {
                    Ok(())
                } else {
                    Err(refuse(
                        StatusCode::NOT_FOUND,
                        "the layer holds no such Pipeline",
                    ))
                }
            }
        }))
    }
}

/// The pieces of a [`Ui`] a handler of the configuration keeps.
struct Shared<S> {
    store: Arc<S>,
    callers: Arc<dyn super::Callers>,
    admins: Arc<Vec<(String, String)>>,
}

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            callers: Arc::clone(&self.callers),
            admins: Arc::clone(&self.admins),
        }
    }
}

impl<S: Backing + 'static> Ui<S> {
    fn shared(&self) -> Shared<S> {
        Shared {
            store: Arc::clone(&self.store),
            callers: Arc::clone(&self.callers),
            admins: Arc::clone(&self.admins),
        }
    }
}
