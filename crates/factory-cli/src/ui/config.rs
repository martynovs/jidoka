//! The configuration of a Project through the UI API ([work](../../../../docs/work.md#configuration-and-briefs)): what the Project's own layer
//! says of a Role, and the Pipelines it holds. Anyone who may read the Project reads them; setting or removing one needs admin Access to it.
//! What is set is checked as the Factory will use it, so that a layer never holds what its readers refuse.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use jidoka_auth::{Access, ProjectId, UserId};
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_domain::agent::AgentKind;
use jidoka_domain::pipeline::{Next, Outcome, Pipeline, Step, StepName};
use jidoka_factory_store::{GLOBAL, RoleSetting, project_scope};

use super::{Backing, Ui, blocking, caller, forbidden, refuse};
use crate::clock;
use crate::layers::{MAX_FILE, MAX_MINUTES};
use crate::pipelines;

/// The longest name of a Role or a Pipeline.
const MAX_NAME: usize = 64;

/// What a person may need of a Project's configuration.
#[derive(Clone, Copy)]
pub(super) enum Need {
    Read,
    Write,
    Admin,
}

/// The User, once they have the Access that `need` says to the Project.
pub(super) async fn allowed<S: Backing + 'static>(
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
        Need::Write if !directory.may_answer(user, &project) => {
            Err(forbidden("write Access to the Project is needed"))
        }
        Need::Admin if directory.access(user, &project) != Some(Access::Admin) => {
            Err(forbidden("admin Access to the Project is needed"))
        }
        _ => Ok(user),
    }
}

pub(super) fn refused(why: &str) -> Refused {
    refuse(StatusCode::UNPROCESSABLE_ENTITY, why)
}

/// A name of a Role or a Pipeline the layers can hold: letters, digits, `-`, `_` and `.`, at most `MAX_NAME`.
pub(super) fn name_ok(name: &str) -> Result<(), Refused> {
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
        read_only: setting.read_only,
        silent_after: minutes(setting.silent_after),
        wait: minutes(setting.wait),
        fast_after: minutes(setting.fast_after),
        slow_after: minutes(setting.slow_after),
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
    let (fast_after, slow_after) = (
        minutes("fastAfter", said.fast_after)?,
        minutes("slowAfter", said.slow_after)?,
    );
    if fast_after
        .zip(slow_after)
        .is_some_and(|(fast, slow)| slow < fast)
    {
        return Err(refused("slowAfter is not before fastAfter"));
    }
    Ok(RoleSetting {
        section,
        kind: said.kind,
        read_only: said.read_only,
        silent_after: minutes("silentAfter", said.silent_after)?,
        wait: minutes("wait", said.wait)?,
        fast_after,
        slow_after,
        ..RoleSetting::default()
    })
}

/// The User, once they are a Factory admin: the global layer is theirs alone.
pub(super) async fn factory_admin<S: Backing + 'static>(
    ui: &Shared<S>,
    request: &http::request::Parts,
) -> Result<UserId, Refused> {
    let (user, directory) = caller(&ui.store, &ui.callers, &ui.admins, request).await?;
    if directory.is_factory_admin(user) {
        Ok(user)
    } else {
        Err(forbidden("a Factory admin is needed"))
    }
}

/// What a layer says of a Role.
async fn role_in<S: Backing + 'static>(
    ui: &Shared<S>,
    scope: String,
    role: String,
) -> Result<wire::RoleView, Refused> {
    name_ok(&role)?;
    Ok(view(
        blocking(&ui.store, move |store| store.role_setting(&scope, &role)).await?,
    ))
}

/// A layer says this of a Role from now on, and the change is recorded as an Event.
async fn set_role_in<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    scope: String,
    role: String,
    said: wire::RoleView,
) -> Result<wire::RoleView, Refused> {
    name_ok(&role)?;
    let setting = setting_of(said)?;
    let changed = serde_json::json!({"scope": scope, "role": role, "by": user.0, "set": setting != RoleSetting::default()});
    blocking(&ui.store, move |store| {
        store.set_role_setting(&scope, &role, &setting)?;
        store.record_change("role_changed", &changed.to_string(), clock::now_ms())?;
        store.role_setting(&scope, &role)
    })
    .await
    .map(view)
}

