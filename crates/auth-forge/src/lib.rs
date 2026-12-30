//! The first sign-in by a Forge account, on the four kinds of Forge ([sign-in research](../../../mdbook/research/README.md#sign-in)): the
//! authorization-code flow with PKCE, written for `ureq`, behind `jidoka_auth::ForgeLogin`. GitLab, Forgejo and Gitea answer with an `OpenID` Connect
//! ID token; GitHub issues none to a user, so its API is asked who the token is. The Forge's token is used for that one read and dropped.

mod config;
mod flow;

pub use config::{Config, ConfigError, Draft, Kind, config_of, secure};
pub use flow::Forges;
