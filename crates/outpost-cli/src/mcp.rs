//! The Outpost's MCP endpoint, which is the only one: an Agent on the Host reaches it, and every tool call becomes an Event of the Outpost
//! ([access](../../../mdbook/access/agents.md#bearers)). An Agent authenticates with a bearer that the Outpost mints for each run of the Agent, bound to its
//! Worker and to the tools of its Role, sent on every request. It speaks both eras of the protocol by needing no session: `initialize` is
//! answered for the clients that send it, and no request needs one.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use jidoka_domain::command::WorkerId;
use jidoka_outpost_store::OutpostStore;
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{Api, offer_forge_key, read_mirror_route};
use jidoka_protocol::types::{ForgeKeyOffer, MirrorRoute};
use serde_json::{Value, json};

use crate::clock;
use crate::mirror::{MirrorError, Mirrors, is_local_route};
use crate::worktree::{CheckedWorktree, Worktrees};

#[derive(Debug)]
pub(crate) enum Checkout {
    Managed(CheckedWorktree),
    Review(Worktrees, PathBuf),
}

impl Checkout {
    pub(crate) fn git_dir(&self) -> Result<Option<&Path>, MirrorError> {
        match self {
            Self::Managed(checked) => checked.git_dir().map(Some).map_err(MirrorError::Git),
            Self::Review(..) => Ok(None),
        }
    }

    fn head(&self) -> Result<String, String> {
        match self {
            Self::Managed(checked) => checked.head(),
            Self::Review(trees, path) => trees.head(path),
        }
    }
}

/// What a bearer lets its Agent do.
#[derive(Debug, Clone)]
pub(crate) struct Grant {
    pub(crate) worker: WorkerId,
    tools: BTreeSet<String>,
    read_only: bool,
    checkout: Option<Arc<Checkout>>,
}

/// The bearers that are good now: minted when an Agent starts, revoked when it is stopped or ends.
#[derive(Debug, Default)]
pub struct Tokens {
    grants: Mutex<BTreeMap<String, Grant>>,
}

impl Tokens {
    /// Mint a bearer for the Agent of `worker`, good for the tools named.
    ///
    /// # Errors
    /// The text of the failure when the system has no randomness to give.
    pub fn mint(&self, worker: &WorkerId, tools: &[&str]) -> Result<String, String> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        let mut bearer = String::new();
        for byte in bytes {
            write!(bearer, "{byte:02x}").map_err(|error| error.to_string())?;
        }
        self.restore(bearer.clone(), worker, tools.iter().copied(), false, None);
        Ok(bearer)
    }

    pub(crate) fn restore<'a>(
        &self,
        bearer: String,
        worker: &WorkerId,
        tools: impl Iterator<Item = &'a str>,
        read_only: bool,
        checkout: Option<CheckedWorktree>,
    ) {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                bearer,
                Grant {
                    worker: worker.clone(),
                    tools: tools
                        .filter(|tool| !read_only || !matches!(*tool, "push" | "sync"))
                        .map(str::to_owned)
                        .collect(),
                    read_only,
                    checkout: checkout.map(|checked| Arc::new(Checkout::Managed(checked))),
                },
            );
    }

    /// Mark a grant as `read_only`, withholding write/push git tools and binding any claimed review to its Worktree.
    pub fn mark_read_only(&self, bearer: &str, review_worktree: Option<(Worktrees, PathBuf)>) {
        self.configure_checkout(
            bearer,
            true,
            review_worktree.map(|(trees, path)| Checkout::Review(trees, path)),
        );
    }

    pub(crate) fn bind_checkout(
        &self,
        bearer: &str,
        read_only: bool,
        checkout: Option<CheckedWorktree>,
    ) {
        self.configure_checkout(bearer, read_only, checkout.map(Checkout::Managed));
    }

    fn configure_checkout(&self, bearer: &str, read_only: bool, checkout: Option<Checkout>) {
        if let Some(grant) = self
            .grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(bearer)
        {
            grant.read_only = read_only;
            grant.checkout = checkout.map(Arc::new);
            if read_only {
                grant.tools.remove("push");
                grant.tools.remove("sync");
            }
        }
    }

    /// Whether a Worker has a bearer that is good now.
    #[must_use]
    pub fn has(&self, worker: &WorkerId) -> bool {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|grant| &grant.worker == worker)
    }

    /// Revoke every bearer of a Worker.
    pub fn revoke(&self, worker: &WorkerId) {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, grant| &grant.worker != worker);
    }

    pub(crate) fn grant(&self, bearer: &str) -> Option<Grant> {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(bearer)
            .cloned()
    }
}

/// What a read of an Agent's Inbox gave: the Replies, each with its number, and the number to read on from.
pub struct Read {
    /// The Replies in order.
    pub replies: Vec<(u64, String)>,
    /// Where to read on.
    pub next: u64,
}

/// What [`Replies::read`] answers.
pub type ReadFuture<'a> = Pin<Box<dyn Future<Output = Result<Read, String>> + Send + 'a>>;

/// The Replies to what an Agent asked, which the Factory holds in the Agent's Inbox: the Outpost reads them over its link when the Agent
/// looks.
pub trait Replies: Send + Sync {
    /// The Replies in the Inbox of the Agent of `worker` after `after`, each with its number, in order, and the number to read on from.
    fn read<'a>(&'a self, worker: &'a WorkerId, after: u64) -> ReadFuture<'a>;

    /// The Decision requests that the Coordinator `worker` may answer, after `after`, as JSON for the Agent.
    fn requests<'a>(&'a self, _worker: &'a WorkerId, _after: u64) -> Told<'a> {
        no_coordination()
    }

    /// The Coordinator `worker` answers a request.
    fn answer<'a>(&'a self, _worker: &'a WorkerId, _request: u64, _body: &'a str) -> Told<'a> {
        no_coordination()
    }

    /// The Coordinator `worker` decides whether the optional Step that a request is about runs.
    fn decide<'a>(&'a self, _worker: &'a WorkerId, _request: u64, _run: bool) -> Told<'a> {
        no_coordination()
    }

    /// The Coordinator `worker` passes a request to the people.
    fn escalate<'a>(&'a self, _worker: &'a WorkerId, _request: u64, _body: &'a str) -> Told<'a> {
        no_coordination()
    }

    /// The Coordinator `worker` tells the people.
    fn notice<'a>(&'a self, _worker: &'a WorkerId, _body: &'a str) -> Told<'a> {
        no_coordination()
    }
}

/// Why the Factory did not do what a Coordinator asked.
#[derive(Debug)]
pub enum Trouble {
    /// It refused: the request is not the Coordinator's, or was answered already.
    Refused,
    /// It could not be done now: the link or the Factory failed.
    Down(String),
}

/// What a Coordinator's call answers: what the Agent is told, as JSON.
pub type Told<'a> = Pin<Box<dyn Future<Output = Result<Value, Trouble>> + Send + 'a>>;

fn no_coordination<'a>() -> Told<'a> {
    Box::pin(async {
        Err(Trouble::Down(
            "this link has no Coordinator calls".to_owned(),
        ))
    })
}

