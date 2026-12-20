//! Factory admin HTTP endpoints for viewing Factory/Outpost versions and triggering self-updates.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::{NewUpdateRequest, UpdateQueued, UpdateRequestRow};

use super::{Backing, Ui, caller, failure, forbidden, refuse};
use crate::clock;
use crate::update::{factory_build_sha, factory_version, new_update_id, validate_target_version};

const RECENT_LIMIT: u32 = 50;

fn view_update(row: UpdateRequestRow) -> wire::UpdateRequestView {
    wire::UpdateRequestView {
        id: row.id,
        target_kind: row.target_kind,
        target_id: row.target_id,
        requested_by: row.requested_by.0.to_string(),
        requested_at: row.requested_at,
        target_version: row.target_version,
        status: row.status,
        from_version: row.from_version,
        to_version: row.to_version,
        error: row.error,
        updated_at: row.updated_at,
    }
}

async fn require_admin<S: Backing + 'static>(
    store: &Arc<S>,
    callers: &Arc<dyn super::Callers>,
    admins: &Arc<Vec<(String, String)>>,
    request: &http::request::Parts,
) -> Result<jidoka_auth::UserId, Refused> {
    let (user, directory) = caller(store, callers, admins, request).await?;
    if !directory.is_factory_admin(user) {
        return Err(forbidden("only Factory admins may manage updates"));
    }
    Ok(user)
}

