//! A Worker's Brief ([work](../../../docs/work.md#configuration-and-briefs)): the text its Agent starts with, built when the Outpost asks for
//! it from what the Factory holds of the issue and its Course. The fixed sections are the Factory's (the issue, where the work stands, how
//! to report it done); the section on what the Role does is the default for the Role, until a Project configures it.

use jidoka_domain::agent::{AgentKind, default_kind};
use jidoka_domain::pipeline::State;
use jidoka_factory_store::{Error, Store, WorkerId};

use crate::drive::{from_json, pipeline_named};
use crate::poll::TRIAGE;

/// What an Outpost needs to start the Agent of a Worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    /// The kind of Agent.
    pub kind: AgentKind,
    /// The Brief as text.
    pub text: String,
}

/// What a Role does, as a Brief says it until a Project configures its own.
fn role_section(role: &str) -> &'static str {
    match role {
        TRIAGE => "Read the issue and decide how the work goes: name the Pipeline it goes through.",
        "planner" => {
            "Plan the work: read the issue and the code it touches, and write a plan that a developer can follow."
        }
        "developer" => {
            "Do the work in your Worktree, following the plan: change the code, add or update tests, commit and push."
        }
        "reviewer" => {
            "Review the work: read the change against the plan and the issue, run what checks it, and approve it or ask for changes."
        }
        "merger" => {
            "Merge the approved change into the Project's main branch, and say when it is merged."
        }
        _ => "Do the work of your Role on this issue.",
    }
}

/// What reporting done means for a Worker: the outcomes it may name.
fn outcomes_section(outcomes: &[String]) -> String {
    format!(
        "When the work of this Step is done, say so with the `done` tool of the `jidoka` MCP server, with `outcome` one of: {}.",
        outcomes
            .iter()
            .map(|outcome| format!("`{outcome}`"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The Brief of a Worker; `None` when the Factory has no such Worker.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn build<S: Store>(store: &S, worker: &WorkerId) -> Result<Option<Brief>, Error> {
    let Some((key, _)) = store.worker_standing(worker)? else {
        return Ok(None);
    };
    let issue = store.issue(&key.issue)?.map_or_else(
        || key.issue.clone(),
        |issue| format!("{} (#{} of {})", issue.title, issue.number, issue.project),
    );
    let mut sections = vec![format!(
        "# Your Role: {role}\n\nYou are the {role} Worker on the issue {issue}.\n\n## What to do\n\n{what}\n",
        role = key.role,
        what = role_section(&key.role),
    )];
    let outcomes = if key.role == TRIAGE {
        vec!["dev".to_owned()]
    } else {
        outcomes_of_step(store, &key.issue, &key.role)?
    };
    if !outcomes.is_empty() {
        sections.push(format!("## Reporting\n\n{}\n", outcomes_section(&outcomes)));
    }
    Ok(Some(Brief {
        kind: default_kind(&key.role),
        text: sections.join("\n"),
    }))
}

/// The outcomes of the Step the Course of an issue stands at, when it is a Step of this Role.
fn outcomes_of_step<S: Store>(store: &S, issue: &str, role: &str) -> Result<Vec<String>, Error> {
    let Some(row) = store.course(issue)? else {
        return Ok(Vec::new());
    };
    let (Some(pipeline), Ok(course)) = (pipeline_named(&row.pipeline), from_json(&row.state))
    else {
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
