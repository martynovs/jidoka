//! Local MCP OAuth authorization server and Manager MCP endpoint
//! ([ADR 0012](../../../docs/adr/0012-people-authenticate-with-passkeys-and-the-factory-approves-each-manager.md)).
//!
//! The Outpost approves nothing itself: `/oauth/authorize` opens a Manager request on the Factory, directs the owner's browser to the
//! Factory's consent screen for a passkey tap, and exchanges the Factory-issued token once through PKCE `S256` at `/oauth/token`. Every
//! call to `/manager/mcp` relays the Manager's bearer token to the Factory, which verifies it and records `manager_acted`.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine as _;
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{
    Api, ask_for_manager, manager_decide, manager_inbox, manager_reply, take_manager_token,
    write_guarded_handoff_decision, write_input_resolution,
};
use jidoka_protocol::types as wire;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use url::Url;

const PENDING_TTL: Duration = Duration::from_secs(600);
const MAX_PENDING: usize = 256;
const MAX_CLIENTS: usize = 256;

/// Outcome of polling the Factory for an approved Manager request's one-time token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenWait {
    /// The Factory issued the Manager's bearer token.
    Given(String),
    /// The owner has not answered on the Factory's consent screen yet.
    Pending,
    /// The owner denied the request.
    Denied,
    /// The request expired, was already taken, or does not belong to this Outpost.
    Gone,
}

/// Why a Manager MCP call was refused by the Factory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerErr {
    /// Token unknown, expired, or not for this Outpost (HTTP 403).
    Unauthorized,
    /// Project/Message out of scope, already answered, or lacking Access (HTTP 409).
    Refused,
    /// Link or transport failure.
    Link(String),
}

