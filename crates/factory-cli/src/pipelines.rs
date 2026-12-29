//! The Pipelines of an issue, by the layers of the configuration ([work](../../../docs/work.md#configuration-and-briefs)): from the lowest
//! layer, the default in the code, the global default in the database, the Project's file in its repository (`.jidoka/pipelines.toml`) and
//! the Project's override in the database. A Pipeline is taken whole from the highest layer that has one of its name and that is one.
//! A Project's file is TOML, a table by Pipeline name, each a list of `[[<name>.steps]]` with a `name`, a `role`, and `routes` from outcomes to
//! Steps or `ends`. A Step can be `optional` or opt into `factory_merge`.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::evidence::EvidenceRequirement;
use jidoka_domain::pipeline::{MergeOutcome, Next, Outcome, Pipeline, Step, StepName};
use jidoka_factory_store::{Error, GLOBAL, Store, project_scope};

use crate::layers::{Files, LayerError, parse_table, project_of, read_file};

/// Where a Project's repository says which Pipelines it has: a table by name, each a Pipeline as above.
pub const PIPELINES_FILE: &str = ".jidoka/pipelines.toml";

/// The most Steps a Pipeline of a layer has: more is no Pipeline, so that what a repository holds cannot be made to cost what it likes.
pub const MAX_STEPS: usize = 200;

/// The Pipelines of the code.
#[must_use]
pub fn built_in() -> BTreeMap<String, Pipeline> {
    BTreeMap::from([("dev".to_owned(), jidoka_domain::pipeline::dev())])
}