/// Active Worktree and upstream Forge binding of a running Worker for bundle `push` and `sync`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkerBinding {
    /// Project name (scopes the Outpost's bare Mirror and Forge key).
    pub project: String,
    /// Factory issue id (`project#number`) for `wrq` auto-tagging.
    pub issue: String,
    /// URL at preparation time, used by native tools only for unmanaged local fixtures.
    pub url: String,
    /// Agent's Worktree directory.
    pub worktree: PathBuf,
    /// Issue branch this Worker is permitted to push.
    pub branch: String,
}

#[derive(Default)]
enum ForgeRoute {
    #[default]
    Unconfirmed,
    Blocked,
    Confirmed(MirrorRoute),
}

impl ForgeRoute {
    fn is_current(&self, route: &MirrorRoute) -> bool {
        matches!(self, Self::Confirmed(confirmed) if confirmed == route)
    }
}

#[derive(Default)]
struct ProjectRoute {
    current: Mutex<ForgeRoute>,
    refresh: Arc<tokio::sync::Mutex<()>>,
}

type RouteFuture<'a> = Pin<Box<dyn Future<Output = Result<MirrorRoute, MirrorError>> + Send + 'a>>;

trait FactoryRoutes: Send + Sync {
    fn refresh<'a>(&'a self, git: &'a Arc<WorkerGit>, project: &'a str) -> RouteFuture<'a>;
}

impl<A: Api> FactoryRoutes for A {
    fn refresh<'a>(&'a self, git: &'a Arc<WorkerGit>, project: &'a str) -> RouteFuture<'a> {
        Box::pin(git.refresh_route(self, project))
    }
}

/// Shared Mirror and active Worker git bindings used by MCP `push`, `sync`, and auto-push on `done`.
pub struct WorkerGit {
    mirrors: Arc<Mirrors>,
    bindings: Mutex<BTreeMap<WorkerId, WorkerBinding>>,
    clones: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>,
    routes: Mutex<BTreeMap<String, Arc<ProjectRoute>>>,
    factory: Option<Box<dyn FactoryRoutes>>,
}

impl WorkerGit {
    /// Create a registry backed by `mirrors`.
    #[must_use]
    pub fn new(mirrors: Arc<Mirrors>) -> Self {
        Self {
            mirrors,
            bindings: Mutex::new(BTreeMap::new()),
            clones: Mutex::new(BTreeMap::new()),
            routes: Mutex::new(BTreeMap::new()),
            factory: None,
        }
    }

    /// Revalidate the Factory's Forge route and key registration before every native Git tool.
    #[must_use]
    pub fn with_factory(mut self, link: impl Api + 'static) -> Self {
        self.factory = Some(Box::new(link));
        self
    }

    /// Access the underlying Mirror manager.
    #[must_use]
    pub fn mirrors(&self) -> &Mirrors {
        &self.mirrors
    }

    fn project_route(&self, project: &str) -> Arc<ProjectRoute> {
        let mut routes = self.routes.lock().unwrap_or_else(PoisonError::into_inner);
        match routes.get(project) {
            Some(lock) => Arc::clone(lock),
            None => Arc::clone(routes.entry(project.to_owned()).or_default()),
        }
    }

    /// Apply the pins of a route whose Forge key registration the Factory has confirmed.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the route or pins cannot be installed; native tools stay blocked.
    pub fn confirm_route(&self, project: &str, route: &MirrorRoute) -> Result<(), MirrorError> {
        let state = self.project_route(project);
        let mut current = state.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.is_current(route) {
            return Ok(());
        }
        *current = ForgeRoute::Blocked;
        if self.factory.is_some() || !crate::mirror::is_local_route(&route.ssh_url) {
            self.mirrors.pin_forge_hosts(project, route)?;
        }
        *current = ForgeRoute::Confirmed(route.clone());
        Ok(())
    }

    /// Block native Git tools for the Project without dropping its Worker bindings.
    pub fn block_route(&self, project: &str) {
        let state = self.project_route(project);
        *state.current.lock().unwrap_or_else(PoisonError::into_inner) = ForgeRoute::Blocked;
    }

    /// Whether native Git tools are using this exact confirmed URL and pins.
    #[must_use]
    pub fn route_is_current(&self, project: &str, route: &MirrorRoute) -> bool {
        let state = self.project_route(project);
        let current = state.current.lock().unwrap_or_else(PoisonError::into_inner);
        current.is_current(route)
    }

    /// Refresh the Project's Factory confirmation and apply it only after matching registration.
    ///
    /// # Errors
    /// Returns [`MirrorError`] and blocks native Git tools if the confirmation or registration fails.
    pub async fn refresh_route(
        self: &Arc<Self>,
        link: &impl Api,
        project: &str,
    ) -> Result<MirrorRoute, MirrorError> {
        let state = self.project_route(project);
        let refresh = Arc::clone(&state.refresh).lock_owned().await;
        let route = link
            .read_mirror_route(read_mirror_route::Request {
                project: project.to_owned(),
            })
            .await
            .map_err(|error| match error {
                LinkError::Refused(_) => MirrorError::Git(format!(
                    "Project {project} has no confirmed Forge SSH route available to this Outpost"
                )),
                other => MirrorError::Git(other.to_string()),
            });
        let (refresh, result) = match route {
            Ok(route) => {
                let git = Arc::clone(self);
                let key_project = project.to_owned();
                // Keep refresh exclusion even if the request is cancelled during a disk update.
                let (refresh, route, key) = tokio::task::spawn_blocking(move || {
                    let mut current = state.current.lock().unwrap_or_else(PoisonError::into_inner);
                    if !current.is_current(&route) {
                        *current = ForgeRoute::Blocked;
                    }
                    drop(current);
                    let key = git.mirrors.forge_public_key(&key_project);
                    (refresh, route, key)
                })
                .await
                .map_err(|error| MirrorError::Git(error.to_string()))?;
                let result = match key {
                    Ok(key) => registered_route(link, project, route, key).await,
                    Err(error) => Err(error),
                };
                (refresh, result)
            }
            Err(error) => (refresh, Err(error)),
        };
        let git = Arc::clone(self);
        let project = project.to_owned();
        tokio::task::spawn_blocking(move || {
            let _refresh = refresh;
            match result {
                Ok(route) => {
                    git.confirm_route(&project, &route)?;
                    Ok(route)
                }
                Err(error) => {
                    git.block_route(&project);
                    Err(error)
                }
            }
        })
        .await
        .map_err(|error| MirrorError::Git(error.to_string()))?
    }

    async fn authorize_route(self: &Arc<Self>, project: &str) -> Result<(), MirrorError> {
        if let Some(factory) = &self.factory {
            factory.refresh(self, project).await?;
        }
        Ok(())
    }

    pub(crate) fn with_route<T>(
        &self,
        project: &str,
        operation: impl FnOnce(&str) -> Result<T, MirrorError>,
    ) -> Result<T, MirrorError> {
        self.with_trusted_route(project, None, operation)
    }

