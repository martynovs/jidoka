//! The Pipelines of an issue, by the layers of the configuration ([work](../../../docs/work.md#configuration-and-briefs)): from the lowest
//! layer, the default in the code, the global default in the database, the Project's file in its repository (`.jidoka/pipelines.json`) and
//! the Project's override in the database. A Pipeline is taken whole from the highest layer that has one of its name and that is one.
//! A Pipeline as a layer writes it is JSON: `{"steps": [{"name", "role", "optional", "routes": {"<outcome>": "<step>" | null}}]}`, a
//! route to null being the end of the Pipeline.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::pipeline::{Next, Outcome, Pipeline, Step, StepName};
use jidoka_factory_store::{Error, GLOBAL, Store, project_scope};
use serde_json::{Map, Value, json};

use crate::layers::{Files, LayerError, project_of, read_file};

/// Where a Project's repository says which Pipelines it has: an object by name, each a Pipeline as above.
pub const PIPELINES_FILE: &str = ".jidoka/pipelines.json";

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

/// What a Project's repository says of its Pipelines: those of its file that are Pipelines, by name, as the file holds them.
fn from_file(text: &str) -> BTreeMap<String, String> {
    let Ok(Value::Object(named)) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    named
        .into_iter()
        .filter(|(_, value)| from_value(value).is_ok())
        .map(|(name, value)| (name, value.to_string()))
        .collect()
}

/// The Pipelines of each layer for a Project, from the highest layer to the lowest: by name, as the layer holds each.
fn layers<S: Store>(
    store: &S,
    files: &dyn Files,
    issue: &str,
) -> Result<Vec<BTreeMap<String, String>>, LayerError> {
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
    layers.push(
        built_in()
            .iter()
            .map(|(name, pipeline)| (name.clone(), body(pipeline)))
            .collect(),
    );
    Ok(layers)
}

/// The Pipelines a layer of the database holds, by name.
fn named<S: Store>(store: &S, scope: &str) -> Result<BTreeMap<String, String>, Error> {
    let mut found = BTreeMap::new();
    for name in store.pipeline_names(scope)? {
        // A Pipeline removed since the names were read is an empty text, which is not a Pipeline and says nothing.
        let text = store.pipeline(scope, &name)?.unwrap_or_default();
        found.insert(name, text);
    }
    Ok(found)
}

/// The Pipeline an issue's Project has by a name, and the text it was read from: the highest layer's that has one of that name that is a
/// Pipeline. `None` when no layer has.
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
        .filter_map(|mut layer| layer.remove(name))
        .find_map(|text| parse(&text).ok().map(|pipeline| (pipeline, text))))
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
        .flatten()
        .filter(|(_, text)| parse(text).is_ok())
        .map(|(name, _)| name)
        .collect();
    Ok(all.into_iter().collect())
}
