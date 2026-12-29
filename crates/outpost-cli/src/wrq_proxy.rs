//! Outpost loopback `wrq` HTTP proxy, `PATH` wrapper hooks, and active `wrq` wait tracking
//! ([ADR 0018](../../../docs/adr/0018-a-done-carries-evidence-of-the-wrq-jobs-the-project-requires.md)).
//!
//! Agents never hold the upstream `wrq` credential. They talk to the Outpost's loopback proxy
//! (or run a thin `wrq` wrapper that notifies `/wrq/hook/start` and `/wrq/hook/finish`) using
//! their per-Run bearer token. The Outpost attaches `(project, issue, worker, worktree)` metadata,
//! forwards to upstream `wrq` with its own credential, emits `wrq_started` / `wrq_finished`
//! Events, and marks the Worker busy in [`WrqActivity`] so `RunWatchdogs` pauses its per-inference
//! watchdog while `wrq` runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use jidoka_outpost_store::{OutpostStore, WorkerId};
use serde_json::{Value, json};

use crate::clock;
use crate::mcp::{Tokens, WorkerGit};

/// Shared tracker of active `wrq` calls per Worker so `RunWatchdogs` pauses during `wrq` waits.
#[derive(Debug, Default)]
pub struct WrqActivity {
    counts: Mutex<BTreeMap<WorkerId, usize>>,
}

impl WrqActivity {
    /// Increment active `wrq` count for `worker`.
    pub fn enter(&self, worker: &WorkerId) {
        *self
            .counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(worker.clone())
            .or_insert(0) += 1;
    }

    /// Decrement active `wrq` count for `worker`.
    pub fn leave(&self, worker: &WorkerId) {
        let mut map = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = map.get_mut(worker) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                map.remove(worker);
            }
        }
    }

    /// Clear any active `wrq` count for `worker` (e.g. when the Worker is revoked or killed).
    pub fn clear(&self, worker: &WorkerId) {
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(worker);
    }

    /// Whether `worker` currently has at least one active `wrq` call.
    #[must_use]
    pub fn is_busy(&self, worker: &WorkerId) -> bool {
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(worker)
            .is_some_and(|c| *c > 0)
    }
}

/// Upstream `wrq` HTTP configuration held by the Outpost (never exposed to Agents).
#[derive(Debug, Clone)]
pub struct WrqUpstream {
    /// Base URL of the upstream `wrq` HTTP API.
    pub base_url: String,
    /// Optional bearer token held by the Outpost for authenticating to upstream `wrq`.
    pub token: Option<String>,
}

struct ProxyState<S> {
    tokens: Arc<Tokens>,
    store: Arc<S>,
    git: Arc<WorkerGit>,
    activity: Arc<WrqActivity>,
    upstream: Option<WrqUpstream>,
}

impl<S> Clone for ProxyState<S> {
    fn clone(&self) -> Self {
        Self {
            tokens: Arc::clone(&self.tokens),
            store: Arc::clone(&self.store),
            git: Arc::clone(&self.git),
            activity: Arc::clone(&self.activity),
            upstream: self.upstream.clone(),
        }
    }
}

/// Router exposing `/wrq/hook/start`, `/wrq/hook/finish`, and `/wrq/{*path}` on the Outpost's
/// loopback HTTP listener.
pub fn router<S: OutpostStore + 'static>(
    tokens: Arc<Tokens>,
    store: Arc<S>,
    git: Arc<WorkerGit>,
    activity: Arc<WrqActivity>,
    upstream: Option<WrqUpstream>,
) -> Router {
    Router::new()
        .route("/wrq/hook/start", post(hook_start::<S>))
        .route("/wrq/hook/finish", post(hook_finish::<S>))
        .route("/wrq/{*path}", any(forward::<S>))
        .with_state(ProxyState {
            tokens,
            store,
            git,
            activity,
            upstream,
        })
}

fn bearer_of(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
}