    fn with_trusted_route<T>(
        &self,
        project: &str,
        local_fixture: Option<&str>,
        operation: impl FnOnce(&str) -> Result<T, MirrorError>,
    ) -> Result<T, MirrorError> {
        // Lock in Clone → route → Mirror order so the URL and its pins cannot diverge.
        let state = self.project_route(project);
        let current = state.current.lock().unwrap_or_else(PoisonError::into_inner);
        let route = match &*current {
            ForgeRoute::Confirmed(route) => Some(route.ssh_url.as_str()),
            ForgeRoute::Unconfirmed => local_fixture,
            ForgeRoute::Blocked => None,
        };
        operation(route.ok_or_else(|| {
            MirrorError::Git(
                "no currently confirmed Forge SSH route with a registered Forge key".to_owned(),
            )
        })?)
    }

    /// Register `worker`'s Worktree and issue branch.
    pub fn bind(&self, worker: WorkerId, binding: WorkerBinding) {
        self.bindings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(worker, binding);
    }

    /// Remove `worker`'s binding when its Run ends.
    pub fn unbind(&self, worker: &WorkerId) {
        self.bindings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(worker);
    }

    pub(crate) fn with_clone<T>(
        &self,
        clone: &std::path::Path,
        use_clone: impl FnOnce() -> T,
    ) -> T {
        let lock = Arc::clone(
            self.clones
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(clone.to_owned())
                .or_default(),
        );
        let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
        use_clone()
    }

    fn with_checkout<T>(
        &self,
        worker: &WorkerId,
        binding: &WorkerBinding,
        checkout: Option<&Checkout>,
        operation: impl FnOnce(&str, Option<&Path>) -> Result<T, MirrorError>,
    ) -> Result<(T, bool), MirrorError> {
        let run = || {
            if !self
                .bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(worker)
                .is_some_and(|active| active == binding)
            {
                return Err(missing_binding());
            }
            let metadata = checkout.map(Checkout::git_dir).transpose()?.flatten();
            if metadata.is_none() && self.mirrors.agent_user().is_some() {
                return Err(missing_binding());
            }
            let local_fixture =
                (self.factory.is_none() && metadata.is_none() && is_local_route(&binding.url))
                    .then_some(binding.url.as_str());
            self.with_trusted_route(&binding.project, local_fixture, |route| {
                operation(route, metadata).map(|result| (result, !is_local_route(route)))
            })
        };
        if let Some(Checkout::Managed(checked)) = checkout {
            self.with_clone(checked.clone_dir(), run)
        } else {
            run()
        }
    }

    pub(crate) fn binding(&self, worker: &WorkerId) -> Option<WorkerBinding> {
        self.bindings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(worker)
            .cloned()
    }

    pub(crate) fn is_worktree_bound(&self, worktree: &std::path::Path) -> bool {
        self.bindings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|b| b.worktree == worktree)
    }

    pub(crate) fn bound_worktrees(&self) -> Vec<PathBuf> {
        self.bindings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|b| b.worktree.clone())
            .collect()
    }
}

async fn registered_route(
    link: &impl Api,
    project: &str,
    route: MirrorRoute,
    public_key: String,
) -> Result<MirrorRoute, MirrorError> {
    let offered = link
        .offer_forge_key(offer_forge_key::Request {
            project: project.to_owned(),
            body: ForgeKeyOffer { public_key },
        })
        .await
        .map_err(|error| match error {
            LinkError::Refused(_) => MirrorError::Git(format!(
                "the Forge SSH route for Project {project} was withdrawn"
            )),
            other => MirrorError::Git(other.to_string()),
        })?;
    if offered.route != route {
        return Err(MirrorError::Git(format!(
            "the Forge SSH route for Project {project} changed during key preparation"
        )));
    }
    if !offered.ready {
        return Err(MirrorError::Git(format!(
            "waiting for the Factory to register this Outpost's Forge key for Project {project}"
        )));
    }
    Ok(route)
}

struct Shared<S> {
    tokens: Arc<Tokens>,
    store: Arc<S>,
    replies: Arc<dyn Replies>,
    git: Option<Arc<WorkerGit>>,
}

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self {
            tokens: Arc::clone(&self.tokens),
            store: Arc::clone(&self.store),
            replies: Arc::clone(&self.replies),
            git: self.git.as_ref().map(Arc::clone),
        }
    }
}

/// The router of the endpoint, at `/mcp`.
pub fn router<S: OutpostStore + 'static>(
    tokens: Arc<Tokens>,
    store: Arc<S>,
    replies: Arc<dyn Replies>,
) -> Router {
    Router::new()
        .route("/mcp", post(rpc::<S>))
        .with_state(Shared {
            tokens,
            store,
            replies,
            git: None,
        })
}

/// [`router`] with Outpost Mirror `push` / `sync` and auto-push on `done`.
pub fn router_with_git<S: OutpostStore + 'static>(
    tokens: Arc<Tokens>,
    store: Arc<S>,
    replies: Arc<dyn Replies>,
    git: Arc<WorkerGit>,
) -> Router {
    Router::new()
        .route("/mcp", post(rpc::<S>))
        .with_state(Shared {
            tokens,
            store,
            replies,
            git: Some(git),
        })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the result is built for the call: `json!` borrows it"
)]
fn reply(id: &Value, result: Value) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn failure(id: &Value, code: i64, message: &str) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

fn escalate_tool_schema() -> Value {
    json!({
        "name": "escalate",
        "description": "Pass a Decision request that you cannot or may not decide to the people, structured in 5 parts (original requirement, proposed expansion or tradeoff, smallest compliant alternative, concrete consequences of accept vs. decline, recommendation with rationale). A person answers it.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "request": {"type": "integer", "minimum": 1, "description": "The number of the request."},
                "requirement": {"type": "string", "description": "1. Original requirement."},
                "tradeoff": {"type": "string", "description": "2. Proposed expansion or tradeoff."},
                "smallest_alternative": {"type": "string", "description": "3. Smallest compliant alternative."},
                "consequences": {"type": "string", "description": "4. Concrete consequences of accept vs. decline."},
                "recommendation": {"type": "string", "description": "5. Recommendation with rationale."},
                "reason": {"type": "string", "description": "Fallback free-text reason when structured parts are not provided."},
            },
            "required": ["request"],
        },
    })
}