/// Factory link operations needed by the local OAuth server and Manager MCP endpoint.
pub trait ManagerLink: Send + Sync {
    /// Open a pending Manager authorization request on the Factory.
    fn ask(
        &self,
        projects: Vec<String>,
        minutes: u32,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>>;

    /// Poll/take the one-time token of an approved request.
    fn take(
        &self,
        id: &str,
    ) -> Pin<Box<dyn Future<Output = Result<TokenWait, String>> + Send + '_>>;

    /// Read a Project's human Inbox with the Manager's bearer token.
    fn inbox(
        &self,
        token: &str,
        project: &str,
        after: u64,
        open: bool,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<wire::ManagerInboxMessage>, ManagerErr>> + Send + '_>>;

    /// Reply to a Message in a Project's human Inbox with the Manager's bearer token.
    fn reply(
        &self,
        token: &str,
        message: u64,
        head_sha: Option<&str>,
        body: &str,
    ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>>;

    /// Explicitly resolve an Input shown in the human Inbox.
    fn resolve_input(
        &self,
        token: &str,
        message: u64,
    ) -> Pin<Box<dyn Future<Output = Result<(), ManagerErr>> + Send + '_>>;

    /// Decide a Guarded-path Handoff for the head shown in the Inbox.
    fn decide_guarded_handoff(
        &self,
        token: &str,
        message: u64,
        head_sha: &str,
        approve: bool,
    ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>>;

    /// Decide an optional-Step Message with the Manager's bearer token.
    fn decide(
        &self,
        token: &str,
        message: u64,
        run: bool,
    ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>>;
}

/// [`ManagerLink`] over the typed iroh link to the Factory.
pub struct OverLink<A>(pub A);

impl<A: Api + Send + Sync> ManagerLink for OverLink<A> {
    fn ask(
        &self,
        projects: Vec<String>,
        minutes: u32,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async move {
            let minutes = i32::try_from(minutes).map_err(|e| format!("minutes: {e}"))?;
            match self
                .0
                .ask_for_manager(ask_for_manager::Request {
                    body: wire::ManagerAsk { projects, minutes },
                })
                .await
            {
                Ok(asked) => Ok(asked.id),
                Err(LinkError::Refused(ask_for_manager::Refusal::Status409(r))) => Err(r.message),
                Err(error) => Err(error.to_string()),
            }
        })
    }

    fn take(
        &self,
        id: &str,
    ) -> Pin<Box<dyn Future<Output = Result<TokenWait, String>> + Send + '_>> {
        let id = id.to_owned();
        Box::pin(async move {
            match self
                .0
                .take_manager_token(take_manager_token::Request { id })
                .await
            {
                Ok(given) => Ok(TokenWait::Given(given.token)),
                Err(LinkError::Refused(take_manager_token::Refusal::Status409(r))) => {
                    Ok(match r.reason {
                        wire::ManagerTokenWait::Pending => TokenWait::Pending,
                        wire::ManagerTokenWait::Denied => TokenWait::Denied,
                        wire::ManagerTokenWait::Gone => TokenWait::Gone,
                    })
                }
                Err(error) => Err(error.to_string()),
            }
        })
    }

    fn inbox(
        &self,
        token: &str,
        project: &str,
        after: u64,
        open: bool,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<wire::ManagerInboxMessage>, ManagerErr>> + Send + '_>>
    {
        let (token, project) = (token.to_owned(), project.to_owned());
        Box::pin(async move {
            let Ok(cursor) = i64::try_from(after) else {
                return Err(ManagerErr::Refused);
            };
            match self
                .0
                .manager_inbox(manager_inbox::Request {
                    body: wire::ManagerInboxAsk {
                        token,
                        project,
                        after: Some(wire::Cursor(cursor)),
                        open: Some(open),
                    },
                })
                .await
            {
                Ok(page) => Ok(page.messages),
                Err(LinkError::Refused(manager_inbox::Refusal::Status403)) => {
                    Err(ManagerErr::Unauthorized)
                }
                Err(LinkError::Refused(manager_inbox::Refusal::Status409)) => {
                    Err(ManagerErr::Refused)
                }
                Err(error) => Err(ManagerErr::Link(error.to_string())),
            }
        })
    }

    fn reply(
        &self,
        token: &str,
        message: u64,
        head_sha: Option<&str>,
        body: &str,
    ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>> {
        let (token, body, head_sha) = (
            token.to_owned(),
            body.to_owned(),
            head_sha.map(str::to_owned),
        );
        Box::pin(async move {
            match self
                .0
                .manager_reply(manager_reply::Request {
                    message: message.to_string(),
                    body: wire::ManagerSays {
                        token,
                        body,
                        head_sha,
                    },
                })
                .await
            {
                Ok(answered) => Ok(answered),
                Err(LinkError::Refused(manager_reply::Refusal::Status403)) => {
                    Err(ManagerErr::Unauthorized)
                }
                Err(LinkError::Refused(manager_reply::Refusal::Status409)) => {
                    Err(ManagerErr::Refused)
                }
                Err(error) => Err(ManagerErr::Link(error.to_string())),
            }
        })
    }

    fn resolve_input(
        &self,
        token: &str,
        message: u64,
    ) -> Pin<Box<dyn Future<Output = Result<(), ManagerErr>> + Send + '_>> {
        let token = token.to_owned();
        Box::pin(async move {
            use write_input_resolution::Refusal;
            match self
                .0
                .write_input_resolution(write_input_resolution::Request {
                    message: message.to_string(),
                    body: wire::ManagerInputResolution { token },
                })
                .await
            {
                Ok(()) => Ok(()),
                Err(LinkError::Refused(Refusal::Status403)) => Err(ManagerErr::Unauthorized),
                Err(LinkError::Refused(Refusal::Status409)) => Err(ManagerErr::Refused),
                Err(error) => Err(ManagerErr::Link(error.to_string())),
            }
        })
    }

    fn decide_guarded_handoff(
        &self,
        token: &str,
        message: u64,
        head_sha: &str,
        approve: bool,
    ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>> {
        let (token, head_sha) = (token.to_owned(), head_sha.to_owned());
        Box::pin(async move {
            use write_guarded_handoff_decision::Refusal;
            match self
                .0
                .write_guarded_handoff_decision(write_guarded_handoff_decision::Request {
                    message: message.to_string(),
                    body: wire::ManagerGuardedHandoffDecision {
                        token,
                        head_sha,
                        approve,
                    },
                })
                .await
            {
                Ok(answered) => Ok(answered),
                Err(LinkError::Refused(Refusal::Status403)) => Err(ManagerErr::Unauthorized),
                Err(LinkError::Refused(Refusal::Status409)) => Err(ManagerErr::Refused),
                Err(error) => Err(ManagerErr::Link(error.to_string())),
            }
        })
    }

    fn decide(
        &self,
        token: &str,
        message: u64,
        run: bool,
    ) -> Pin<Box<dyn Future<Output = Result<wire::RequestAnswered, ManagerErr>> + Send + '_>> {
        let token = token.to_owned();
        Box::pin(async move {
            match self
                .0
                .manager_decide(manager_decide::Request {
                    message: message.to_string(),
                    body: wire::ManagerDecides { token, run },
                })
                .await
            {
                Ok(answered) => Ok(answered),
                Err(LinkError::Refused(manager_decide::Refusal::Status403)) => {
                    Err(ManagerErr::Unauthorized)
                }
                Err(LinkError::Refused(manager_decide::Refusal::Status409)) => {
                    Err(ManagerErr::Refused)
                }
                Err(error) => Err(ManagerErr::Link(error.to_string())),
            }
        })
    }
}

#[derive(Clone)]
struct PendingAuth {
    client_id: String,
    request_id: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    minutes: u32,
    factory_token: Option<String>,
    in_flight: bool,
    created_at: Instant,
}

struct InFlightGuard {
    pending: Arc<Mutex<BTreeMap<String, PendingAuth>>>,
    code: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some(slot) = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&self.code)
        {
            slot.in_flight = false;
        }
    }
}

#[derive(Clone)]
struct OAuthState {
    issuer: String,
    factory_origin: String,
    default_projects: Vec<String>,
    link: Arc<dyn ManagerLink>,
    clients: Arc<Mutex<BTreeMap<String, Vec<String>>>>,
    pending: Arc<Mutex<BTreeMap<String, PendingAuth>>>,
}

/// Router exposing MCP OAuth discovery, dynamic registration, authorize/poll/token, and `/manager/mcp`.
pub fn router(issuer: &str, factory_origin: &str, link: Arc<dyn ManagerLink>) -> Router {
    router_with_projects(issuer, factory_origin, link, &[])
}

/// [`router`] with default Project scopes advertised in protected-resource and authorization-server
/// metadata and used when `/oauth/authorize` omits an explicit Project `scope`.
pub fn router_with_projects(
    issuer: &str,
    factory_origin: &str,
    link: Arc<dyn ManagerLink>,
    default_projects: &[String],
) -> Router {
    let mut normalized = Vec::new();
    for project in default_projects
        .iter()
        .flat_map(|p| parse_projects(Some(p)))
    {
        if !normalized.contains(&project) {
            normalized.push(project);
        }
    }
    let state = OAuthState {
        issuer: issuer.trim_end_matches('/').to_owned(),
        factory_origin: factory_origin.trim_end_matches('/').to_owned(),
        default_projects: normalized,
        link,
        clients: Arc::new(Mutex::new(BTreeMap::new())),
        pending: Arc::new(Mutex::new(BTreeMap::new())),
    };
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route("/oauth/register", post(register_client))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/poll", get(poll_consent))
        .route("/oauth/token", post(exchange_token))
        .route("/manager/mcp", post(manager_mcp))
        .with_state(state)
}

fn random_hex() -> Result<String, StatusCode> {
    let mut bytes = [0u8; 24];
    if getrandom::fill(&mut bytes).is_err() {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    Ok(bytes
        .into_iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect())
}

/// MCP Authorization / RFC 8252 redirect URI check: allows HTTPS URIs and loopback HTTP URIs,
/// rejecting userinfo, fragments, non-loopback plain HTTP, and other schemes.
fn is_allowed_redirect(uri: &str) -> bool {
    let Ok(parsed) = Url::parse(uri) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    }
}

fn build_redirect(uri: &str, code: &str, state: Option<&str>) -> Option<String> {
    let mut url = Url::parse(uri).ok()?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("code", code);
        if let Some(s) = state {
            pairs.append_pair("state", s);
        }
    }
    Some(url.into())
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn prune_pending(map: &mut BTreeMap<String, PendingAuth>, now: Instant) {
    map.retain(|_, entry| now.saturating_duration_since(entry.created_at) < PENDING_TTL);
}

fn cap_map<V>(map: &mut BTreeMap<String, V>, max: usize) {
    while map.len() >= max {
        let _ = map.pop_first();
    }
}

fn pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn parse_projects(scope: Option<&str>) -> Vec<String> {
    scope
        .unwrap_or_default()
        .split([' ', ','])
        .map(str::trim)
        .filter(|s| !matches!(*s, "mcp" | "manager" | "openid" | "offline_access"))
        .map(|s| s.strip_prefix("project:").unwrap_or(s))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn unauthorized(issuer: &str, error: Option<&str>) -> Response {
    let challenge = match error {
        Some(err) => format!(
            "Bearer error=\"{err}\", resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\""
        ),
        None => {
            format!("Bearer resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\"")
        }
    };
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        "Manager OAuth bearer token required",
    )
        .into_response()
}

fn token_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(body),
    )
        .into_response()
}

