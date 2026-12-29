//! The HTTP all three adapters share: JSON in, JSON out, a token in a header, and every failure as one of the port's.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{Error, from_status};

/// Number of conditional cache hits per path before forcing an unconditional full-sweep GET.
pub const FULL_SWEEP_EVERY: u32 = 10;

/// Maximum distinct paths retained in a [`ConditionalCache`] to bound memory over long runs.
const MAX_CACHED_PATHS: usize = 256;

/// A client of one Forge's API.
pub struct Client {
    agent: ureq::Agent,
    base: String,
    header: (&'static str, String),
}

/// What a conditional `GET` answered.
#[derive(Debug)]
pub enum Conditional {
    /// A 2xx answer with its parsed JSON body and validator headers verbatim, when present.
    Modified {
        /// The parsed JSON body.
        body: Value,
        /// The `ETag` response header, if the Forge sent one.
        etag: Option<String>,
        /// The `Last-Modified` response header, if the Forge sent one.
        last_modified: Option<String>,
    },
    /// `304 Not Modified`.
    NotModified,
}

#[derive(Clone)]
struct CachedEntry {
    etag: Option<String>,
    last_modified: Option<String>,
    body: Value,
    hits_since_sweep: u32,
}

#[derive(Default)]
struct CacheState {
    entries: BTreeMap<String, CachedEntry>,
    order: VecDeque<String>,
}

impl CacheState {
    fn insert(&mut self, path: String, entry: CachedEntry) {
        if !self.entries.contains_key(&path) {
            while self.entries.len() >= MAX_CACHED_PATHS {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(path.clone());
        }
        self.entries.insert(path, entry);
    }

    fn remove(&mut self, path: &str) {
        if self.entries.remove(path).is_some()
            && let Some(pos) = self.order.iter().position(|p| p == path)
        {
            self.order.remove(pos);
        }
    }
}

/// Per-path bounded conditional HTTP cache supporting `If-None-Match` (`ETag`), `If-Modified-Since`
/// (`Last-Modified`), and periodic full-sweep fallback every [`FULL_SWEEP_EVERY`] hits.
#[derive(Default)]
pub struct ConditionalCache {
    state: Mutex<CacheState>,
}

impl ConditionalCache {
    /// Fetch `path` via conditional `GET`, returning the cached JSON on `304 Not Modified` and
    /// bypassing cached validators every [`FULL_SWEEP_EVERY`] hits as a full-sweep fallback.
    ///
    /// # Errors
    /// [`Error`] when the Forge is unreachable, refuses, or returns `304` without a cached body
    /// (including on an unconditional full-sweep request).
    pub fn get(&self, client: &Client, path: &str) -> Result<Value, Error> {
        let cached = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .get(path)
            .cloned();
        let sweep = cached
            .as_ref()
            .is_some_and(|hit| hit.hits_since_sweep >= FULL_SWEEP_EVERY);
        let (etag, last_mod) = if sweep {
            (None, None)
        } else {
            (
                cached.as_ref().and_then(|hit| hit.etag.as_deref()),
                cached.as_ref().and_then(|hit| hit.last_modified.as_deref()),
            )
        };
        match client.get_conditional_with(path, etag, last_mod) {
            Ok(Conditional::NotModified) => {
                let mut hit = if sweep { None } else { cached }
                    .ok_or_else(|| Error::Bad(format!("GET {path}: HTTP 304")))?;
                hit.hits_since_sweep = hit.hits_since_sweep.saturating_add(1);
                let body = hit.body.clone();
                self.state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(path.to_owned(), hit);
                Ok(body)
            }
            Ok(Conditional::Modified {
                body,
                etag,
                last_modified,
            }) => {
                let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if etag.is_some() || last_modified.is_some() {
                    guard.insert(
                        path.to_owned(),
                        CachedEntry {
                            etag,
                            last_modified,
                            body: body.clone(),
                            hits_since_sweep: 0,
                        },
                    );
                } else {
                    guard.remove(path);
                }
                Ok(body)
            }
            Err(error) => {
                self.state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(path);
                Err(error)
            }
        }
    }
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
        self.call_with_status(method, path, body)
            .map(|(_, value)| value)
    }