/// The tools an Agent can be granted.
fn tool_list(granted: &BTreeSet<String>) -> Vec<Value> {
    let mut tools = Vec::new();
    if granted.contains("done") {
        tools.push(json!({
            "name": "done",
            "description": "Say that the work of this Step is done, with its outcome. Nothing else moves the work forward.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "outcome": {"type": "string", "description": "How the Step ended, as its Pipeline names it."},
                    "findings": {"type": "array", "description": "Optional typed review Findings (categories, severity, location, problem, fix)."},
                    "answers": {"type": "object", "description": "Optional answers to open Finding ids (still_present, fixed, withdrawn, disputed, out_of_scope)."},
                    "head_sha": {"type": "string", "description": "For reviews that require a commit, give the full SHA of the commit you actually reviewed. If your Brief names the Worktree commit and you reviewed it, copy that SHA here."},
                    "base_head": {"type": "string", "description": "Optional base commit SHA for range-diff after rebase."},
                    "post_merge_actions": {"type": "array", "description": "Optional declared post-merge human-only actions ({action, why_only_human})."},
                    "evidence": {"type": "array", "items": {"type": "string"}, "description": "Optional wrq job ids proving required Step checks passed."},
                },
                "required": ["outcome"],
            },
        }));
    }
    if granted.contains("ask") {
        tools.push(json!({
            "name": "ask",
            "description": "Ask for a decision or for data that this Step cannot go on without. The Project's Coordinator answers, or passes it to a person. The answer is not part of this call's result.",
            "inputSchema": {
                "type": "object",
                "properties": {"question": {"type": "string", "description": "What is needed, and what it is needed for."}},
                "required": ["question"],
            },
        }));
    }
    if granted.contains("requests") {
        tools.push(json!({
            "name": "requests",
            "description": "Read Decision requests, Forge Inputs and Failure Alerts. Pass the last result's `next` as `after`. Only Decision requests take `answer`; a User or their Manager can resolve an Input from the human Inbox.",
            "inputSchema": {
                "type": "object",
                "properties": {"after": {"type": "integer", "minimum": 0, "description": "The number of the last request you read; 0 for all."}},
            },
        }));
    }
    if granted.contains("answer") {
        tools.push(json!({
            "name": "answer",
            "description": "Answer a Decision request: the Agent that asked finds the answer in its inbox. The first answer closes the request.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": {"type": "integer", "minimum": 1, "description": "The number of the request."},
                    "answer": {"type": "string", "description": "What the asker needs to go on."},
                },
                "required": ["request", "answer"],
            },
        }));
    }
    if granted.contains("decide") {
        tools.push(json!({
            "name": "decide",
            "description": "Decide whether the optional Step that a Decision request of the Factory asks about runs. Such a request is decided, not answered: the Pipeline goes on as you decide.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": {"type": "integer", "minimum": 1, "description": "The number of the request."},
                    "run": {"type": "boolean", "description": "true to run the Step, false to go past it."},
                },
                "required": ["request", "run"],
            },
        }));
    }
    if granted.contains("escalate") {
        tools.push(escalate_tool_schema());
    }
    if granted.contains("notice") {
        tools.push(json!({
            "name": "notice",
            "description": "Tell the people a decision that really matters. Nothing awaits an answer to it.",
            "inputSchema": {
                "type": "object",
                "properties": {"text": {"type": "string", "description": "What the people should know."}},
                "required": ["text"],
            },
        }));
    }
    if granted.contains("inbox") {
        tools.push(json!({
            "name": "inbox",
            "description": "Read Replies and Forge Inputs for this Role. Pass the last result's `next` as `after` to read what's new. Inputs are marked [INPUT]; an Inbox Reply does not resolve a Forge conversation.",
            "inputSchema": {
                "type": "object",
                "properties": {"after": {"type": "integer", "minimum": 0, "description": "The number of the last answer you read; 0 for all."}},
            },
        }));
    }
    add_git_tools(granted, &mut tools);
    tools
}

fn add_git_tools(granted: &BTreeSet<String>, tools: &mut Vec<Value>) {
    if granted.contains("push") {
        tools.push(json!({
            "name": "push",
            "description": "Bundle and push this Worker's issue branch to the Forge through the Outpost's Mirror.",
            "inputSchema": {"type": "object", "properties": {}},
        }));
    }
    if granted.contains("sync") {
        tools.push(json!({
            "name": "sync",
            "description": "Fetch upstream commits from the Forge into the Outpost's Mirror and import them into `refs/forge/`.",
            "inputSchema": {"type": "object", "properties": {}},
        }));
    }
}

async fn rpc<S: OutpostStore + 'static>(
    State(shared): State<Shared<S>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let bearer = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let Some(grant) = bearer.and_then(|bearer| shared.tokens.grant(bearer)) else {
        return (
            StatusCode::UNAUTHORIZED,
            "a bearer minted for this Agent is needed",
        )
            .into_response();
    };
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return failure(&Value::Null, -32700, "not JSON");
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    match request.get("method").and_then(Value::as_str) {
        Some("initialize") => reply(
            &id,
            json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-11-25"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "jidoka-outpost", "version": env!("CARGO_PKG_VERSION")},
            }),
        ),
        Some("ping") => reply(&id, json!({})),
        Some(method) if method.starts_with("notifications/") => {
            StatusCode::ACCEPTED.into_response()
        }
        Some("tools/list") => reply(&id, json!({"tools": tool_list(&grant.tools)})),
        Some("tools/call") => call(&shared, &grant, &id, &params).await,
        Some(other) => failure(&id, -32601, &format!("no method {other}")),
        None => failure(&id, -32600, "no method"),
    }
}

/// The longest outcome an Agent may name: an Event travels in a message of bounded size, and one Agent must not be able to fill it.
const MAX_OUTCOME: usize = 256;

/// The longest question an Agent may ask, for the same reason.
const MAX_QUESTION: usize = 4096;

async fn call<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    grant: &Grant,
    id: &Value,
    params: &Value,
) -> Response {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !grant.tools.contains(name) {
        let granted: Vec<&str> = grant.tools.iter().map(String::as_str).collect();
        return failure(
            id,
            -32602,
            &format!(
                "this Agent has no tool {name}; granted tools: {}",
                granted.join(", ")
            ),
        );
    }
    if name == "inbox" {
        return read_inbox(shared, grant, id, params).await;
    }
    if matches!(name, "push" | "sync") {
        return git_tool(shared, grant, id, name).await;
    }
    if matches!(
        name,
        "requests" | "answer" | "decide" | "escalate" | "notice"
    ) {
        return coordinate(shared, grant, id, params, name).await;
    }
    let (kind, field, longest, said) = match name {
        "done" => ("agent_done", "outcome", MAX_OUTCOME, "outcome"),
        "ask" => ("agent_asked", "question", MAX_QUESTION, "question"),
        other => return failure(id, -32602, &format!("this Agent has no tool {other}")),
    };
    let Some(text) = params
        .get("arguments")
        .and_then(|arguments| arguments.get(field))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
    else {
        return failure(
            id,
            -32602,
            &format!("{said} is required, as text with no NUL"),
        );
    };
    if text.len() > longest {
        return failure(id, -32602, &format!("{said} is at most {longest} bytes"));
    }
    let body = match build_event_body(name, grant, field, text, params.get("arguments")) {
        Ok(body) => body,
        Err(err) => return failure(id, -32602, &err),
    };
    let mut encoded = body.to_string();
    if name == "done" {
        if let Err(message) = check_done_size(encoded.len()) {
            return failure(id, -32602, &message);
        }
        let claimed = body.get("head_sha").and_then(Value::as_str);
        match check_done_head(shared, grant, claimed).await {
            Ok(Some(pushed)) => {
                let field = format!(",\"pushed_head_sha\":{}}}", Value::String(pushed));
                if let Err(message) = check_done_size(encoded.len() - 1 + field.len()) {
                    return failure(id, -32602, &message);
                }
                encoded.replace_range(encoded.len() - 1.., &field);
            }
            Ok(None) => {}
            Err(message) => {
                return reply(
                    id,
                    json!({"content": [{"type": "text", "text": message}], "isError": true}),
                );
            }
        }
    }
    let store = Arc::clone(&shared.store);
    let recorded =
        tokio::task::spawn_blocking(move || store.record_event(kind, &encoded, clock::now_ms()))
            .await;
    match recorded {
        Ok(Ok(seq)) => reply(
            id,
            json!({"content": [{"type": "text", "text": format!("recorded as Event {seq}")}], "isError": false}),
        ),
        _ => reply(
            id,
            json!({"content": [{"type": "text", "text": "not recorded"}], "isError": true}),
        ),
    }
}

