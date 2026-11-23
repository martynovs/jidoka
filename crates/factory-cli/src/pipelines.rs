//! The Pipelines of an issue, by the layers of the configuration ([work](../../../docs/work.md#configuration-and-briefs)): from the lowest
//! layer, the default in the code, the global default in the database, the Project's file in its repository (`.jidoka/pipelines.toml`) and
//! the Project's override in the database. A Pipeline is taken whole from the highest layer that has one of its name and that is one.
//! A Project's file is TOML, a table by Pipeline name, each a list of `[[<name>.steps]]` with a `name`, a `role`, whether it is `optional`, its
//! `routes` from an outcome to the Step it goes on to, and the outcomes it `ends` the Pipeline with. The JSON of [`parse`] and [`body`] is the
//! form in which a Pipeline crosses to what only machines read: the UI API and the Course's own copy.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::pipeline::{Next, Outcome, Pipeline, Step, StepName};
use jidoka_factory_store::{Error, GLOBAL, Store, project_scope};
use serde_json::{Map, Value, json};

use crate::layers::{Files, LayerError, project_of, read_file};

/// Where a Project's repository says which Pipelines it has: a table by name, each a Pipeline as above.
pub const PIPELINES_FILE: &str = ".jidoka/pipelines.toml";

/// The most Steps a Pipeline of a layer has: more is no Pipeline, so that what a repository holds cannot be made to cost what it likes.
pub const MAX_STEPS: usize = 200;

/// The Pipelines of the code.
#[must_use]
pub fn built_in() -> BTreeMap<String, Pipeline> {
    BTreeMap::from([("dev".to_owned(), jidoka_domain::pipeline::dev())])
}

/// A Pipeline from the JSON a layer holds.
///
/// # Errors
/// What is wrong with the text, or with the Pipeline it describes.
pub fn parse(text: &str) -> Result<Pipeline, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| format!("not JSON: {error}"))?;
    from_value(&value)
}

fn from_value(value: &Value) -> Result<Pipeline, String> {
    let steps = value
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("a Pipeline has a list of steps")?;
    if steps.len() > MAX_STEPS {
        return Err(format!("a Pipeline has at most {MAX_STEPS} steps"));
    }
    let steps = steps.iter().map(step_of).collect::<Result<Vec<_>, _>>()?;
    Pipeline::new(steps).map_err(|invalid| format!("not a Pipeline: {invalid:?}"))
}

fn step_of(value: &Value) -> Result<Step, String> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("a step has a {key}"))
    };
    let routes = value
        .get("routes")
        .and_then(Value::as_object)
        .ok_or("a step has routes")?
        .iter()
        .map(|(outcome, next)| match next {
            Value::Null => Ok((Outcome(outcome.clone()), Next::End)),
            Value::String(step) => {
                Ok((Outcome(outcome.clone()), Next::Step(StepName(step.clone()))))
            }
            other => Err(format!("a route is a step or null, not {other}")),
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    Ok(Step {
        name: StepName(text("name")?),
        role: text("role")?,
        optional: value
            .get("optional")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        routes,
    })
}

/// A Pipeline as a layer holds it, which [`parse`] reads back.
#[must_use]
pub fn body(pipeline: &Pipeline) -> String {
    let steps: Vec<Value> = pipeline
        .steps()
        .map(|step| {
            let routes: Map<String, Value> = step
                .routes
                .iter()
                .map(|(outcome, next)| {
                    let to = match next {
                        Next::End => Value::Null,
                        Next::Step(target) => Value::String(target.0.clone()),
                    };
                    (outcome.0.clone(), to)
                })
                .collect();
            json!({"name": step.name.0, "role": step.role, "optional": step.optional, "routes": routes})
        })
        .collect();
    json!({"steps": steps}).to_string()
}

/// A Pipeline from the table of a repository's file.
fn from_table(table: &toml::Table) -> Result<Pipeline, String> {
    let steps = table
        .get("steps")
        .and_then(toml::Value::as_array)
        .ok_or("a Pipeline has a list of steps")?;
    if steps.len() > MAX_STEPS {
        return Err(format!("a Pipeline has at most {MAX_STEPS} steps"));
    }
    let steps = steps.iter().map(toml_step).collect::<Result<Vec<_>, _>>()?;
    Pipeline::new(steps).map_err(|invalid| format!("not a Pipeline: {invalid:?}"))
}

/// A Step as a repository's file says it: its `name` and `role`, whether it is `optional`, the `routes` from an outcome to a Step, and the
/// outcomes it `ends` the Pipeline with.
fn toml_step(value: &toml::Value) -> Result<Step, String> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("a step has a {key}"))
    };
    let mut routes = BTreeMap::new();
    if let Some(table) = value.get("routes") {
        for (outcome, next) in table.as_table().ok_or("the routes of a step are a table")? {
            let step = next
                .as_str()
                .ok_or_else(|| format!("a route is the name of a step, not {next}"))?;
            routes.insert(
                Outcome(outcome.clone()),
                Next::Step(StepName(step.to_owned())),
            );
        }
    }
    if let Some(ends) = value.get("ends") {
        for outcome in ends.as_array().ok_or("the ends of a step are a list")? {
            let outcome = outcome
                .as_str()
                .ok_or_else(|| format!("an end is the name of an outcome, not {outcome}"))?;
            if routes
                .insert(Outcome(outcome.to_owned()), Next::End)
                .is_some()
            {
                return Err(format!("the outcome {outcome} both goes on and ends"));
            }
        }
    }
    Ok(Step {
        name: StepName(text("name")?),
        role: text("role")?,
        optional: value
            .get("optional")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        routes,
    })
}