impl<S: Backing + 'static> jidoka_api::GetUpdates for Ui<S> {
    fn get_updates_handler(&self) -> Option<jidoka_api::get_updates::Call> {
        let (store, callers, admins, outposts, updater) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.outposts.clone(),
            Arc::clone(&self.updater),
        );
        Some(jidoka_api::get_updates::call(move |request, _| {
            let (store, callers, admins, outposts, updater) = (
                Arc::clone(&store),
                Arc::clone(&callers),
                Arc::clone(&admins),
                outposts.clone(),
                Arc::clone(&updater),
            );
            async move {
                require_admin(&store, &callers, &admins, &request).await?;
                let registered = outposts.ids();
                let reg_for_store = registered.clone();
                let s = Arc::clone(&store);
                let (versions, recent, active_factory, active_by_outpost) =
                    tokio::task::spawn_blocking(move || {
                        let versions = s.outpost_versions()?;
                        let recent = s.list_updates(RECENT_LIMIT)?;
                        let active_factory = s.pending_update_for_factory()?;
                        let mut active = BTreeMap::new();
                        for id in reg_for_store {
                            if let Some(row) = s.pending_update_for_outpost(&id)? {
                                active.insert(id, row);
                            }
                        }
                        Ok::<_, jidoka_factory_store::Error>((
                            versions,
                            recent,
                            active_factory,
                            active,
                        ))
                    })
                    .await
                    .map_err(|e| failure(&e.to_string()))?
                    .map_err(|e| failure(&e.to_string()))?;

                let mut version_by_id: BTreeMap<String, jidoka_factory_store::OutpostVersionRow> =
                    versions
                        .into_iter()
                        .map(|v| (v.outpost.clone(), v))
                        .collect();
                let mut active_by_outpost = active_by_outpost;
                let active_factory = active_factory.map(view_update);

                let outpost_views = registered
                    .into_iter()
                    .map(|id| {
                        let ver = version_by_id.remove(&id);
                        let active = active_by_outpost.remove(&id).map(view_update);
                        wire::OutpostVersionView {
                            id: wire::OutpostId(id),
                            version: ver.as_ref().map(|v| v.version.clone()),
                            build_sha: ver.as_ref().and_then(|v| v.build_sha.clone()),
                            reported_at: ver.map(|v| v.reported_at),
                            active_update: active,
                        }
                    })
                    .collect();

                Ok(wire::UpdatesOverview {
                    factory: wire::FactoryUpdateInfo {
                        version: factory_version().to_owned(),
                        build_sha: factory_build_sha().map(str::to_owned),
                        update_configured: updater.is_configured(),
                        active_update: active_factory,
                    },
                    outposts: outpost_views,
                    recent: recent.into_iter().map(view_update).collect(),
                })
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::TriggerFactoryUpdate for Ui<S> {
    fn trigger_factory_update_handler(&self) -> Option<jidoka_api::trigger_factory_update::Call> {
        let (store, callers, admins, updater) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            Arc::clone(&self.updater),
        );
        Some(jidoka_api::trigger_factory_update::call(
            move |request, input| {
                let (store, callers, admins, updater) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    Arc::clone(&updater),
                );
                async move {
                    let user = require_admin(&store, &callers, &admins, &request).await?;
                    if !updater.is_configured() {
                        return Err(refuse(
                            StatusCode::CONFLICT,
                            "Factory self-update is not configured (set --update-command / JIDOKA_UPDATE_COMMAND)",
                        ));
                    }
                    let target_version =
                        validate_target_version(input.body.and_then(|b| b.target_version))
                            .map_err(|msg| refuse(StatusCode::CONFLICT, &msg))?;
                    let req = NewUpdateRequest {
                        id: new_update_id(),
                        target_kind: "factory".to_owned(),
                        target_id: "factory".to_owned(),
                        requested_by: user,
                        target_version,
                        from_version: Some(factory_version().to_owned()),
                        requested_at: clock::now_ms(),
                    };
                    let s = Arc::clone(&store);
                    let queued = tokio::task::spawn_blocking(move || s.request_update(&req))
                        .await
                        .map_err(|e| failure(&e.to_string()))?
                        .map_err(|e| failure(&e.to_string()))?;
                    match queued {
                        UpdateQueued::Queued(row) => {
                            updater.spawn_update(Arc::clone(&store), (*row).clone());
                            Ok(view_update(*row))
                        }
                        UpdateQueued::AlreadyInProgress => Err(refuse(
                            StatusCode::CONFLICT,
                            "a Factory self-update is already pending or in progress",
                        )),
                    }
                }
            },
        ))
    }
}

impl<S: Backing + 'static> jidoka_api::TriggerOutpostUpdate for Ui<S> {
    fn trigger_outpost_update_handler(&self) -> Option<jidoka_api::trigger_outpost_update::Call> {
        let (store, callers, admins, outposts) = (
            Arc::clone(&self.store),
            Arc::clone(&self.callers),
            Arc::clone(&self.admins),
            self.outposts.clone(),
        );
        Some(jidoka_api::trigger_outpost_update::call(
            move |request, input| {
                let (store, callers, admins, outposts) = (
                    Arc::clone(&store),
                    Arc::clone(&callers),
                    Arc::clone(&admins),
                    outposts.clone(),
                );
                async move {
                    let user = require_admin(&store, &callers, &admins, &request).await?;
                    let id = input.id;
                    if !outposts.contains(&id) {
                        return Err(refuse(
                            StatusCode::NOT_FOUND,
                            "no such Outpost is registered",
                        ));
                    }
                    let id_for_lookup = id.clone();
                    let target_version =
                        validate_target_version(input.body.and_then(|b| b.target_version))
                            .map_err(|msg| refuse(StatusCode::CONFLICT, &msg))?;
                    let s = Arc::clone(&store);
                    let queued = tokio::task::spawn_blocking(move || {
                        let from_version = s
                            .outpost_versions()?
                            .into_iter()
                            .find(|v| v.outpost == id_for_lookup)
                            .map(|v| v.version);
                        s.request_update(&NewUpdateRequest {
                            id: new_update_id(),
                            target_kind: "outpost".to_owned(),
                            target_id: id_for_lookup,
                            requested_by: user,
                            target_version,
                            from_version,
                            requested_at: clock::now_ms(),
                        })
                    })
                    .await
                    .map_err(|e| failure(&e.to_string()))?
                    .map_err(|e| failure(&e.to_string()))?;
                    match queued {
                        UpdateQueued::Queued(row) => Ok(view_update(*row)),
                        UpdateQueued::AlreadyInProgress => Err(refuse(
                            StatusCode::CONFLICT,
                            "an Outpost self-update is already pending or in progress",
                        )),
                    }
                }
            },
        ))
    }
}