async fn check_done_head<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    grant: &Grant,
    claimed: Option<&str>,
) -> Result<Option<String>, String> {
    if grant.read_only {
        if let Some(claimed) = claimed {
            verify_review_head(grant, claimed).await?;
        }
        return Ok(None);
    }
    if !grant.tools.contains("push") {
        return Ok(None);
    }
    let git = shared
        .git
        .as_ref()
        .ok_or("done refused: this Outpost has no Mirror configured")?;
    let Some(binding) = git.binding(&grant.worker) else {
        return Err(binding_refusal(shared, &grant.worker, "push").await);
    };
    let pushed = run_push(shared, grant, git, binding).await?;
    if let Some(claimed) = claimed
        && claimed != pushed
    {
        return Err(format!(
            "done refused: the named commit {claimed} does not match the pushed commit {pushed}"
        ));
    }
    Ok(Some(pushed))
}

async fn verify_review_head(grant: &Grant, claimed: &str) -> Result<(), String> {
    let worktree = grant
        .checkout
        .clone()
        .ok_or("done refused: this Agent has no Worktree commit to verify")?;
    let head = tokio::task::spawn_blocking(move || worktree.head())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("done refused: {error}"))?;
    if claimed != head {
        return Err(format!(
            "done refused: the named commit {claimed} does not match your Worktree commit {head}"
        ));
    }
    Ok(())
}

async fn record_forge_host_verified<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    worker: &WorkerId,
) {
    let store = Arc::clone(&shared.store);
    let body = json!({"worker": worker.0}).to_string();
    drop(
        tokio::task::spawn_blocking(move || {
            store.record_event("forge_host_key_verified", &body, clock::now_ms())
        })
        .await,
    );
}

async fn record_git_refusal<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    worker: &WorkerId,
    project: &str,
    tool: &str,
    error: &MirrorError,
) {
    let (kind, body) = match error {
        MirrorError::HostKeyMismatch(reason) => (
            "forge_host_key_mismatch",
            json!({"worker": worker.0, "project": project, "reason": reason}).to_string(),
        ),
        other => (
            if tool == "sync" {
                "sync_refused"
            } else {
                "push_refused"
            },
            json!({"worker": worker.0, "project": project, "reason": other.to_string()})
                .to_string(),
        ),
    };
    let store = Arc::clone(&shared.store);
    drop(
        tokio::task::spawn_blocking(move || store.record_event(kind, &body, clock::now_ms())).await,
    );
}

fn build_event_body(
    name: &str,
    grant: &Grant,
    field: &str,
    text: &str,
    arguments: Option<&Value>,
) -> Result<Value, String> {
    if grant.read_only && name == "ask" {
        let tainted = format!("[tainted: derived from untrusted Forge text]\n{text}");
        return Ok(json!({"worker": grant.worker.0, field: tainted}));
    }
    if name != "done" {
        return Ok(json!({"worker": grant.worker.0, field: text}));
    }
    validate_done_extras(arguments)?;
    let mut obj = serde_json::Map::new();
    obj.insert("worker".to_owned(), json!(grant.worker.0));
    obj.insert(field.to_owned(), json!(text));
    if let Some(args) = arguments.and_then(Value::as_object) {
        for key in ["head_sha", "base_head"] {
            if let Some(val) = args.get(key).and_then(Value::as_str) {
                obj.insert(key.to_owned(), json!(val.trim()));
            }
        }
        for (arg_key, wire_key) in [
            ("findings", "findings_json"),
            ("answers", "answers_json"),
            ("post_merge_actions", "post_merge_actions_json"),
            ("evidence", "evidence_json"),
        ] {
            if let Some(val) = args.get(arg_key) {
                obj.insert(wire_key.to_owned(), Value::String(val.to_string()));
            }
        }
    }
    Ok(Value::Object(obj))
}

const MAX_DONE_BODY: usize = 32 * 1024;

fn check_done_size(size: usize) -> Result<(), String> {
    if size > MAX_DONE_BODY {
        return Err(format!(
            "done payload exceeds {MAX_DONE_BODY}-byte limit ({size} bytes)"
        ));
    }
    Ok(())
}

fn validate_done_extras(arguments: Option<&Value>) -> Result<(), String> {
    let Some(args) = arguments.and_then(Value::as_object) else {
        return Ok(());
    };
    if let Some(findings) = args.get("findings") {
        validate_findings_arg(findings)?;
    }
    if let Some(answers) = args.get("answers") {
        validate_answers_arg(answers)?;
    }
    for key in ["head_sha", "base_head"] {
        if let Some(val) = args.get(key) {
            validate_sha_arg(key, val)?;
        }
    }
    if let Some(actions) = args.get("post_merge_actions") {
        validate_post_merge_arg(actions)?;
    }
    if let Some(evidence) = args.get("evidence") {
        validate_evidence_arg(evidence)?;
    }
    Ok(())
}

const MAX_EVIDENCE_IDS: usize = 32;

fn validate_evidence_arg(evidence: &Value) -> Result<(), String> {
    let arr = evidence.as_array().ok_or_else(|| {
        "evidence must be a JSON array of 0..=32 ASCII wrq job id strings matching [A-Za-z0-9._-]+"
            .to_owned()
    })?;
    if arr.len() > MAX_EVIDENCE_IDS {
        return Err(format!("evidence exceeds {MAX_EVIDENCE_IDS} job ids"));
    }
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            "evidence entries must be ASCII wrq job id strings matching [A-Za-z0-9._-]+".to_owned()
        })?;
        if s.is_empty()
            || s.len() > 128
            || s == "."
            || s == ".."
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(
                "evidence entries must be non-empty ASCII wrq job ids (1..=128 chars, [A-Za-z0-9._-]+, not '.' or '..')"
                    .to_owned(),
            );
        }
    }
    Ok(())
}

fn validate_sha_arg(name: &str, value: &Value) -> Result<(), String> {
    let Some(s) = value.as_str() else {
        return Err(format!("{name} must be a hex commit SHA string"));
    };
    let trimmed = s.trim();
    if !(7..=64).contains(&trimmed.len()) || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "{name} must be 7..=64 ASCII hex characters (git commit SHA)"
        ));
    }
    Ok(())
}