    /// Call the API within a caller's shared deadline, including the response body.
    ///
    /// # Errors
    /// [`Error`] on expiry, non-2xx, or unreadable responses.
    pub fn call_before(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        deadline: Instant,
    ) -> Result<Value, Error> {
        self.send(method, path, body, Some(deadline), None)
            .map(|(_, value)| value)
    }

    /// Call the API and distinguish different successful HTTP statuses.
    ///
    /// # Errors
    /// [`Error`] on non-2xx or unreadable responses.
    pub fn call_with_status(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), Error> {
        self.send(method, path, body, None, None)
    }

    /// Call the API and expose one non-success status for provider-specific classification.
    ///
    /// # Errors
    /// [`Error`] on any other non-2xx, or an unreadable success response.
    pub fn call_allowing_status(
        &self,
        method: &str,
        path: &str,
        body: &Value,
        allowed: u16,
    ) -> Result<(u16, Value), Error> {
        self.send(method, path, Some(body), None, Some(allowed))
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        deadline: Option<Instant>,
        allowed: Option<u16>,
    ) -> Result<(u16, Value), Error> {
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
        let mut response = if let Some(deadline) = deadline {
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                return Err(Error::Unreachable(format!(
                    "{what}: observation deadline expired"
                )));
            }
            let request = self
                .agent
                .configure_request(request)
                .timeout_global(Some(time))
                .build();
            self.agent.run(request)
        } else {
            self.agent.run(request)
        }
        .map_err(|error| Error::Unreachable(format!("{what}: {error}")))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return if Some(status) == allowed {
                Ok((status, read_json(&mut response, &what).unwrap_or_default()))
            } else {
                Err(from_status(status, &what))
            };
        }
        Ok((status, read_json(&mut response, &what)?))
    }

    /// `GET` `path` (with its query), sending `If-None-Match` and/or `If-Modified-Since` when given.
    ///
    /// # Errors
    /// [`Error`]: unreachable, denied, not found, or bad.
    pub fn get_conditional_with(
        &self,
        path: &str,
        etag: Option<&str>,
        if_modified_since: Option<&str>,
    ) -> Result<Conditional, Error> {
        let what = format!("GET {path}");
        let mut builder = self.request("GET", path);
        if let Some(value) = etag {
            builder = builder.header("If-None-Match", value);
        }
        if let Some(value) = if_modified_since {
            builder = builder.header("If-Modified-Since", value);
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
        let last_modified = response
            .headers()
            .get("last-modified")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = read_json(&mut response, &what)?;
        Ok(Conditional::Modified {
            body,
            etag,
            last_modified,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expired_observation_never_opens_a_connection() {
        let client = Client::new("http://127.0.0.1:1", ("Authorization", String::new()));
        assert!(matches!(
            client.call_before("POST", "/graphql", None, Instant::now()),
            Err(Error::Unreachable(message)) if message.contains("observation deadline expired")
        ));
    }

    #[test]
    fn cache_state_evicts_oldest_at_capacity() {
        let mut state = CacheState::default();
        for i in 0..=MAX_CACHED_PATHS {
            state.insert(
                format!("/p/{i}"),
                CachedEntry {
                    etag: Some(format!("\"{i}\"")),
                    last_modified: None,
                    body: Value::Null,
                    hits_since_sweep: 0,
                },
            );
        }
        assert_eq!(state.entries.len(), MAX_CACHED_PATHS);
        assert!(!state.entries.contains_key("/p/0"));
        assert!(
            state
                .entries
                .contains_key(&format!("/p/{MAX_CACHED_PATHS}"))
        );
        state.remove("/p/1");
        assert!(!state.entries.contains_key("/p/1"));
    }
}
