//! Factory-side `wrq` API client and Forge branch-head-tree lookup for verifying Step Evidence
//! ([ADR 0018](../../../docs/adr/0018-a-done-carries-evidence-of-the-wrq-jobs-the-project-requires.md)).

use std::time::Duration;

use jidoka_domain::evidence::WrqJobRecord;
use serde_json::Value;

/// Why the Factory could not read a `wrq` job record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrqError {
    /// `wrq` could not be reached, timed out, or returned 429/5xx.
    Unreachable(String),
    /// `wrq` answered 404 (job id does not exist).
    NotFound(String),
    /// `wrq` answered with an unexpected status or unreadable JSON body.
    Bad(String),
}

impl std::fmt::Display for WrqError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(msg) | Self::NotFound(msg) | Self::Bad(msg) => f.write_str(msg),
        }
    }
}

/// Port to the `wrq` API for verifying submitted job ids on `done`.
pub trait WrqClient: Send + Sync {
    /// Identifier of this `wrq` instance (used as the `Thing::Wrq` Failure subject name).
    fn name(&self) -> &str;

    /// Fetch the job record for `job_id`.
    ///
    /// # Errors
    /// [`WrqError`] on transport failure, 404, or unexpected response.
    fn get_job(&self, job_id: &str) -> Result<WrqJobRecord, WrqError>;
}

/// Default [`WrqClient`] used when `--wrq-url` is not configured.
#[derive(Debug, Default)]
pub struct NoWrq;

impl WrqClient for NoWrq {
    fn name(&self) -> &'static str {
        "wrq"
    }

    fn get_job(&self, _job_id: &str) -> Result<WrqJobRecord, WrqError> {
        Err(WrqError::Unreachable("wrq is not configured".to_owned()))
    }
}

/// HTTP [`WrqClient`] talking to `wrq`'s JSON API with an optional bearer token.
#[derive(Debug, Clone)]
pub struct HttpWrqClient {
    base_url: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl HttpWrqClient {
    /// Build a client for `base_url` with an optional bearer `token`.
    #[must_use]
    pub fn new(base_url: &str, token: Option<String>) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build();
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

/// Whether `job_id` is a safe, bounded `wrq` job identifier (rejecting `.`, `..`, and path chars).
#[must_use]
pub fn valid_job_id(job_id: &str) -> bool {
    !job_id.is_empty()
        && job_id.len() <= 128
        && job_id != "."
        && job_id != ".."
        && job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl WrqClient for HttpWrqClient {
    fn name(&self) -> &str {
        &self.base_url
    }

    fn get_job(&self, job_id: &str) -> Result<WrqJobRecord, WrqError> {
        if !valid_job_id(job_id) {
            return Err(WrqError::Bad(format!("invalid wrq job id {job_id:?}")));
        }
        let url = format!("{}/api/v1/jobs/{job_id}", self.base_url);
        let mut req = self.agent.get(&url);
        if let Some(tok) = &self.token {
            req = req.header("Authorization", &format!("Bearer {tok}"));
        }
        let mut resp = req
            .call()
            .map_err(|e| WrqError::Unreachable(format!("GET {url}: {e}")))?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| WrqError::Unreachable(format!("GET {url} body: {e}")))?;
        match status {
            200 => parse_job_json(job_id, &text),
            404 => Err(WrqError::NotFound(format!("wrq job {job_id} not found"))),
            429 | 500..=599 => Err(WrqError::Unreachable(format!("GET {url}: HTTP {status}"))),
            _ => Err(WrqError::Bad(format!("GET {url}: HTTP {status}"))),
        }
    }
}

fn parse_job_json(job_id: &str, text: &str) -> Result<WrqJobRecord, WrqError> {
    let val: Value =
        serde_json::from_str(text).map_err(|e| WrqError::Bad(format!("wrq JSON: {e}")))?;
    let str_field = |k: &str| val.get(k).and_then(Value::as_str).map(str::to_owned);
    let src_field = |k: &str| {
        val.pointer(&format!("/source/{k}"))
            .or_else(|| val.get(k))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let id = str_field("id").unwrap_or_else(|| job_id.to_owned());
    let name = str_field("name")
        .or_else(|| str_field("job"))
        .ok_or_else(|| WrqError::Bad(format!("wrq job {job_id} missing name")))?;
    let phase = str_field("phase")
        .or_else(|| str_field("state"))
        .ok_or_else(|| WrqError::Bad(format!("wrq job {job_id} missing phase")))?;
    let outcome = str_field("outcome").unwrap_or_default();
    let content_hash = str_field("content_hash").or_else(|| str_field("tree"));
    Ok(WrqJobRecord {
        id,
        name,
        phase,
        outcome,
        project: src_field("project"),
        issue: src_field("issue"),
        worker: src_field("worker"),
        worktree: src_field("worktree"),
        content_hash,
    })
}

/// Port for reading the git tree SHA of a Project's issue branch head on its Forge.
pub trait BranchTrees: Send + Sync {
    /// Return the git tree SHA of `branch` on `project`'s Forge (`Ok(None)` if the branch does not exist).
    ///
    /// # Errors
    /// Description when the Forge cannot be reached or returns an error.
    fn head_tree(&self, project: &str, branch: &str) -> Result<Option<String>, String>;
}

/// Default [`BranchTrees`] when no Forge lookup is wired.
#[derive(Debug, Default)]
pub struct NoBranchTrees;

impl BranchTrees for NoBranchTrees {
    fn head_tree(&self, _project: &str, _branch: &str) -> Result<Option<String>, String> {
        Err("no Forge branch tree reader configured".to_owned())
    }
}