/// A Pipeline from the TOML that holds one: its `[[steps]]`.
///
/// # Errors
/// What is wrong with the text, or with the Pipeline it describes.
pub fn parse(text: &str) -> Result<Pipeline, String> {
    let table =
        toml::from_str::<toml::Table>(text).map_err(|error| format!("not TOML: {error}"))?;
    from_table(&table)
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
        factory_merge: value
            .get("factory_merge")
            .map(|flag| flag.as_bool().ok_or("factory_merge must be a boolean"))
            .transpose()?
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

/// The Pipeline an issue's Project has by a name: the highest layer's that has one of that name. `None` when no layer has.
///
/// # Errors
/// [`LayerError`] when the store fails or a file of the repository could not be read.
pub fn resolve<S: Store>(
    store: &S,
    files: &dyn Files,
    issue: &str,
    name: &str,
) -> Result<Option<Pipeline>, LayerError> {
    Ok(layers(store, files, issue)?
        .into_iter()
        .find_map(|mut layer| layer.remove(name)))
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

/// Optional [`jidoka_domain::finding::FindingGate`] declared for `(pipeline, step)` in `.jidoka/pipelines.toml`.
///
/// # Errors
/// [`LayerError`] when `.jidoka/pipelines.toml` cannot be read.
pub fn step_gate(
    files: &dyn Files,
    issue: &str,
    pipeline: &str,
    step: &str,
) -> Result<Option<jidoka_domain::finding::FindingGate>, LayerError> {
    let Some(project) = project_of(issue) else {
        return Ok(None);
    };
    let Some(text) = read_file(files, project, PIPELINES_FILE)? else {
        return Ok(None);
    };
    let root = parse_table(&text, PIPELINES_FILE).map_err(LayerError::Files)?;
    let Some(steps) = root
        .get(pipeline)
        .and_then(toml::Value::as_table)
        .and_then(|t| t.get("steps"))
        .and_then(toml::Value::as_array)
    else {
        return Ok(None);
    };
    let Some(entry) = steps
        .iter()
        .find(|entry| entry.get("name").and_then(toml::Value::as_str) == Some(step))
    else {
        return Ok(None);
    };
    let Some(gate_val) = entry.get("gate") else {
        return Ok(None);
    };
    let gate_tbl = gate_val.as_table().ok_or_else(|| {
        LayerError::Files(format!(
            "{PIPELINES_FILE}: gate for step {step:?} must be a table"
        ))
    })?;
    parse_gate_table(gate_tbl).map(Some)
}

fn parse_gate_table(
    table: &toml::Table,
) -> Result<jidoka_domain::finding::FindingGate, LayerError> {
    use jidoka_domain::finding::{FindingGate, Severity};
    let mut gate = FindingGate::default();
    for (k, v) in table {
        let raw = v.as_str().ok_or_else(|| {
            LayerError::Files(format!(
                "{PIPELINES_FILE}: gate threshold for {k:?} must be a string"
            ))
        })?;
        let level = match raw {
            "none" => None,
            other => Some(Severity::from_name(other).ok_or_else(|| {
                LayerError::Files(format!(
                    "{PIPELINES_FILE}: invalid gate threshold {other:?} for {k:?} (expected major, minor, nit, or none)"
                ))
            })?),
        };
        if k == "default" {
            gate.default = level;
        } else {
            gate.categories.insert(k.clone(), level);
        }
    }
    Ok(gate)
}

/// Optional [`jidoka_domain::evidence::EvidenceRequirement`] declared for `(pipeline, step)` in `.jidoka/pipelines.toml`.
///
/// # Errors
/// [`LayerError`] when `.jidoka/pipelines.toml` cannot be read or contains malformed `evidence` config.
pub fn step_evidence(
    files: &dyn Files,
    issue: &str,
    pipeline: &str,
    step: &str,
) -> Result<Option<jidoka_domain::evidence::EvidenceRequirement>, LayerError> {
    let Some(project) = project_of(issue) else {
        return Ok(None);
    };
    let mut requirement = None;
    visit_evidence(files, project, pipeline, Some(step), |_, evidence| {
        requirement = Some(evidence);
    })
    .map_err(|error| match error {
        EvidencePolicyError::Read(error) => error,
        EvidencePolicyError::Invalid(why) => LayerError::Files(why),
    })?;
    Ok(requirement)
}

pub(crate) type MergeEvidence<'a> = BTreeMap<&'a StepName, (EvidenceRequirement, MergeOutcome)>;

pub(crate) enum EvidencePolicyError {
    Read(LayerError),
    Invalid(String),
}

/// Required Evidence and the mechanical return that can refresh it, for the actual Course definition.
pub(crate) fn merge_evidence<'a>(
    definition: &'a Pipeline,
    files: &dyn Files,
    project: &str,
    pipeline: &str,
) -> Result<MergeEvidence<'a>, EvidencePolicyError> {
    let mut steps = BTreeMap::new();
    visit_evidence(files, project, pipeline, None, |name, requirement| {
        steps.insert(name.to_owned(), requirement);
    })?;
    let mut policy = BTreeMap::new();
    let Some(merge) = definition.steps().find(|step| step.factory_merge) else {
        return Ok(policy);
    };
    let mut returns = None;
    for step in definition.steps() {
        let Some(requirement) = steps.remove(&step.name.0) else {
            continue;
        };
        if step.factory_merge {
            return Err(EvidencePolicyError::Invalid(format!(
                "{PIPELINES_FILE}: the Factory-owned merge Step {:?} cannot run Evidence jobs",
                step.name.0
            )));
        }
        let recover = returns.get_or_insert_with(|| merge_recovery(definition, &merge.name));
        let Some(&outcome) = recover.get(&step.name) else {
            return Err(EvidencePolicyError::Invalid(format!(
                "{PIPELINES_FILE}: Evidence on Step {:?} cannot be refreshed by either return from merge Step {:?}",
                step.name.0, merge.name.0
            )));
        };
        policy.insert(&step.name, (requirement, outcome));
    }
    Ok(policy)
}

#[test]
fn evidence_on_a_factory_merge_cannot_be_run_by_a_worker() {
    struct Settings;
    impl Files for Settings {
        fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
            Ok(Some(
                "[[dev.steps]]\nname = 'merge'\nevidence.jobs = ['gate']".to_owned(),
            ))
        }
    }
    let dev = jidoka_domain::pipeline::dev();
    assert!(matches!(
        merge_evidence(&dev, &Settings, "p", "dev"),
        Err(EvidencePolicyError::Invalid(why)) if why.contains("cannot run Evidence jobs")
    ));
    let manual =
        parse("[[steps]]\nname = 'merge'\nrole = 'publisher'\nends = ['published']").unwrap();
    assert!(
        matches!(merge_evidence(&manual, &Settings, "p", "dev"), Ok(policy) if policy.is_empty())
    );
}