fn validate_findings_arg(findings: &Value) -> Result<(), String> {
    use jidoka_domain::finding::{FindingReport, Severity};
    let arr = findings.as_array().ok_or_else(|| {
        r#"findings must be an array of {"categories": ["<non-empty>"], "severity": "major"|"minor"|"nit", "location": "<file:line>", "problem": "<text>", "fix": "<text>"}"#.to_owned()
    })?;
    for item in arr {
        let raw_cats = item
            .get("categories")
            .and_then(Value::as_array)
            .ok_or_else(|| "finding categories must be an array of strings".to_owned())?;
        let mut categories = Vec::with_capacity(raw_cats.len());
        for cat in raw_cats {
            let s = cat
                .as_str()
                .ok_or_else(|| "finding categories must contain only strings".to_owned())?;
            categories.push(s.to_owned());
        }
        let severity = item
            .get("severity")
            .and_then(Value::as_str)
            .and_then(Severity::from_name)
            .ok_or_else(|| "finding severity must be major, minor, or nit".to_owned())?;
        let report = FindingReport {
            categories,
            severity,
            location: item
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            problem: item
                .get("problem")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            fix: item
                .get("fix")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        report.validate().map_err(str::to_owned)?;
    }
    Ok(())
}

fn validate_answers_arg(answers: &Value) -> Result<(), String> {
    use jidoka_domain::finding::FindingAnswer;
    let obj = answers.as_object().ok_or_else(|| {
        r#"answers must be an object keyed by numeric Finding id: {"<id>": "still_present"|"fixed"|"withdrawn"|{"disputed":"<reason>"}|{"out_of_scope":"<reason>"}}"#.to_owned()
    })?;
    for (id_str, val) in obj {
        if id_str.parse::<u64>().is_err() {
            return Err("answers keys must be numeric Finding ids".to_owned());
        }
        let parsed = match val {
            Value::String(s) if s == "still_present" => FindingAnswer::StillPresent,
            Value::String(s) if s == "fixed" => FindingAnswer::Fixed,
            Value::String(s) if s == "withdrawn" => FindingAnswer::Withdrawn,
            Value::Object(map) if map.len() == 1 => {
                if let Some(reason) = map.get("disputed").and_then(Value::as_str) {
                    FindingAnswer::Disputed {
                        reason: reason.to_owned(),
                    }
                } else if let Some(reason) = map.get("out_of_scope").and_then(Value::as_str) {
                    FindingAnswer::OutOfScope {
                        reason: reason.to_owned(),
                    }
                } else {
                    return Err(
                        "answer must be still_present, fixed, withdrawn, {disputed}, or {out_of_scope}"
                            .to_owned(),
                    );
                }
            }
            _ => {
                return Err(
                    "answer must be still_present, fixed, withdrawn, {disputed}, or {out_of_scope}"
                        .to_owned(),
                );
            }
        };
        parsed.validate().map_err(str::to_owned)?;
    }
    Ok(())
}

fn validate_post_merge_arg(actions: &Value) -> Result<(), String> {
    use jidoka_domain::finding::PostMergeAction;
    let arr = actions.as_array().ok_or_else(|| {
        r#"post_merge_actions must be an array of {"action": "<non-empty>", "why_only_human": "<non-empty>"}"#.to_owned()
    })?;
    for item in arr {
        let action = PostMergeAction {
            action: item
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            why_only_human: item
                .get("why_only_human")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        action.validate().map_err(str::to_owned)?;
    }
    Ok(())
}

fn missing_binding() -> MirrorError {
    MirrorError::Git("no active Worktree binding for this Worker".to_owned())
}

async fn binding_refusal<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    worker: &WorkerId,
    tool: &str,
) -> String {
    let refusal = missing_binding();
    record_git_refusal(shared, worker, "", tool, &refusal).await;
    refusal.to_string()
}

async fn run_push<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    grant: &Grant,
    git: &Arc<WorkerGit>,
    binding: WorkerBinding,
) -> Result<String, String> {
    let git = Arc::clone(git);
    let project = binding.project.clone();
    let worker = grant.worker.clone();
    let checkout = grant.checkout.clone();
    let result = match git.authorize_route(&project).await {
        Ok(()) => tokio::task::spawn_blocking(move || {
            git.with_checkout(&worker, &binding, checkout.as_deref(), |route, git_dir| {
                git.mirrors.push_from(
                    &binding.project,
                    route,
                    &worker,
                    &binding.worktree,
                    &binding.branch,
                    git_dir,
                )
            })
        })
        .await
        .map_err(|e| format!("push did not finish: {e}"))?,
        Err(error) => Err(error),
    };
    match result {
        Ok((head, ssh)) => {
            if ssh {
                record_forge_host_verified(shared, &grant.worker).await;
            }
            Ok(head)
        }
        Err(error) => {
            record_git_refusal(shared, &grant.worker, &project, "push", &error).await;
            Err(error.to_string())
        }
    }
}

async fn git_tool<S: OutpostStore + 'static>(
    shared: &Shared<S>,
    grant: &Grant,
    id: &Value,
    name: &str,
) -> Response {
    let Some(git) = &shared.git else {
        return reply(
            id,
            json!({"content": [{"type": "text", "text": "this Outpost has no Mirror configured"}], "isError": true}),
        );
    };
    let Some(binding) = git.binding(&grant.worker) else {
        let message = binding_refusal(shared, &grant.worker, name).await;
        return reply(
            id,
            json!({"content": [{"type": "text", "text": message}], "isError": true}),
        );
    };
    if name == "push" {
        return match run_push(shared, grant, git, binding).await {
            Ok(head) => reply(
                id,
                json!({"content": [{"type": "text", "text": format!("pushed {head}")}], "isError": false}),
            ),
            Err(message) => reply(
                id,
                json!({"content": [{"type": "text", "text": message}], "isError": true}),
            ),
        };
    }
    let git = Arc::clone(git);
    let project = binding.project.clone();
    let worker = grant.worker.clone();
    let checkout = grant.checkout.clone();
    let result = match git.authorize_route(&project).await {
        Ok(()) => {
            tokio::task::spawn_blocking(move || {
                git.with_checkout(&worker, &binding, checkout.as_deref(), |route, git_dir| {
                    git.mirrors.sync_from(
                        &binding.project,
                        route,
                        &worker,
                        &binding.worktree,
                        &binding.branch,
                        git_dir,
                    )
                })
            })
            .await
        }
        Err(error) => Ok(Err(error)),
    };
    match result {
        Ok(Ok((count, ssh))) => {
            if ssh {
                record_forge_host_verified(shared, &grant.worker).await;
            }
            reply(
                id,
                json!({"content": [{"type": "text", "text": format!("synced {count} ref(s) into refs/forge/")}], "isError": false}),
            )
        }
        Ok(Err(error)) => {
            record_git_refusal(shared, &grant.worker, &project, "sync", &error).await;
            reply(
                id,
                json!({"content": [{"type": "text", "text": error.to_string()}], "isError": true}),
            )
        }
        Err(error) => reply(
            id,
            json!({"content": [{"type": "text", "text": format!("sync did not finish: {error}")}], "isError": true}),
        ),
    }
}