async fn protected_resource(State(st): State<OAuthState>) -> Json<Value> {
    let mut body = json!({
        "resource": format!("{}/manager/mcp", st.issuer),
        "authorization_servers": [st.issuer],
        "bearer_methods_supported": ["header"],
    });
    if !st.default_projects.is_empty()
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("scopes_supported".to_owned(), json!(st.default_projects));
    }
    Json(body)
}

async fn authorization_server(State(st): State<OAuthState>) -> Json<Value> {
    let mut body = json!({
        "issuer": st.issuer,
        "authorization_endpoint": format!("{}/oauth/authorize", st.issuer),
        "token_endpoint": format!("{}/oauth/token", st.issuer),
        "registration_endpoint": format!("{}/oauth/register", st.issuer),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
    });
    if !st.default_projects.is_empty()
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("scopes_supported".to_owned(), json!(st.default_projects));
    }
    Json(body)
}

#[derive(Deserialize)]
struct RegisterReq {
    redirect_uris: Vec<String>,
    #[serde(default)]
    client_name: Option<String>,
}

async fn register_client(State(st): State<OAuthState>, Json(req): Json<RegisterReq>) -> Response {
    if req.redirect_uris.is_empty() || !req.redirect_uris.iter().all(|u| is_allowed_redirect(u)) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_redirect_uri"})),
        )
            .into_response();
    }
    let Ok(raw_id) = random_hex() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let client_id = format!("mgr_{raw_id}");
    {
        let mut clients = st.clients.lock().unwrap_or_else(PoisonError::into_inner);
        cap_map(&mut clients, MAX_CLIENTS);
        clients.insert(client_id.clone(), req.redirect_uris.clone());
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "client_id": client_id,
            "client_name": req.client_name.unwrap_or_else(|| "jidoka-manager".to_owned()),
            "redirect_uris": req.redirect_uris,
            "grant_types": ["authorization_code"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    #[serde(default)]
    response_type: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    redirect_uri: String,
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    minutes: Option<u32>,
}

async fn authorize(State(st): State<OAuthState>, Query(q): Query<AuthorizeQuery>) -> Response {
    if q.response_type.as_deref() != Some("code") {
        return (StatusCode::BAD_REQUEST, "response_type must be code").into_response();
    }
    let Some(client_id) = q.client_id.filter(|id| !id.is_empty()) else {
        return (StatusCode::BAD_REQUEST, "client_id is required").into_response();
    };
    let registered = st
        .clients
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&client_id)
        .is_some_and(|uris| uris.iter().any(|u| u == &q.redirect_uri));
    if !registered || !is_allowed_redirect(&q.redirect_uri) {
        return (
            StatusCode::BAD_REQUEST,
            "client_id or redirect_uri not registered",
        )
            .into_response();
    }
    if q.code_challenge_method.as_deref() != Some("S256") || q.code_challenge.is_empty() {
        return (StatusCode::BAD_REQUEST, "PKCE S256 is required").into_response();
    }
    let mut projects = parse_projects(q.scope.as_deref());
    if projects.is_empty() {
        projects.clone_from(&st.default_projects);
    }
    if projects.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "scope must name at least one Project",
        )
            .into_response();
    }
    let minutes = q.minutes.unwrap_or(60).clamp(1, 480);
    let request_id = match st.link.ask(projects, minutes).await {
        Ok(id) => id,
        Err(why) => return (StatusCode::BAD_GATEWAY, why).into_response(),
    };
    let Ok(code) = random_hex() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    {
        let mut pending = st.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        prune_pending(&mut pending, now);
        cap_map(&mut pending, MAX_PENDING);
        pending.insert(
            code.clone(),
            PendingAuth {
                client_id,
                request_id: request_id.clone(),
                redirect_uri: q.redirect_uri,
                state: q.state,
                code_challenge: q.code_challenge,
                minutes,
                factory_token: None,
                in_flight: false,
                created_at: now,
            },
        );
    }
    let req_param = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("request", &request_id)
        .finish();
    let consent_url = html_escape(&format!("{}/#managers?{req_param}", st.factory_origin));
    let safe_id = html_escape(&request_id);
    let html = format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>Approve Manager</title></head>\
         <body style='font-family:sans-serif;background:#0f1115;color:#e6e8ee;padding:32px'>\
         <h2>Approve Manager in Jidoka Factory</h2>\
         <p>Request <code>{safe_id}</code> is waiting for your passkey tap.</p>\
         <p><a href='{consent_url}' target='_blank' rel='noopener noreferrer' style='color:#5b9cf6'>Open Factory Consent Screen</a></p>\
         <p id='st'>Waiting for approval...</p>\
         <script>let busy=false;const t=setInterval(async()=>{{if(busy)return;busy=true;try{{const r=await fetch('/oauth/poll?code={code}');const d=await r.json();\
         if(d.redirect){{clearInterval(t);location.href=d.redirect;}}else if(d.status!=='pending'){{clearInterval(t);document.getElementById('st').textContent='Request '+d.status;}}}}catch{{}}finally{{busy=false;}}}},1500);</script>\
         </body></html>"
    );
    Html(html).into_response()
}