async fn hook_start<S: OutpostStore + 'static>(
    State(state): State<ProxyState<S>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(grant) = bearer_of(&headers).and_then(|b| state.tokens.grant(b)) else {
        return (StatusCode::UNAUTHORIZED, "bearer required").into_response();
    };
    let meta: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut ev = serde_json::Map::new();
    ev.insert("worker".to_owned(), json!(grant.worker.0));
    if let Some(id) = meta.get("job_id").and_then(Value::as_str) {
        ev.insert("job_id".to_owned(), json!(id));
    }
    if let Some(name) = meta.get("job_name").and_then(Value::as_str) {
        ev.insert("job_name".to_owned(), json!(name));
    }
    state.activity.enter(&grant.worker);
    let store = Arc::clone(&state.store);
    let ev_body = Value::Object(ev).to_string();
    drop(
        tokio::task::spawn_blocking(move || {
            store.record_event("wrq_started", &ev_body, clock::now_ms())
        })
        .await,
    );
    StatusCode::NO_CONTENT.into_response()
}

async fn hook_finish<S: OutpostStore + 'static>(
    State(state): State<ProxyState<S>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(grant) = bearer_of(&headers).and_then(|b| state.tokens.grant(b)) else {
        return (StatusCode::UNAUTHORIZED, "bearer required").into_response();
    };
    let meta: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut ev = serde_json::Map::new();
    ev.insert("worker".to_owned(), json!(grant.worker.0));
    if let Some(id) = meta.get("job_id").and_then(Value::as_str) {
        ev.insert("job_id".to_owned(), json!(id));
    }
    if let Some(name) = meta.get("job_name").and_then(Value::as_str) {
        ev.insert("job_name".to_owned(), json!(name));
    }
    if let Some(outcome) = meta.get("outcome").and_then(Value::as_str) {
        ev.insert("outcome".to_owned(), json!(outcome));
    }
    state.activity.leave(&grant.worker);
    let store = Arc::clone(&state.store);
    let ev_body = Value::Object(ev).to_string();
    drop(
        tokio::task::spawn_blocking(move || {
            store.record_event("wrq_finished", &ev_body, clock::now_ms())
        })
        .await,
    );
    StatusCode::NO_CONTENT.into_response()
}

struct ActivityGuard {
    activity: Arc<WrqActivity>,
    worker: WorkerId,
}

impl ActivityGuard {
    fn enter(activity: Arc<WrqActivity>, worker: WorkerId) -> Self {
        activity.enter(&worker);
        Self { activity, worker }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.activity.leave(&self.worker);
    }
}

fn valid_proxy_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'?' | b'#' | b'\\'))
        && path
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn inject_source_tags(
    body: &[u8],
    worker: &WorkerId,
    binding: Option<&crate::mcp::WorkerBinding>,
) -> (Vec<u8>, bool) {
    let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(body) else {
        return (body.to_vec(), false);
    };
    let source = obj
        .entry("source")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !source.is_object() {
        *source = Value::Object(serde_json::Map::new());
    }
    if let Some(src_obj) = source.as_object_mut() {
        src_obj.insert("worker".to_owned(), json!(worker.0));
        if let Some(b) = binding {
            src_obj.insert("project".to_owned(), json!(b.project));
            if !b.issue.is_empty() {
                src_obj.insert("issue".to_owned(), json!(b.issue));
            }
            src_obj.insert(
                "worktree".to_owned(),
                json!(b.worktree.display().to_string()),
            );
        }
    }
    serde_json::to_vec(&Value::Object(obj))
        .map_or_else(|_| (body.to_vec(), false), |bytes| (bytes, true))
}