/// The tool `inbox`: the Replies after the number the Agent names, as JSON text.
async fn read_inbox<S>(shared: &Shared<S>, grant: &Grant, id: &Value, params: &Value) -> Response {
    let after = match params
        .get("arguments")
        .and_then(|arguments| arguments.get("after"))
    {
        None | Some(Value::Null) => 0,
        Some(value) => match value.as_u64().filter(|after| i64::try_from(*after).is_ok()) {
            Some(after) => after,
            None => return failure(id, -32602, "after is a number, 0 or more"),
        },
    };
    match shared.replies.read(&grant.worker, after).await {
        Ok(Read { replies, next }) => {
            let replies: Vec<Value> = replies
                .into_iter()
                .map(|(number, body)| json!({"id": number, "body": body}))
                .collect();
            reply(
                id,
                json!({"content": [{"type": "text", "text": json!({"replies": replies, "next": next}).to_string()}], "isError": false}),
            )
        }
        Err(why) => {
            tracing::warn!(worker = %grant.worker.0, %why, "the Replies of an Agent could not be read");
            reply(
                id,
                json!({"content": [{"type": "text", "text": "the answers could not be read now; ask again later"}], "isError": true}),
            )
        }
    }
}

/// A call of a Coordinator's tool, its arguments checked.
enum Call {
    Requests(u64),
    Answer(u64, String),
    Decide(u64, bool),
    Escalate(u64, String),
    Notice(String),
}

/// The arguments of a Coordinator's tool as the call it makes, or what is wrong with them.
fn parse(name: &str, arguments: &Value) -> Result<Call, &'static str> {
    let number = |field: &str| {
        arguments
            .get(field)
            .and_then(Value::as_u64)
            .filter(|number| i64::try_from(*number).is_ok())
    };
    let text = |field: &str| {
        arguments
            .get(field)
            .and_then(Value::as_str)
            .filter(|text| {
                !text.trim().is_empty() && text.len() <= MAX_QUESTION && !text.contains('\0')
            })
            .map(str::to_owned)
    };
    match name {
        "requests" => match arguments.get("after") {
            None | Some(Value::Null) => Ok(Call::Requests(0)),
            Some(_) => number("after")
                .map(Call::Requests)
                .ok_or("after is a number, 0 or more"),
        },
        "answer" => number("request")
            .zip(text("answer"))
            .map(|(request, body)| Call::Answer(request, body))
            .ok_or("request is a number, and answer is text with no NUL"),
        "decide" => number("request")
            .zip(arguments.get("run").and_then(Value::as_bool))
            .map(|(request, run)| Call::Decide(request, run))
            .ok_or("request is a number, and run is true or false"),
        "escalate" => {
            let structured_keys = [
                "requirement",
                "tradeoff",
                "smallest_alternative",
                "consequences",
                "recommendation",
            ];
            let has_any_structured = arguments
                .as_object()
                .is_some_and(|obj| structured_keys.iter().any(|k| obj.contains_key(*k)));
            let body = if has_any_structured {
                let (Some(req), Some(tr), Some(alt), Some(cons), Some(rec)) = (
                    text("requirement"),
                    text("tradeoff"),
                    text("smallest_alternative"),
                    text("consequences"),
                    text("recommendation"),
                ) else {
                    return Err(
                        "structured escalate requires all 5 non-empty fields: requirement, tradeoff, smallest_alternative, consequences, recommendation",
                    );
                };
                let formatted = format!(
                    "1. Original requirement: {req}\n2. Proposed expansion or tradeoff: {tr}\n3. Smallest compliant alternative: {alt}\n4. Consequences (accept vs. decline): {cons}\n5. Recommendation: {rec}"
                );
                if formatted.len() > MAX_QUESTION {
                    return Err("structured escalate exceeds maximum length");
                }
                Some(formatted)
            } else {
                text("reason")
            };
            number("request")
                .zip(body)
                .map(|(request, body)| Call::Escalate(request, body))
                .ok_or("request is a number, and either the 5 structured escalation fields or reason is required with no NUL")
        }
        _ => text("text")
            .map(Call::Notice)
            .ok_or("text is required, as text with no NUL"),
    }
}

/// The tools of the Coordinator: they go to the Factory over the link, which says whether the Worker is the Coordinator and the request is its own.
async fn coordinate<S>(
    shared: &Shared<S>,
    grant: &Grant,
    id: &Value,
    params: &Value,
    name: &str,
) -> Response {
    let call = match parse(name, params.get("arguments").unwrap_or(&Value::Null)) {
        Ok(call) => call,
        Err(wrong) => return failure(id, -32602, wrong),
    };
    let worker = &grant.worker;
    let replies = &shared.replies;
    let told = match &call {
        Call::Requests(after) => replies.requests(worker, *after).await,
        Call::Answer(request, body) => replies.answer(worker, *request, body).await,
        Call::Decide(request, run) => replies.decide(worker, *request, *run).await,
        Call::Escalate(request, body) => replies.escalate(worker, *request, body).await,
        Call::Notice(body) => replies.notice(worker, body).await,
    };
    match told {
        Ok(value) => reply(
            id,
            json!({"content": [{"type": "text", "text": value.to_string()}], "isError": false}),
        ),
        Err(Trouble::Refused) => reply(
            id,
            json!({"content": [{"type": "text", "text": "the Factory refused it: you are not this Project's Coordinator, or the request is not yours to answer, or it was answered or passed on already"}], "isError": true}),
        ),
        Err(Trouble::Down(why)) => {
            tracing::warn!(worker = %worker.0, tool = name, %why, "a Coordinator's call could not be made");
            reply(
                id,
                json!({"content": [{"type": "text", "text": "it could not be done now; try again later"}], "isError": true}),
            )
        }
    }
}

/// How many Replies one read asks for: an Agent reads on from the last it got.
const REPLIES_AT_A_TIME: u32 = 20;

/// The Replies of the Factory, read over the Outpost's link.
pub struct OverLink<A>(pub A);