/// The preferred configured merge return that can reach each worker Step again.
pub(crate) fn merge_recovery<'a>(
    definition: &'a Pipeline,
    merge: &StepName,
) -> BTreeMap<&'a StepName, MergeOutcome> {
    use std::collections::btree_map::Entry;

    let index: BTreeMap<_, _> = definition.steps().map(|step| (&step.name, step)).collect();
    // A clean review approves directly into merge. Its rework routes cannot repair
    // stale Evidence or a Finding that belongs to a different Step.
    let mut returns: BTreeMap<_, _> = definition
        .merge_source(merge, MergeOutcome::ReturnToReview)
        .into_iter()
        .map(|step| (step, MergeOutcome::ReturnToReview))
        .collect();
    let mut frontier: Vec<_> = definition
        .merge_source(merge, MergeOutcome::ReturnToDevelopment)
        .into_iter()
        .collect();
    while let Some(step) = frontier.pop() {
        if step == merge {
            continue;
        }
        if let Entry::Vacant(slot) = returns.entry(step)
            && let Some(step) = index.get(step)
        {
            slot.insert(MergeOutcome::ReturnToDevelopment);
            frontier.extend(step.routes.values().filter_map(|next| match next {
                Next::Step(target) => Some(target),
                Next::End => None,
            }));
        }
    }
    returns
}

fn visit_evidence(
    files: &dyn Files,
    project: &str,
    pipeline: &str,
    only_step: Option<&str>,
    visit: impl FnMut(&str, EvidenceRequirement),
) -> Result<(), EvidencePolicyError> {
    let Some(text) =
        read_file(files, project, PIPELINES_FILE).map_err(EvidencePolicyError::Read)?
    else {
        return Ok(());
    };
    parse_evidence_policy(&text, pipeline, only_step, visit).map_err(EvidencePolicyError::Invalid)
}

fn parse_evidence_policy(
    text: &str,
    pipeline: &str,
    only_step: Option<&str>,
    mut visit: impl FnMut(&str, EvidenceRequirement),
) -> Result<(), String> {
    let root = parse_table(text, PIPELINES_FILE)?;
    let Some(definition) = root.get(pipeline) else {
        return Ok(());
    };
    let definition = definition
        .as_table()
        .ok_or_else(|| format!("{PIPELINES_FILE}: Pipeline {pipeline:?} must be a table"))?;
    let steps = definition
        .get("steps")
        .and_then(toml::Value::as_array)
        .filter(|steps| !steps.is_empty())
        .ok_or_else(|| {
            format!("{PIPELINES_FILE}: Pipeline {pipeline:?} must have a non-empty list of steps")
        })?;
    let mut names = BTreeSet::new();
    let mut found = false;
    for (index, step) in steps.iter().enumerate() {
        let position = index + 1;
        let step = step.as_table().ok_or_else(|| {
            format!("{PIPELINES_FILE}: Step {position} of Pipeline {pipeline:?} must be a table")
        })?;
        let name = step
            .get("name")
            .and_then(toml::Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| {
                format!(
                    "{PIPELINES_FILE}: Step {position} of Pipeline {pipeline:?} must have a non-blank string name"
                )
            })?;
        let duplicate = match only_step {
            Some(wanted) if name != wanted => continue,
            Some(_) => std::mem::replace(&mut found, true),
            None => !names.insert(name),
        };
        if duplicate {
            return Err(format!(
                "{PIPELINES_FILE}: duplicate name on Step {position} of Pipeline {pipeline:?}"
            ));
        }
        if let Some(value) = step.get("evidence") {
            let evidence = value.as_table().ok_or_else(|| {
                format!("{PIPELINES_FILE}: evidence on Step {position} must be a table")
            })?;
            visit(name, parse_evidence_table(evidence, position)?);
        }
    }
    Ok(())
}

fn parse_evidence_table(table: &toml::Table, step: usize) -> Result<EvidenceRequirement, String> {
    let source = match table.get("source") {
        None => "wrq",
        Some(val) => val.as_str().ok_or_else(|| {
            format!("{PIPELINES_FILE}: evidence.source on Step {step} must be a string")
        })?,
    };
    if source != "wrq" {
        return Err(format!(
            "{PIPELINES_FILE}: evidence.source on Step {step} must be \"wrq\""
        ));
    }
    let arr = table
        .get("jobs")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| {
            format!(
                "{PIPELINES_FILE}: evidence.jobs on Step {step} must be a non-empty array of strings"
            )
        })?;
    let mut jobs = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().map(str::trim).ok_or_else(|| {
            format!("{PIPELINES_FILE}: evidence.jobs on Step {step} must contain only strings")
        })?;
        if s.is_empty() {
            return Err(format!(
                "{PIPELINES_FILE}: evidence.jobs on Step {step} cannot contain blank names"
            ));
        }
        jobs.push(s.to_owned());
    }
    if jobs.is_empty() {
        return Err(format!(
            "{PIPELINES_FILE}: evidence.jobs on Step {step} must not be empty"
        ));
    }
    Ok(EvidenceRequirement {
        source: source.to_owned(),
        jobs,
    })
}
