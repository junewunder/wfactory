use std::path::Path;

#[derive(Debug, Clone)]
pub struct JobTarget {
    pub job: String,
    pub description: String,
    pub args: fn(&Path, &str) -> Result<Vec<String>, String>,
}

pub(crate) struct TargetOf<'a> {
    pub(crate) tool: &'a str,
    pub(crate) what: &'a str,
    pub(crate) name: &'a str,
    pub(crate) target: Option<&'a str>,
}

pub(crate) fn target_args(
    targets: &[JobTarget],
    asked: &TargetOf<'_>,
    dir: &Path,
) -> Result<Vec<String>, String> {
    let TargetOf {
        tool,
        what,
        name,
        target,
    } = asked;
    let takes = targets.iter().find(|takes| takes.job == *name);
    match (takes, target) {
        (None, None) => Ok(Vec::new()),
        (None, Some(_)) => Err(format!(
            "the {what} {name} takes no target: call {tool} with its name alone"
        )),
        (Some(takes), None) => Err(format!(
            "the {what} {name} needs a target: {}",
            takes.description
        )),
        (Some(takes), Some(target)) => (takes.args)(dir, target),
    }
}
