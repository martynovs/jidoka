//! What the Factory is set to do, through the UI API: a Factory admin reads and sets it, and each change is an Event.

use jidoka_auth::UserId;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::Settings;

use super::config::{Shared, factory_admin, refused};
use super::{Backing, Ui, blocking};
use crate::clock;

/// The most seconds between two polls: a day.
const MAX_POLL_SECS: i32 = 24 * 60 * 60;

fn view(settings: &Settings) -> wire::FactorySettings {
    wire::FactorySettings {
        poll_secs: i32::try_from(settings.poll_secs).unwrap_or(MAX_POLL_SECS),
    }
}

async fn set<S: Backing + 'static>(
    ui: &Shared<S>,
    user: UserId,
    said: wire::FactorySettings,
) -> Result<wire::FactorySettings, Refused> {
    let poll_secs = u32::try_from(said.poll_secs)
        .ok()
        .filter(|secs| (1..=MAX_POLL_SECS.unsigned_abs()).contains(secs))
        .ok_or_else(|| refused("the seconds between two polls are from 1 to a day"))?;
    let settings = Settings { poll_secs };
    let changed = serde_json::json!({"by": user.0, "pollSecs": poll_secs});
    let kept = settings.clone();
    blocking(&ui.store, move |store| {
        store.set_settings(&kept)?;
        store.record_change("settings_changed", &changed.to_string(), clock::now_ms())
    })
    .await?;
    Ok(view(&settings))
}

impl<S: Backing + 'static> jidoka_api::ReadSettings for Ui<S> {
    fn read_settings_handler(&self) -> Option<jidoka_api::read_settings::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_settings::call(move |request, _| {
            let ui = ui.clone();
            async move {
                factory_admin(&ui, &request).await?;
                let settings = blocking(&ui.store, S::settings).await?;
                Ok(view(&settings))
            }
        }))
    }
}

impl<S: Backing + 'static> jidoka_api::SetSettings for Ui<S> {
    fn set_settings_handler(&self) -> Option<jidoka_api::set_settings::Call> {
        let ui = self.shared();
        Some(jidoka_api::set_settings::call(move |request, input| {
            let ui = ui.clone();
            async move {
                let user = factory_admin(&ui, &request).await?;
                set(&ui, user, input.body).await
            }
        }))
    }
}