/// What a Project's repository says of its Pipelines: those of its file that are Pipelines, by name.
fn from_file(text: &str) -> BTreeMap<String, Pipeline> {
    let Ok(named) = toml::from_str::<toml::Table>(text) else {
        return BTreeMap::new();
    };
    named
        .into_iter()
        .filter_map(|(name, value)| {
            let pipeline = from_table(value.as_table()?).ok()?;
            Some((name, pipeline))
        })
        .collect()
}

/// The Pipelines of each layer for a Project, from the highest layer to the lowest, by name.
fn layers<S: Store>(
    store: &S,
    files: &dyn Files,
    issue: &str,
) -> Result<Vec<BTreeMap<String, Pipeline>>, LayerError> {
    let mut layers = Vec::new();
    let project = project_of(issue);
    if let Some(project) = project {
        layers.push(named(store, &project_scope(project))?);
        layers.push(
            read_file(files, project, PIPELINES_FILE)?
                .map_or_else(BTreeMap::new, |text| from_file(&text)),
        );
    }
    layers.push(named(store, GLOBAL)?);
    layers.push(built_in());
    Ok(layers)
}

/// The Pipelines a layer of the database holds, by name.
fn named<S: Store>(store: &S, scope: &str) -> Result<BTreeMap<String, Pipeline>, Error> {
    let mut found = BTreeMap::new();
    for name in store.pipeline_names(scope)? {
        // A Pipeline removed since the names were read says nothing.
        if let Some(pipeline) = store.pipeline(scope, &name)? {
            found.insert(name, pipeline);
        }
    }
    Ok(found)
}

/// The Pipeline an issue's Project has by a name, and the text a Course keeps of it ([`body`]): the highest layer's that has one of that name.
/// `None` when no layer has.
///
/// # Errors
/// [`LayerError`] when the store fails or a file of the repository could not be read.
pub fn resolve<S: Store>(
    store: &S,
    files: &dyn Files,
    issue: &str,
    name: &str,
) -> Result<Option<(Pipeline, String)>, LayerError> {
    Ok(layers(store, files, issue)?
        .into_iter()
        .find_map(|mut layer| layer.remove(name))
        .map(|pipeline| {
            let text = body(&pipeline);
            (pipeline, text)
        }))
}

/// The names of the Pipelines an issue's Project has, whatever layer they are in.
///
/// # Errors
/// [`LayerError`] when the store fails or a file of the repository could not be read.
pub fn names<S: Store>(
    store: &S,
    files: &dyn Files,
    issue: &str,
) -> Result<Vec<String>, LayerError> {
    let all: BTreeSet<String> = layers(store, files, issue)?
        .into_iter()
        .flat_map(BTreeMap::into_keys)
        .collect();
    Ok(all.into_iter().collect())
}
