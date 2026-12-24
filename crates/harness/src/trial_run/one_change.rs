use experiments::{Arms, Record};
use wf::anyhow::{Error, Result, bail};
use wf::{Value, json};

use crate::chosen_tests::ChosenTests;
use crate::trial;
use crate::trial_run::candidate;

pub const ARMS_DIFFER_IN: &str = "arms_differ_in";
const FACTORY_BUILD: &str = "factory build";

pub fn hold_to_one_change(experiment: &Record) -> Result<Option<Value>> {
    let Some(arms) = &experiment.arms else {
        return Ok(None);
    };
    let compared = parts_that_differ(arms);
    tracing::info!(
        name: "trial.arms_compared",
        baseline = arms.baseline,
        changed = arms.changed,
        whole_arms = arms.compare_whole_arms,
        differ_in = compared.as_ref().ok().map(|parts| parts.join(", ")),
        unknown = compared.as_ref().err().map(|why| format!("{why:#}")),
        "trial.arms_compared"
    );
    if arms.compare_whole_arms {
        return Ok(Some(json!(compared.ok())));
    }
    let title = experiment.title();
    let ways = experiment.ways_to_change_design();
    let pair = format!("the arms {} and {}", arms.baseline, arms.changed);
    let whole =
        "set compare_whole_arms = true under [arms] in its record to compare them as wholes";
    let parts = compared.map_err(|why| {
        Error::msg(format!(
            "{title} names {pair}, and what they differ in cannot be told: {why:#}. Name arms this factory has, or {whole}. {ways}"
        ))
    })?;
    match &parts[..] {
        [_] => Ok(Some(json!(parts))),
        [] => bail!(
            "{title} names {pair}, which give a session the same under two names, so it compares nothing: name two arms that differ in one part. {ways}"
        ),
        _ => bail!(
            "{title} names {pair}, which differ in {} parts, so its result could not say which one mattered: {}. Name two arms that differ in one of them, or {whole}. {ways}",
            parts.len(),
            parts.join(", ")
        ),
    }
}

fn parts_that_differ(arms: &Arms) -> Result<Vec<String>> {
    let (baseline, built_from) = candidate::arm_and_commit(&arms.baseline);
    let (changed, other_built_from) = candidate::arm_and_commit(&arms.changed);
    let chosen_tests = ChosenTests::from_env().map_err(Error::msg)?;
    let looked_up =
        |name: &str| trial::arm_as_set(Some(name.to_owned()), chosen_tests).map_err(Error::msg);
    let mut parts = looked_up(baseline)?.parts_that_differ(&looked_up(changed)?);
    if built_from != other_built_from {
        parts.push(FACTORY_BUILD.to_owned());
    }
    Ok(parts)
}
