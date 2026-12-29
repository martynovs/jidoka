//! What the Factory is set to do, through the UI API: a Factory admin reads and sets it, and each change is an Event.

use jidoka_auth::UserId;
use jidoka_contract::api::{Refused, jidoka_api};
use jidoka_contract::types as wire;
use jidoka_factory_store::{AgentPin, AgentPins, Settings};

use super::config::{Shared, factory_admin, refused};
use super::{Backing, Ui, blocking};
use crate::clock;

/// The most seconds between two polls: a day.
const MAX_POLL_SECS: i32 = 24 * 60 * 60;

fn view(settings: &Settings, pins: AgentPins) -> wire::FactorySettings {
    wire::FactorySettings {
        poll_secs: i32::try_from(settings.poll_secs).unwrap_or(MAX_POLL_SECS),
        agent_pins: Some(
            pins.pins
                .into_iter()
                .map(|pin| wire::AgentPin {
                    agent: pin.agent,
                    tool: pin.tool,
                    version: pin.version,
                })
                .collect(),
        ),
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
    let pins = said.agent_pins.map(|list| {
        list.into_iter()
            .map(|pin| AgentPin {
                agent: pin.agent,
                tool: pin.tool,
                version: pin.version,
            })
            .collect::<Vec<_>>()
    });
    let changed = if let Some(pins) = &pins {
        AgentPins::validate(pins).map_err(|why| refused(&why.to_string()))?;
        serde_json::json!({"by": user.0, "pollSecs": poll_secs, "agentPins": pins})
    } else {
        serde_json::json!({"by": user.0, "pollSecs": poll_secs})
    };
    blocking(&ui.store, move |store| {
        let settings = Settings { poll_secs };
        let saved = store.change_settings(
            &settings,
            pins.as_deref(),
            &changed.to_string(),
            clock::now_ms(),
        )?;
        Ok(view(&settings, saved))
    })
    .await
}

impl<S: Backing + 'static> jidoka_api::ReadSettings for Ui<S> {
    fn read_settings_handler(&self) -> Option<jidoka_api::read_settings::Call> {
        let ui = self.shared();
        Some(jidoka_api::read_settings::call(move |request, _| {
            let ui = ui.clone();
            async move {
                factory_admin(&ui, &request).await?;
                blocking(&ui.store, |store| {
                    Ok(view(&store.settings()?, store.agent_pins()?))
                })
                .await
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