#[derive(Deserialize)]
struct PollQuery {
    code: String,
}

#[derive(Serialize)]
struct PollResp {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect: Option<String>,
}

async fn poll_consent(State(st): State<OAuthState>, Query(q): Query<PollQuery>) -> Response {
    let entry = {
        let mut pending = st.pending.lock().unwrap_or_else(PoisonError::into_inner);
        prune_pending(&mut pending, Instant::now());
        let Some(slot) = pending.get_mut(&q.code) else {
            return Json(PollResp {
                status: "gone",
                redirect: None,
            })
            .into_response();
        };
        if slot.factory_token.is_some() {
            return Json(PollResp {
                status: "approved",
                redirect: build_redirect(&slot.redirect_uri, &q.code, slot.state.as_deref()),
            })
            .into_response();
        }
        if slot.in_flight {
            return Json(PollResp {
                status: "pending",
                redirect: None,
            })
            .into_response();
        }
        slot.in_flight = true;
        slot.clone()
    };
    let _guard = InFlightGuard {
        pending: Arc::clone(&st.pending),
        code: q.code.clone(),
    };
    match st.link.take(&entry.request_id).await {
        Ok(TokenWait::Pending) | Err(_) => Json(PollResp {
            status: "pending",
            redirect: None,
        })
        .into_response(),
        Ok(TokenWait::Given(token)) => {
            let (status, redirect) = st
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_mut(&q.code)
                .map_or(("gone", None), |slot| {
                    slot.factory_token = Some(token);
                    (
                        "approved",
                        build_redirect(&entry.redirect_uri, &q.code, entry.state.as_deref()),
                    )
                });
            Json(PollResp { status, redirect }).into_response()
        }
        Ok(TokenWait::Denied) => {
            st.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&q.code);
            Json(PollResp {
                status: "denied",
                redirect: None,
            })
            .into_response()
        }
        Ok(TokenWait::Gone) => {
            st.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&q.code);
            Json(PollResp {
                status: "gone",
                redirect: None,
            })
            .into_response()
        }
    }
}