async fn forward<S: OutpostStore + 'static>(
    State(state): State<ProxyState<S>>,
    AxumPath(path): AxumPath<String>,
    uri: Uri,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(grant) = bearer_of(&headers).and_then(|b| state.tokens.grant(b)) else {
        return (StatusCode::UNAUTHORIZED, "bearer required").into_response();
    };
    if !valid_proxy_path(&path) {
        return (StatusCode::BAD_REQUEST, "invalid proxy path").into_response();
    }
    if !matches!(
        method,
        Method::GET | Method::POST | Method::PUT | Method::DELETE | Method::PATCH | Method::HEAD
    ) {
        return (StatusCode::METHOD_NOT_ALLOWED, "unsupported HTTP method").into_response();
    }
    let Some(upstream) = state.upstream.clone() else {
        return (StatusCode::BAD_GATEWAY, "wrq upstream is not configured").into_response();
    };
    let binding = state.git.binding(&grant.worker);
    let is_job_call = method == Method::POST && path.contains("jobs");
    let _guard = if is_job_call {
        let guard = ActivityGuard::enter(Arc::clone(&state.activity), grant.worker.clone());
        let store = Arc::clone(&state.store);
        let ev_body = json!({"worker": grant.worker.0}).to_string();
        drop(
            tokio::task::spawn_blocking(move || {
                store.record_event("wrq_started", &ev_body, clock::now_ms())
            })
            .await,
        );
        Some(guard)
    } else {
        None
    };
    let (forwarded_body, modified_json) = if body.is_empty() {
        (Vec::new(), false)
    } else {
        inject_source_tags(&body, &grant.worker, binding.as_ref())
    };
    let req_content_type = if modified_json {
        Some("application/json".to_owned())
    } else {
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let mut url = format!("{}/{}", upstream.base_url.trim_end_matches('/'), path);
    if let Some(q) = uri.query() {
        url.push('?');
        url.push_str(q);
    }
    let worker_id = grant.worker.0.clone();
    let method_str = method.as_str().to_owned();
    let resp_result = tokio::task::spawn_blocking(move || {
        forward_blocking(
            &method_str,
            &url,
            upstream.token.as_deref(),
            &worker_id,
            binding.as_ref(),
            req_content_type.as_deref(),
            &forwarded_body,
        )
    })
    .await;
    if is_job_call {
        let outcome = match &resp_result {
            Ok(Ok((status, _, _))) if (200..300).contains(status) => "ok",
            _ => "error",
        };
        let store = Arc::clone(&state.store);
        let ev_body = json!({"worker": grant.worker.0, "outcome": outcome}).to_string();
        drop(
            tokio::task::spawn_blocking(move || {
                store.record_event("wrq_finished", &ev_body, clock::now_ms())
            })
            .await,
        );
    }
    match resp_result {
        Ok(Ok((status, resp_ct, payload))) => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            let mut resp = (code, payload).into_response();
            if let Some(ct) = resp_ct
                && let Ok(val) = HeaderValue::from_str(&ct)
            {
                resp.headers_mut().insert(header::CONTENT_TYPE, val);
            }
            resp
        }
        Ok(Err(why)) => (StatusCode::BAD_GATEWAY, why).into_response(),
        Err(why) => (StatusCode::BAD_GATEWAY, why.to_string()).into_response(),
    }
}

