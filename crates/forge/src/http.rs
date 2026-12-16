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

/// What a conditional `GET` answered.
#[derive(Debug)]
pub enum Conditional {
    /// A 2xx answer with its parsed JSON body and `ETag` header verbatim (weak `W/"..."` included), when present.
    Modified {
        /// The parsed JSON body.
        body: Value,
        /// The `ETag` response header, if the Forge sent one.
        etag: Option<String>,
    },
    /// `304 Not Modified`.
    NotModified,
}

fn read_json(response: &mut ureq::http::Response<ureq::Body>, what: &str) -> Result<Value, Error> {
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

    fn request(&self, method: &str, path: &str) -> ureq::http::request::Builder {
        let url = format!("{}{path}", self.base);
        ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header(self.header.0, &self.header.1)
            .header("Accept", "application/json")
    }

    /// Call `method` on `path` (with its query), with a JSON body when there is one; answers the JSON of a 2xx.
    ///
    /// # Errors
    /// [`Error`]: unreachable, denied, not found, or bad.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Error> {
        let what = format!("{method} {path}");
        let request = self.request(method, path);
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
        read_json(&mut response, &what)
    }

    /// `GET` `path` (with its query), sending `If-None-Match` when `etag` is given.
    ///
    /// # Errors
    /// [`Error`]: unreachable, denied, not found, or bad.
    pub fn get_conditional(&self, path: &str, etag: Option<&str>) -> Result<Conditional, Error> {
        let what = format!("GET {path}");
        let mut builder = self.request("GET", path);
        if let Some(value) = etag {
            builder = builder.header("If-None-Match", value);
        }
        let request = builder
            .body(String::new())
            .map_err(|error| Error::Bad(format!("{what}: {error}")))?;
        let mut response = self
            .agent
            .run(request)
            .map_err(|error| Error::Unreachable(format!("{what}: {error}")))?;
        let status = response.status().as_u16();
        if status == 304 {
            return Ok(Conditional::NotModified);
        }
        if !(200..300).contains(&status) {
            return Err(from_status(status, &what));
        }
        let etag = response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = read_json(&mut response, &what)?;
        Ok(Conditional::Modified { body, etag })
    }
}