/// The names of the Pipelines a layer holds.
async fn pipelines_in<S: Backing + 'static>(
    ui: &Shared<S>,
    scope: String,
) -> Result<wire::PipelineNames, Refused> {
    let names = blocking(&ui.store, move |store| store.pipeline_names(&scope)).await?;
    Ok(wire::PipelineNames { names })
}

/// A Pipeline a layer holds.
async fn pipeline_in<S: Backing + 'static>(
    ui: &Shared<S>,
    scope: String,
    name: String,
) -> Result<wire::PipelineBody, Refused> {
    name_ok(&name)?;
    let held = blocking(&ui.store, move |store| store.pipeline(&scope, &name)).await?;
    held.map(|pipeline| view_of(&pipeline))
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "the layer holds no such Pipeline"))
}

/// The Pipeline a body says, checked as the Factory will use it.
fn pipeline_of(body: wire::PipelineBody) -> Result<Pipeline, String> {
    if body.steps.len() > pipelines::MAX_STEPS {
        return Err(format!(
            "a Pipeline has at most {} steps",
            pipelines::MAX_STEPS
        ));
    }
    let steps = body
        .steps
        .into_iter()
        .map(|step| {
            let mut routes = BTreeMap::new();
            for route in step.routes {
                let next = route
                    .next
                    .map_or(Next::End, |target| Next::Step(StepName(target)));
                if routes
                    .insert(Outcome(route.outcome.clone()), next)
                    .is_some()
                {
                    return Err(format!(
                        "the outcome {} of the step {} is routed twice",
                        route.outcome, step.name
                    ));
                }
            }
            Ok(Step {
                name: StepName(step.name),
                role: step.role,
                optional: step.optional.unwrap_or(false),
                factory_merge: step.factory_merge.unwrap_or_default(),
                routes,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Pipeline::new(steps).map_err(|invalid| format!("{invalid:?}"))
}

/// A Pipeline as the API says it.
fn view_of(pipeline: &Pipeline) -> wire::PipelineBody {
    wire::PipelineBody {
        steps: pipeline
            .steps()
            .map(|step| wire::PipelineStep {
                name: step.name.0.clone(),
                role: step.role.clone(),
                optional: Some(step.optional),
                factory_merge: step.factory_merge.then_some(true),
                routes: step
                    .routes
                    .iter()
                    .map(|(outcome, next)| wire::PipelineRoute {
                        outcome: outcome.0.clone(),
                        next: match next {
                            Next::Step(target) => Some(target.0.clone()),
                            Next::End => None,
                        },
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// A layer holds this Pipeline from now on, if it is one, and the change is recorded as an Event.
async fn set_pipeline_in<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    scope: String,
    name: String,
    body: wire::PipelineBody,
) -> Result<wire::PipelineBody, Refused> {
    name_ok(&name)?;
    let pipeline = pipeline_of(body).map_err(|why| refused(&format!("not a Pipeline: {why}")))?;
    let changed = serde_json::json!({"scope": scope, "pipeline": name, "by": user.0, "set": true});
    let kept = pipeline.clone();
    blocking(&ui.store, move |store| {
        store.set_pipeline(&scope, &name, Some(&kept))?;
        store.record_change("pipeline_changed", &changed.to_string(), clock::now_ms())
    })
    .await?;
    Ok(view_of(&pipeline))
}

/// A layer holds no Pipeline of the name, and the change is recorded as an Event.
async fn clear_pipeline_in<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    scope: String,
    name: String,
) -> Result<(), Refused> {
    name_ok(&name)?;
    let changed = serde_json::json!({"scope": scope, "pipeline": name, "by": user.0, "set": false});
    let removed = blocking(&ui.store, move |store| {
        let held = store.pipeline(&scope, &name)?;
        if held.is_some() {
            store.set_pipeline(&scope, &name, None)?;
            store.record_change("pipeline_changed", &changed.to_string(), clock::now_ms())?;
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

impl<S: Backing + 'static> jidoka_api::ReadRole for Ui<S> {
    fn read_role_handler(&self) -> Option<jidoka_api::read_role::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_role::call(move |request, input| {
            let ui = ui.clone();
            async move {
                allowed(&ui, &request, &input.project, Need::Read).await?;
                role_in(&ui, project_scope(&input.project), input.role).await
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
                let user = allowed(&ui, &request, &input.project, Need::Admin).await?;
                set_role_in(
                    &ui,
                    user,
                    project_scope(&input.project),
                    input.role,
                    input.body,
                )
                .await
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
                pipelines_in(&ui, project_scope(&input.project)).await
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
                pipeline_in(&ui, project_scope(&input.project), input.name).await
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
                let user = allowed(&ui, &request, &input.project, Need::Admin).await?;
                set_pipeline_in(
                    &ui,
                    user,
                    project_scope(&input.project),
                    input.name,
                    input.body,
                )
                .await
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
                let user = allowed(&ui, &request, &input.project, Need::Admin).await?;
                clear_pipeline_in(&ui, user, project_scope(&input.project), input.name).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ReadGlobalRole for Ui<S> {
    fn read_global_role_handler(&self) -> Option<jidoka_api::read_global_role::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_global_role::call(move |request, input| {
            let ui = ui.clone();
            async move {
                factory_admin(&ui, &request).await?;
                role_in(&ui, GLOBAL.to_owned(), input.role).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::SetGlobalRole for Ui<S> {
    fn set_global_role_handler(&self) -> Option<jidoka_api::set_global_role::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_global_role::call(move |request, input| {
            let ui = ui.clone();
            async move {
                let user = factory_admin(&ui, &request).await?;
                set_role_in(&ui, user, GLOBAL.to_owned(), input.role, input.body).await
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::ListGlobalPipelines for Ui<S> {
    fn list_global_pipelines_handler(&self) -> Option<jidoka_api::list_global_pipelines::Call> {
        let ui = self.shared();
        Some(jidoka_api::list_global_pipelines::call(
            move |request, _| {
                let ui = ui.clone();
                async move {
                    factory_admin(&ui, &request).await?;
                    pipelines_in(&ui, GLOBAL.to_owned()).await
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ReadGlobalPipeline for Ui<S> {
    fn read_global_pipeline_handler(&self) -> Option<jidoka_api::read_global_pipeline::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_global_pipeline::call(
            move |request, input| {
                let ui = ui.clone();
                async move {
                    factory_admin(&ui, &request).await?;
                    pipeline_in(&ui, GLOBAL.to_owned(), input.name).await
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::SetGlobalPipeline for Ui<S> {
    fn set_global_pipeline_handler(&self) -> Option<jidoka_api::set_global_pipeline::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_global_pipeline::call(
            move |request, input| {
                let ui = ui.clone();
                async move {
                    let user = factory_admin(&ui, &request).await?;
                    set_pipeline_in(&ui, user, GLOBAL.to_owned(), input.name, input.body).await
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::ClearGlobalPipeline for Ui<S> {
    fn clear_global_pipeline_handler(&self) -> Option<jidoka_api::clear_global_pipeline::Call> {
        let ui = self.shared();
        Some(jidoka_api::clear_global_pipeline::call(
            move |request, input| {
                let ui = ui.clone();
                async move {
                    let user = factory_admin(&ui, &request).await?;
                    clear_pipeline_in(&ui, user, GLOBAL.to_owned(), input.name).await
                }
            },
        ))
    }
}

/// The pieces of a [`Ui`] a handler of the configuration keeps.
pub(super) struct Shared<S> {
    pub(super) store: Arc<S>,
    callers: Arc<dyn super::Callers>,
    admins: Arc<Vec<(String, String)>>,
    pub(super) vault: Option<Arc<jidoka_secrets::Vault>>,
}

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            callers: Arc::clone(&self.callers),
            admins: Arc::clone(&self.admins),
            vault: self.vault.clone(),
        }
    }
}

impl<S: Backing + 'static> Ui<S> {
    pub(super) fn shared(&self) -> Shared<S> {
        Shared {
            store: Arc::clone(&self.store),
            callers: Arc::clone(&self.callers),
            admins: Arc::clone(&self.admins),
            vault: self.vault.clone(),
        }
    }
}
