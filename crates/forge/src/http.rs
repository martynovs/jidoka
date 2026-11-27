//! The HTTP all three adapters share: JSON in, JSON out, a token in a header, and every failure as one of the port's.

use std::time::Duration;

use serde_json::Value;

use crate::{Error, from_status};

/// A client of one Forge's API.
pub struct Client {
    agent: ureq::Agent,
    base: String,
    header: (&'static str, String),
}

impl Client {
    /// A client of the API at `base`, sending `header` with its value on every call.
    #[must_use]
    pub fn new(base: &str, header: (&'static str, String)) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            // The certificates the machine trusts, so a Forge behind a private authority that the machine knows is reached.
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        Self {
            agent,
            base: base.trim_end_matches('/').to_owned(),
            header,
        }
    }

    /// Call `method` on `path` (with its query), with a JSON body when there is one; answers the JSON of a 2xx.
    ///
    /// # Errors
    /// [`Error`]: unreachable, denied, not found, or bad.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Error> {
        let url = format!("{}{path}", self.base);
        let what = format!("{method} {path}");
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header(self.header.0, &self.header.1)
            .header("Accept", "application/json");
        let request = if let Some(json) = body {
            request
                .header("Content-Type", "application/json")
                .body(json.to_string())
        } else {
            request.body(String::new())
        }
        .map_err(|error| Error::Bad(format!("{what}: {error}")))?;
        let mut response = self
            .agent
            .run(request)
            .map_err(|error| Error::Unreachable(format!("{what}: {error}")))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(from_status(status, &what));
        }
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|error| match error {
                // More than the limit will never fit: that is an answer, not a Forge out of reach.
                ureq::Error::BodyExceedsLimit(_) => Error::Bad(format!("{what}: {error}")),
                _ => Error::Unreachable(format!("{what}: {error}")),
            })?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|error| Error::Bad(format!("{what}: {error}")))
    }
}
