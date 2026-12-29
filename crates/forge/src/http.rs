//! The HTTP all three adapters share: JSON in, JSON out, a token in a header, and every failure as one of the port's.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{Error, MAX_PAGES, Repo, from_status, json_array, path_segments, required_text};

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

/// The repository deploy-key API the client speaks.
#[derive(Clone, Copy)]
pub enum DeployKeyApi {
    /// GitHub's repository keys.
    Github,
    /// Forgejo and Gitea's repository keys.
    Forgejo,
    /// GitLab's project deploy keys.
    Gitlab,
}

impl DeployKeyApi {
    fn write_flag(self) -> (&'static str, bool) {
        match self {
            Self::Github | Self::Forgejo => ("read_only", false),
            Self::Gitlab => ("can_push", true),
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Self::Github => "repository Administration write access (or classic token repo scope)",
            Self::Forgejo => "repository admin access and write:repository scope",
            Self::Gitlab => "project admin access and api scope",
        }
    }
}

/// Manage deploy keys only within one Forge repository.
pub struct DeployKeys<'a> {
    client: &'a Client,
    path: String,
    api: DeployKeyApi,
}

impl<'a> DeployKeys<'a> {
    /// Scope all operations to `repo`; key ids are not portable across repositories.
    ///
    /// # Errors
    /// [`Error::Bad`] if the repository cannot be expressed as a scoped API path.
    pub fn new(client: &'a Client, repo: &Repo, api: DeployKeyApi) -> Result<Self, Error> {
        let invalid = |part| matches!(part, "" | "." | "..");
        if invalid(repo.name.as_str())
            || repo.name.contains('/')
            || repo.owner.split('/').any(invalid)
            || (!matches!(api, DeployKeyApi::Gitlab) && repo.owner.contains('/'))
        {
            return Err(Error::Bad("invalid deploy key repository path".to_owned()));
        }
        let owner = path_segments(&repo.owner);
        let name = path_segments(&repo.name);
        let path = match api {
            DeployKeyApi::Github | DeployKeyApi::Forgejo => format!("/repos/{owner}/{name}/keys"),
            DeployKeyApi::Gitlab => {
                format!(
                    "/projects/{}%2F{name}/deploy_keys",
                    owner.replace('/', "%2F")
                )
            }
        };
        Ok(Self { client, path, api })
    }

    /// Find a managed key with write access only after scanning the whole repository listing.
    ///
    /// # Errors
    /// [`Error`] on an incomplete listing, conflicting identity, or unconfirmed write access.
    pub fn find(&self, title: &str, public_key: &str) -> Result<Option<u64>, Error> {
        self.find_matching(title, public_key, true)
    }

    /// Find a managed key without checking its write access, so it can still be removed.
    ///
    /// # Errors
    /// [`Error`] on an incomplete listing or conflicting identity.
    pub fn find_for_revocation(&self, title: &str, public_key: &str) -> Result<Option<u64>, Error> {
        self.find_matching(title, public_key, false)
    }

    fn find_matching(
        &self,
        title: &str,
        public_key: &str,
        require_write: bool,
    ) -> Result<Option<u64>, Error> {
        let identity = ssh_key_identity(public_key)?;
        let pagination = match self.api {
            DeployKeyApi::Forgejo => "limit=50",
            DeployKeyApi::Github | DeployKeyApi::Gitlab => "per_page=100",
        };
        let mut found = None;
        let mut ids = BTreeSet::new();
        // A Forge may clamp the page size. A short page does not prove that the listing is complete.
        for page in 1..=MAX_PAGES {
            let path = format!("{}?{pagination}&page={page}", self.path);
            let listing = self.call("GET", &path, None, 200)?;
            let keys = json_array(&listing, "deploy key listing")?;
            if keys.is_empty() {
                return Ok(found);
            }
            for key in keys {
                let id = deploy_key_id(key)?;
                if !ids.insert(id) {
                    return Err(Error::Bad("duplicate deploy key id in listing".to_owned()));
                }
                if self.matches_key(key, title, identity)? {
                    if require_write {
                        self.require_write(key)?;
                    }
                    if found.replace(id).is_some() {
                        return Err(Error::Conflict("multiple matching deploy keys".to_owned()));
                    }
                }
            }
        }
        Err(Error::Bad(
            "deploy key listing exceeds page limit".to_owned(),
        ))
    }