impl<A: jidoka_protocol::client::jidoka_link::Api + Send + Sync> Replies for OverLink<A> {
    fn read<'a>(&'a self, worker: &'a WorkerId, after: u64) -> ReadFuture<'a> {
        Box::pin(async move {
            let page = self
                .0
                .read_replies(
                    jidoka_protocol::client::jidoka_link::read_replies::Request {
                        id: worker.0.clone(),
                        after: Some(after.to_string()),
                        limit: Some(REPLIES_AT_A_TIME.to_string()),
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            let number = |value: i64| u64::try_from(value).map_err(|error| error.to_string());
            let replies = page
                .replies
                .into_iter()
                .map(|reply| Ok((number(reply.id.0)?, reply.body)))
                .collect::<Result<Vec<_>, String>>()?;
            Ok(Read {
                replies,
                next: number(page.next.0)?,
            })
        })
    }

    fn requests<'a>(&'a self, worker: &'a WorkerId, after: u64) -> Told<'a> {
        Box::pin(async move {
            let page = self
                .0
                .read_requests(
                    jidoka_protocol::client::jidoka_link::read_requests::Request {
                        id: worker.0.clone(),
                        after: Some(after.to_string()),
                        limit: Some(REPLIES_AT_A_TIME.to_string()),
                    },
                )
                .await
                .map_err(trouble)?;
            let requests: Vec<Value> = page
                .requests
                .into_iter()
                .map(|request| json!({"id": request.id.0, "from": request.from, "body": request.body}))
                .collect();
            Ok(json!({"requests": requests, "next": page.next.0}))
        })
    }

    fn answer<'a>(&'a self, worker: &'a WorkerId, request: u64, body: &'a str) -> Told<'a> {
        Box::pin(async move {
            let said = self
                .0
                .answer_request(
                    jidoka_protocol::client::jidoka_link::answer_request::Request {
                        id: worker.0.clone(),
                        message: request.to_string(),
                        body: jidoka_protocol::types::CoordinatorSays {
                            body: body.to_owned(),
                        },
                    },
                )
                .await
                .map_err(trouble)?;
            Ok(json!({"answered": request, "delivered": said.delivered.map(|id| id.0)}))
        })
    }

    fn decide<'a>(&'a self, worker: &'a WorkerId, request: u64, run: bool) -> Told<'a> {
        Box::pin(async move {
            let said = self
                .0
                .decide_step(jidoka_protocol::client::jidoka_link::decide_step::Request {
                    id: worker.0.clone(),
                    message: request.to_string(),
                    body: jidoka_protocol::types::CoordinatorDecides { run },
                })
                .await
                .map_err(trouble)?;
            Ok(
                json!({"decided": request, "run": run, "closed": said.closed.iter().map(|id| id.0).collect::<Vec<_>>()}),
            )
        })
    }

    fn escalate<'a>(&'a self, worker: &'a WorkerId, request: u64, body: &'a str) -> Told<'a> {
        Box::pin(async move {
            let made = self
                .0
                .escalate_request(
                    jidoka_protocol::client::jidoka_link::escalate_request::Request {
                        id: worker.0.clone(),
                        message: request.to_string(),
                        body: jidoka_protocol::types::CoordinatorSays {
                            body: body.to_owned(),
                        },
                    },
                )
                .await
                .map_err(trouble)?;
            Ok(json!({"escalated": request, "escalation": made.id.0}))
        })
    }

    fn notice<'a>(&'a self, worker: &'a WorkerId, body: &'a str) -> Told<'a> {
        Box::pin(async move {
            let made = self
                .0
                .send_notice(jidoka_protocol::client::jidoka_link::send_notice::Request {
                    id: worker.0.clone(),
                    body: jidoka_protocol::types::CoordinatorSays {
                        body: body.to_owned(),
                    },
                })
                .await
                .map_err(trouble)?;
            Ok(json!({"notice": made.id.0}))
        })
    }
}

/// What a link failure is to the Coordinator: a refusal that is the Factory's answer, or the link not working.
fn trouble<R: std::fmt::Debug>(error: jidoka_protocol::client::Error<R>) -> Trouble {
    match error {
        jidoka_protocol::client::Error::Refused(_) => Trouble::Refused,
        other => Trouble::Down(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Checkout, MirrorRoute, Mirrors, WorkerGit, Worktrees, registered_route};
    use jidoka_auth::{Account, ProjectId};
    use jidoka_factory_cli::service::Service;
    use jidoka_factory_store::{ForgeSsh, People as _, ProjectRow, Registry as _};
    use jidoka_factory_store_sqlite::Sqlite;
    use jidoka_protocol::irpc::jidoka_link::{Remote, spawn};
    use std::sync::Arc;

    #[test]
    fn a_review_checkout_supplies_no_managed_git_directory() {
        let review = Checkout::Review(Worktrees::new("git"), "review".into());
        assert_eq!(review.git_dir().expect("review checkout"), None);
    }

    #[tokio::test]
    async fn a_factory_refusal_blocks_the_previously_confirmed_route() {
        let root = crate::agent_files::tests::Scratch::new().unwrap();
        let store = Arc::new(Sqlite::memory().expect("Factory store"));
        let link = Remote(spawn(Arc::new(Service::new(store, "o1".to_owned()))));
        let git =
            Arc::new(WorkerGit::new(Arc::new(Mirrors::new("git", &root.0))).with_factory(link));
        let route = MirrorRoute {
            ssh_url: "ssh://git@forge.example/o/p.git".to_owned(),
            known_hosts: "forge.example ssh-ed25519 fixture\n".to_owned(),
        };
        git.confirm_route("p", &route).expect("install pins");
        assert!(git.route_is_current("p", &route));
        let error = git.authorize_route("p").await.expect_err("no write Access");
        assert!(
            error
                .to_string()
                .contains("Project p has no confirmed Forge SSH route"),
            "{error}"
        );
        assert!(!git.route_is_current("p", &route));
    }

    #[tokio::test]
    async fn offering_a_key_cannot_authorize_a_changed_or_withdrawn_route() {
        const KEY: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC";
        const HOST_KEY: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";
        let store = Arc::new(Sqlite::memory().expect("Factory store"));
        let project = ProjectRow {
            id: "p".to_owned(),
            forge: "forgejo".to_owned(),
            url: "https://forge.example".to_owned(),
            repo: "o/p".to_owned(),
            close_on_completion: true,
            token_last_four: String::new(),
        };
        let route = ForgeSsh {
            url: "ssh://git@forge.example/o/p.git".to_owned(),
            host_keys: vec![HOST_KEY.to_owned()],
        };
        store
            .set_project_with_ssh(&project, None, Some(&route))
            .expect("set new route");
        let admins = vec![("github.com".to_owned(), "alice".to_owned())];
        store
            .change_directory(&admins, 1, "register", &mut |directory| {
                let user = directory.forge_sign_in(
                    &Account {
                        forge: "github.com".to_owned(),
                        id: "1".to_owned(),
                        username: "alice".to_owned(),
                    },
                    1,
                )?;
                directory.adopt(user, &ProjectId("p".to_owned()))?;
                directory.register_outpost(user, "o1")
            })
            .expect("register Outpost");
        let service = Service::new(store, "o1".to_owned()).with_admins(Arc::new(admins));
        let link = Remote(spawn(Arc::new(service)));
        let old = MirrorRoute {
            ssh_url: "ssh://git@old.example/o/p.git".to_owned(),
            known_hosts: "old.example ssh-ed25519 fixture\n".to_owned(),
        };
        for (project, key, reason) in [
            ("p", KEY, "changed during key preparation"),
            ("withdrawn", KEY, "was withdrawn"),
            ("p", "invalid", "OpenSSH Ed25519 public key"),
        ] {
            let error = registered_route(&link, project, old.clone(), key.to_owned())
                .await
                .expect_err("must not install old route");
            assert!(error.to_string().contains(reason), "{error}");
        }
    }
}
