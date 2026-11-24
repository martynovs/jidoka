//! A person replaces a Worker, say one that is silent: the replacement is the Role's current Worker from then on and the old one is
//! superseded, which ends its Failure of silence. It is for a User with write Access to the Project.

use axum::http::StatusCode;
use jidoka_auth::UserId;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::Key;

use super::config::{Need, allowed, name_ok, refused};
use super::{Backing, Ui, blocking, refuse};
use crate::clock;
use crate::drive::replacement_for;

async fn replace<S: Backing + 'static>(
    ui: &super::config::Shared<S>,
    user: UserId,
    project: String,
    number: String,
    role: String,
) -> Result<wire::WorkerReplaced, Refused> {
    name_ok(&role)?;
    let number: u64 = number
        .parse()
        .map_err(|_unused| refused("the number of an issue is a number"))?;
    let key = Key {
        issue: format!("{project}#{number}"),
        role,
    };
    let replaced = blocking(&ui.store, move |store| {
        let now = clock::now_ms();
        let Some(old) = store
            .current_workers()?
            .into_iter()
            .find(|one| one.key == key)
        else {
            return Ok(None);
        };
        let worker = replacement_for(&key.issue, &key.role, now);
        store.supersede(&key, worker.clone(), now)?;
        let changed = serde_json::json!({
            "issue": key.issue, "role": key.role, "by": user.0, "old": old.worker.0, "new": worker.0,
        });
        store.record_change("worker_replaced", &changed.to_string(), now)?;
        Ok(Some(worker))
    })
    .await?;
    replaced
        .map(|worker| wire::WorkerReplaced { worker: worker.0 })
        .ok_or_else(|| {
            refuse(
                StatusCode::NOT_FOUND,
                "the Role has no current Worker there",
            )
        })
}

impl<S: Backing + 'static> jidoka_api::ReplaceWorker for Ui<S> {
    fn replace_worker_handler(&self) -> Option<jidoka_api::replace_worker::Call> {
        let ui = self.shared();
        Some(jidoka_api::replace_worker::call(move |request, input| {
            let ui = ui.clone();
            async move {
                let user = allowed(&ui, &request, &input.project, Need::Write).await?;
                replace(&ui, user, input.project, input.number, input.role).await
            }
        }))
    }
}
