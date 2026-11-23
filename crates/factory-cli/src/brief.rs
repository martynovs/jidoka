//! A Worker's Brief ([work](../../../docs/work.md#configuration-and-briefs)): the text its Agent starts with, built when the Outpost asks for
//! it from what the Factory holds of the issue and its Course. The fixed sections are the Factory's (the issue, where the work stands, how
//! to report it done); the section on what the Role does is the default for the Role, until a Project configures it.

use jidoka_domain::agent::AgentKind;
use jidoka_domain::pipeline::State;
use jidoka_factory_store::{Error, Store, WorkerId};

use crate::coordinator;
use crate::drive::{from_json, pipeline_of};
use crate::layers::{Files, resolve};
use crate::pipelines;
use crate::poll::TRIAGE;

/// What an Outpost needs to start the Agent of a Worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    /// The kind of Agent.
    pub kind: AgentKind,
    /// The Brief as text.
    pub text: String,
    /// The MCP tools the Agent is granted.
    pub tools: Vec<String>,
}

/// A name between backticks; one that holds a backtick or a control character, which could end the quotation or the line, as a JSON string.
fn quoted(name: &str) -> String {
    if name.chars().any(|c| c == '`' || c.is_control()) {
        serde_json::Value::String(name.to_owned()).to_string()
    } else {
        format!("`{name}`")
    }
}

/// What reporting done means for a Worker: the outcomes it may name.
fn outcomes_section(outcomes: &[String]) -> String {
    format!(
        "When the work of this Step is done, say so with the `done` tool of the `jidoka` MCP server, with `outcome` one of: {}.",
        outcomes
            .iter()
            .map(|outcome| quoted(outcome))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The Brief of a Worker, with the Role configured by the layers; `None` when the Factory has no such Worker.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn build<S: Store>(
    store: &S,
    files: &dyn Files,
    worker: &WorkerId,
) -> Result<Option<Brief>, Error> {
    let Some((key, _)) = store.worker_standing(worker)? else {
        return Ok(None);
    };
    let resolved = resolve(store, files, &key.issue, &key.role)?;
    let tools = coordinator::tools_of(&key);
    let mut sections = vec![if let Some(project) = coordinator::project_of_key(&key) {
        let project = quoted(project);
        format!(
            "# Your Role: {role}\n\nYou are the Coordinator of the Project {project}.\n\n## What to do\n\n{what}\n\n## Your tools\n\nThe `jidoka` MCP server gives you `requests` (the Decision requests waiting for you, after the number of the last you read), `answer` (a request's number and your answer), `decide` (the number of a request that asks whether an optional Step runs, and whether it does: such a request is decided, not answered), `escalate` (a request's number and what you could not decide) and `notice` (what the people should know). Read the requests, answer or escalate each, and read again.\n",
            role = key.role,
            what = resolved.section,
        )
    } else {
        let issue = store.issue(&key.issue)?.map_or_else(
            || key.issue.clone(),
            |issue| format!("{} (#{} of {})", issue.title, issue.number, issue.project),
        );
        format!(
            "# Your Role: {role}\n\nYou are the {role} Worker on the issue {issue}.\n\n## What to do\n\n{what}\n",
            role = key.role,
            what = resolved.section,
        )
    }];
    // Triage's done begins the Course, by naming a Pipeline; a Step of this Role in a Course is done by its outcomes like any other.
    let outcomes = if key.role == TRIAGE && store.course(&key.issue)?.is_none() {
        pipelines::names(store, files, &key.issue)?
    } else {
        outcomes_of_step(store, &key.issue, &key.role)?
    };
    if !outcomes.is_empty() {
        sections.push(format!("## Reporting\n\n{}\n", outcomes_section(&outcomes)));
    }
    Ok(Some(Brief {
        kind: resolved.kind,
        text: sections.join("\n"),
        tools,
    }))
}

/// The outcomes of the Step the Course of an issue stands at, when it is a Step of this Role.
fn outcomes_of_step<S: Store>(store: &S, issue: &str, role: &str) -> Result<Vec<String>, Error> {
    let Some(row) = store.course(issue)? else {
        return Ok(Vec::new());
    };
    let (Some(pipeline), Ok(course)) = (pipeline_of(&row), from_json(&row.state)) else {
        return Ok(Vec::new());
    };
    let State::At(step) = course.state() else {
        return Ok(Vec::new());
    };
    if pipeline.role_of(step) != Some(role) {
        return Ok(Vec::new());
    }
    Ok(pipeline
        .outcomes_of(step)
        .into_iter()
        .map(str::to_owned)
        .collect())
}