#[derive(Deserialize)]
struct TokenForm {
    grant_type: String,
    code: String,
    code_verifier: String,
    redirect_uri: String,
    #[serde(default)]
    client_id: Option<String>,
}

async fn exchange_token(State(st): State<OAuthState>, Form(form): Form<TokenForm>) -> Response {
    if form.grant_type != "authorization_code" {
        return token_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "unsupported_grant_type"}),
        );
    }
    let extracted = {
        let mut pending = st.pending.lock().unwrap_or_else(PoisonError::into_inner);
        prune_pending(&mut pending, Instant::now());
        if pending
            .get(&form.code)
            .is_some_and(|e| e.factory_token.is_none())
        {
            return token_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "authorization_pending"}),
            );
        }
        pending
            .remove(&form.code)
            .and_then(|mut e| e.factory_token.take().map(|t| (e, t)))
    };
    let Some((entry, token)) = extracted else {
        return token_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_grant"}));
    };
    if form.client_id.as_deref() != Some(entry.client_id.as_str())
        || entry.redirect_uri != form.redirect_uri
        || pkce_s256(&form.code_verifier) != entry.code_challenge
    {
        return token_response(StatusCode::BAD_REQUEST, json!({"error": "invalid_grant"}));
    }
    token_response(
        StatusCode::OK,
        json!({
            "access_token": token,
            "token_type": "Bearer",
            "expires_in": u64::from(entry.minutes) * 60,
        }),
    )
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .filter(|t| !t.is_empty())
}