    /// Create a key without adopting a different identity returned by the Forge.
    ///
    /// # Errors
    /// [`Error`] on refusal or unconfirmed creation.
    pub fn register(&self, title: &str, public_key: &str) -> Result<u64, Error> {
        let identity = ssh_key_identity(public_key)?;
        let (flag, value) = self.api.write_flag();
        let body = json!({"title": title, "key": public_key, (flag): value});
        let key = self.call("POST", &self.path, Some(&body), 201)?;
        if !self.matches_key(&key, title, identity)? {
            return Err(Error::Bad(
                "the Forge returned a different deploy key".to_owned(),
            ));
        }
        self.require_write(&key)?;
        deploy_key_id(&key)
    }

    /// Revoke a key without treating a potentially masked denial as absence.
    ///
    /// # Errors
    /// [`Error`] when the Forge does not confirm revocation.
    pub fn revoke(&self, id: u64) -> Result<(), Error> {
        let path = format!("{}/{id}", self.path);
        self.call("DELETE", &path, None, 204).map(|_| ())
    }

    fn matches_key(
        &self,
        item: &Value,
        title: &str,
        identity: (&str, &str),
    ) -> Result<bool, Error> {
        let same_title = required_text(item, "/title")? == title;
        let same_key = if matches!(self.api, DeployKeyApi::Forgejo) {
            match item.get("key_type") {
                Some(kind) if kind.as_str() == Some("token") => false,
                Some(kind) if kind.as_str() != Some("ssh") => {
                    return Err(Error::Bad("unknown repository deploy key type".to_owned()));
                }
                _ => ssh_key_identity(required_text(item, "/key")?)? == identity,
            }
        } else {
            ssh_key_identity(required_text(item, "/key")?)? == identity
        };
        if same_title != same_key {
            return Err(Error::Conflict(
                "deploy key title or public key already in use".to_owned(),
            ));
        }
        Ok(same_title)
    }

    fn require_write(&self, item: &Value) -> Result<(), Error> {
        let (flag, expected) = self.api.write_flag();
        match item.get(flag).and_then(Value::as_bool) {
            Some(value) if value == expected => Ok(()),
            Some(_) => Err(Error::Conflict(
                "matching deploy key is read-only".to_owned(),
            )),
            None => Err(Error::Bad(
                "matching deploy key has unknown write access".to_owned(),
            )),
        }
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        expected: u16,
    ) -> Result<Value, Error> {
        let (status, body) = self
            .client
            .call_with_status(method, path, body)
            .map_err(|error| {
                let scope = self.api.scope();
                match error {
                    Error::Denied(reason) => {
                        Error::Denied(format!("{reason}; deploy keys require {scope}"))
                    }
                    Error::NotFound(reason) => Error::NotFound(format!(
                        "{reason}; check repository identity and deploy key access ({scope})"
                    )),
                    other => other,
                }
            })?;
        if status != expected {
            return Err(Error::Bad(format!(
                "{method} {path}: expected HTTP {expected}, got {status}"
            )));
        }
        Ok(body)
    }
}

fn ssh_key_identity(key: &str) -> Result<(&str, &str), Error> {
    let mut fields = key.split_ascii_whitespace();
    if let (Some(algorithm), Some(encoded)) = (fields.next(), fields.next()) {
        let bytes = encoded.trim_end_matches('=');
        if !bytes.is_empty()
            && bytes
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
        {
            return Ok((algorithm, encoded));
        }
    }
    Err(Error::Bad("invalid SSH public key identity".to_owned()))
}

fn deploy_key_id(key: &Value) -> Result<u64, Error> {
    key.get("id")
        .and_then(Value::as_u64)
        .filter(|&id| id != 0)
        .ok_or_else(|| Error::Bad("deploy key has no valid id".to_owned()))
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
    fn key_identity_ignores_comments_but_rejects_missing_or_malformed_material() {
        assert_eq!(
            ssh_key_identity("ssh-ed25519  AA+/AA== outpost").unwrap(),
            ("ssh-ed25519", "AA+/AA==")
        );
        for key in ["ssh-ed25519", "ssh-ed25519 ===", "ssh-ed25519 AA=AAA"] {
            assert!(matches!(ssh_key_identity(key), Err(Error::Bad(_))));
        }
    }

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