fn apply_proxy_headers<B>(
    mut req: ureq::RequestBuilder<B>,
    token: Option<&str>,
    worker: &str,
    binding: Option<&crate::mcp::WorkerBinding>,
) -> ureq::RequestBuilder<B> {
    req = req.header("X-Jidoka-Worker", worker);
    if let Some(tok) = token {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    if let Some(b) = binding {
        req = req
            .header("X-Jidoka-Project", &b.project)
            .header("X-Jidoka-Worktree", &b.worktree.display().to_string());
        if !b.issue.is_empty() {
            req = req.header("X-Jidoka-Issue", &b.issue);
        }
    }
    req
}

fn forward_blocking(
    method: &str,
    url: &str,
    token: Option<&str>,
    worker: &str,
    binding: Option<&crate::mcp::WorkerBinding>,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<(u16, Option<String>, Vec<u8>), String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut resp = match method {
        "POST" | "PUT" | "PATCH" => {
            let mut req = match method {
                "POST" => agent.post(url),
                "PUT" => agent.put(url),
                _ => agent.patch(url),
            };
            req = apply_proxy_headers(req, token, worker, binding);
            if let Some(ct) = content_type {
                req = req.header("Content-Type", ct);
            }
            req.send(body)
        }
        _ => {
            let req = match method {
                "DELETE" => agent.delete(url),
                "HEAD" => agent.head(url),
                _ => agent.get(url),
            };
            apply_proxy_headers(req, token, worker, binding).call()
        }
    }
    .map_err(|e| format!("wrq upstream {url}: {e}"))?;
    let status = resp.status().as_u16();
    let resp_ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = resp
        .body_mut()
        .read_to_vec()
        .map_err(|e| format!("wrq upstream {url} body: {e}"))?;
    Ok((status, resp_ct, bytes))
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Write a thin `wrq` executable wrapper into `bin_dir/wrq` that notifies the Outpost's loopback
/// `/wrq/hook/start` and `/wrq/hook/finish` endpoints around invoking `real_wrq`.
///
/// # Errors
/// [`std::io::Error`] if writing or setting executable permissions fails.
pub fn write_wrq_wrapper(
    bin_dir: &Path,
    real_wrq: &Path,
    notify_base_url: &str,
    bearer_file: &Path,
    proxy_enabled: bool,
) -> std::io::Result<PathBuf> {
    write_wrq_wrapper_as(
        None,
        bin_dir,
        real_wrq,
        notify_base_url,
        bearer_file,
        proxy_enabled,
    )
}

fn write_wrq_wrapper_as(
    user: Option<&str>,
    bin_dir: &Path,
    real_wrq: &Path,
    notify_base_url: &str,
    bearer_file: &Path,
    proxy_enabled: bool,
) -> std::io::Result<PathBuf> {
    crate::agent_files::create_dir_all(user, bin_dir)?;
    let wrapper = bin_dir.join("wrq");
    let base = notify_base_url.trim_end_matches('/');
    let q_bearer = sh_quote(&bearer_file.display().to_string());
    let q_start = sh_quote(&format!("{base}/wrq/hook/start"));
    let q_finish = sh_quote(&format!("{base}/wrq/hook/finish"));
    let q_real = sh_quote(&real_wrq.display().to_string());
    let export_token = if proxy_enabled {
        "export WRQ_TOKEN=\"$BEARER\"\n"
    } else {
        ""
    };
    let script = format!(
        "#!/bin/sh\nset -eu\nBEARER=\"$(cat {q_bearer})\"\n{export_token}curl -fsS -X POST -H \"Authorization: Bearer $BEARER\" -H 'Content-Type: application/json' -d '{{}}' {q_start} >/dev/null 2>&1 || true\nfinish() {{\n  code=$?\n  out=passed\n  [ \"$code\" -eq 0 ] || out=failed\n  curl -fsS -X POST -H \"Authorization: Bearer $BEARER\" -H 'Content-Type: application/json' -d \"{{\\\"outcome\\\":\\\"$out\\\"}}\" {q_finish} >/dev/null 2>&1 || true\n  exit \"$code\"\n}}\ntrap finish EXIT\n{q_real} \"$@\"\n"
    );
    crate::agent_files::write(user, &wrapper, script.as_bytes(), true)?;
    Ok(wrapper)
}

/// When `real_wrq` is present, install the `wrq` `PATH` wrapper into `bin_dir`, prepend `bin_dir`
/// to `env["PATH"]`, and (when `proxy_enabled` is true) set `WRQ_URL` to the loopback proxy.
pub fn install_wrq_env(
    env: &mut BTreeMap<String, String>,
    bin_dir: &Path,
    loopback_base: &str,
    bearer_file: &Path,
    real_wrq: Option<&Path>,
    proxy_enabled: bool,
) {
    install_wrq_env_as(
        None,
        env,
        bin_dir,
        loopback_base,
        bearer_file,
        real_wrq,
        proxy_enabled,
    );
}

pub(crate) fn install_wrq_env_as(
    user: Option<&str>,
    env: &mut BTreeMap<String, String>,
    bin_dir: &Path,
    loopback_base: &str,
    bearer_file: &Path,
    real_wrq: Option<&Path>,
    proxy_enabled: bool,
) {
    let base = loopback_base.trim_end_matches('/');
    if let Some(real) = real_wrq
        && let Ok(path) = crate::agent_files::path(user)
        && write_wrq_wrapper_as(user, bin_dir, real, base, bearer_file, proxy_enabled).is_ok()
    {
        if proxy_enabled {
            env.insert("WRQ_URL".to_owned(), format!("{base}/wrq"));
        }
        let current = env.get("PATH").map_or(path.as_str(), String::as_str);
        let next = if current.is_empty() {
            bin_dir.display().to_string()
        } else {
            format!("{}:{current}", bin_dir.display())
        };
        env.insert("PATH".to_owned(), next);
    }
}