fn mcp_ok(id: &Value, result: &Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn mcp_err(id: &Value, code: i64, message: &str) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

fn manager_tools() -> Value {
    json!({
        "tools": [
            {
                "name": "manager_inbox",
                "description": "Read the human Inbox of an approved Project.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string"},
                        "after": {"type": "integer", "minimum": 0},
                        "open": {"type": "boolean"}
                    },
                    "required": ["project"]
                }
            },
            {
                "name": "manager_reply",
                "description": "Reply to a Message in an approved Project's human Inbox. Use manager_resolve_input for Inputs or manager_decide_guarded_handoff for Guarded-path Handoffs.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "message": {"type": "integer", "minimum": 1},
                        "body": {"type": "string"},
                        "headSha": {"type": "string"}
                    },
                    "required": ["message", "body"]
                }
            },
            {
                "name": "manager_resolve_input",
                "description": "Resolve the Input shown in an approved Project's human Inbox, once its Forge comment has been addressed. Newer comments still hold the merge.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"message": {"type": "integer", "minimum": 1}},
                    "required": ["message"]
                }
            },
            {
                "name": "manager_decide_guarded_handoff",
                "description": "Approve or decline a Guarded-path Handoff for the exact commit shown in the Inbox.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "message": {"type": "integer", "minimum": 1},
                        "headSha": {"type": "string", "minLength": 1},
                        "approve": {"type": "boolean"}
                    },
                    "required": ["message", "headSha", "approve"]
                }
            },
            {
                "name": "manager_decide",
                "description": "Decide whether an optional Step runs for a Message in an approved Project.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "message": {"type": "integer", "minimum": 1},
                        "run": {"type": "boolean"}
                    },
                    "required": ["message", "run"]
                }
            }
        ]
    })
}

async fn manager_mcp(State(st): State<OAuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = bearer(&headers) else {
        return unauthorized(&st.issuer, None);
    };
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return mcp_err(&Value::Null, -32700, "parse error");
    };
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let Some(id) = req.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    match method {
        "initialize" => mcp_ok(
            id,
            &json!({
                "protocolVersion": req.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or("2025-11-25"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "jidoka-manager", "version": env!("CARGO_PKG_VERSION")},
            }),
        ),
        "ping" => mcp_ok(id, &json!({})),
        "tools/list" => mcp_ok(id, &manager_tools()),
        "tools/call" => call_manager_tool(&st, token, id, req.get("params")).await,
        _ => mcp_err(id, -32601, "method not found"),
    }
}

async fn call_manager_tool(
    st: &OAuthState,
    token: &str,
    id: &Value,
    params: Option<&Value>,
) -> Response {
    let name = params
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let args = params.and_then(|p| p.get("arguments"));
    match name {
        "manager_inbox" => {
            let Some(project) = args.and_then(|a| a.get("project")).and_then(Value::as_str) else {
                return mcp_err(id, -32602, "project is required");
            };
            let after = args
                .and_then(|a| a.get("after"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let open = args
                .and_then(|a| a.get("open"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match st.link.inbox(token, project, after, open).await {
                Ok(msgs) => {
                    let text = serde_json::to_string(&msgs).unwrap_or_default();
                    mcp_ok(
                        id,
                        &json!({"content": [{"type": "text", "text": text}], "isError": false}),
                    )
                }
                Err(err) => tool_err(&st.issuer, id, &err),
            }
        }
        "manager_reply" => {
            let Some(message) = args.and_then(|a| a.get("message")).and_then(Value::as_u64) else {
                return mcp_err(id, -32602, "message is required");
            };
            let Some(body) = args
                .and_then(|a| a.get("body"))
                .and_then(Value::as_str)
                .filter(|b| !b.trim().is_empty())
            else {
                return mcp_err(id, -32602, "body is required");
            };
            let head_sha = args.and_then(|a| a.get("headSha")).and_then(Value::as_str);
            match st.link.reply(token, message, head_sha, body).await {
                Ok(ans) => mcp_ok(
                    id,
                    &json!({"content": [{"type": "text", "text": format!("replied (closed {} message(s))", ans.closed.len())}], "isError": false}),
                ),
                Err(err) => tool_err(&st.issuer, id, &err),
            }
        }
        "manager_resolve_input" => {
            let Some(message) = args
                .and_then(|a| a.get("message"))
                .and_then(Value::as_u64)
                .filter(|id| *id != 0 && i64::try_from(*id).is_ok())
            else {
                return mcp_err(id, -32602, "a positive message id is required");
            };
            match st.link.resolve_input(token, message).await {
                Ok(()) => mcp_ok(
                    id,
                    &json!({"content": [{"type": "text", "text": "Input resolved in the Factory."}], "isError": false}),
                ),
                Err(err) => tool_err(&st.issuer, id, &err),
            }
        }
        "manager_decide_guarded_handoff" => guarded_decision(st, token, id, args).await,
        "manager_decide" => {
            let Some(message) = args.and_then(|a| a.get("message")).and_then(Value::as_u64) else {
                return mcp_err(id, -32602, "message is required");
            };
            let Some(run) = args.and_then(|a| a.get("run")).and_then(Value::as_bool) else {
                return mcp_err(id, -32602, "run is required");
            };
            match st.link.decide(token, message, run).await {
                Ok(ans) => mcp_ok(
                    id,
                    &json!({"content": [{"type": "text", "text": format!("decided (closed {} message(s))", ans.closed.len())}], "isError": false}),
                ),
                Err(err) => tool_err(&st.issuer, id, &err),
            }
        }
        _ => mcp_err(id, -32602, "unknown tool"),
    }
}

async fn guarded_decision(
    st: &OAuthState,
    token: &str,
    id: &Value,
    args: Option<&Value>,
) -> Response {
    let Some(message) = args
        .and_then(|a| a.get("message"))
        .and_then(Value::as_u64)
        .filter(|id| *id != 0)
    else {
        return mcp_err(id, -32602, "a positive message id is required");
    };
    let Some(head_sha) = args
        .and_then(|a| a.get("headSha"))
        .and_then(Value::as_str)
        .filter(|sha| !sha.trim().is_empty())
    else {
        return mcp_err(id, -32602, "headSha is required");
    };
    let Some(approve) = args.and_then(|a| a.get("approve")).and_then(Value::as_bool) else {
        return mcp_err(id, -32602, "approve is required");
    };
    match st
        .link
        .decide_guarded_handoff(token, message, head_sha, approve)
        .await
    {
        Ok(_) => {
            let text = if approve {
                "Guarded-path changes approved"
            } else {
                "Guarded-path changes declined"
            };
            mcp_ok(
                id,
                &json!({"content": [{"type": "text", "text": text}], "isError": false}),
            )
        }
        Err(ManagerErr::Refused) => mcp_ok(
            id,
            &json!({"content": [{"type": "text", "text": "Decision not recorded. Check write Access and refresh the Inbox for the current Guarded-path Handoff and head."}], "isError": true}),
        ),
        Err(err) => tool_err(&st.issuer, id, &err),
    }
}

fn tool_err(issuer: &str, id: &Value, err: &ManagerErr) -> Response {
    match err {
        ManagerErr::Unauthorized => unauthorized(issuer, Some("invalid_token")),
        ManagerErr::Refused => mcp_ok(
            id,
            &json!({"content": [{"type": "text", "text": "Message or Project is out of scope or already answered"}], "isError": true}),
        ),
        ManagerErr::Link(_) => mcp_ok(
            id,
            &json!({"content": [{"type": "text", "text": "Factory unreachable; try again later"}], "isError": true}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escape_escapes_all_special_chars() {
        assert_eq!(
            html_escape(r#"<a href="x&y">'z'</a>"#),
            "&lt;a href=&quot;x&amp;y&quot;&gt;&#39;z&#39;&lt;/a&gt;"
        );
    }

    #[test]
    fn cap_map_evicts_oldest_at_limit() {
        let mut map = BTreeMap::new();
        map.insert("a".to_owned(), 1);
        map.insert("b".to_owned(), 2);
        cap_map(&mut map, 2);
        assert_eq!(map.len(), 1);
        assert!(!map.contains_key("a"));
    }
}
