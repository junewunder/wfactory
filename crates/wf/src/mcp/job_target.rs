use std::path::Path;
use std::sync::Arc;

use lane::{ListedTargets, NoTarget, has_a_place_for_a_target};

type Arguments = Result<Vec<String>, String>;
type ReadsATarget = dyn Fn(&Path, &str) -> Arguments + Send + Sync;

#[derive(Debug, Clone)]
pub struct JobTarget<Args = fn(&Path, &str) -> Result<Vec<String>, String>>
where
    Args: Fn(&Path, &str) -> Result<Vec<String>, String>,
{
    pub job: String,
    pub description: String,
    pub args: Args,
}

#[derive(Clone)]
pub struct TakesATarget {
    pub(crate) job: String,
    takes: Takes,
}

#[derive(Clone)]
enum Takes {
    Described {
        description: String,
        args: Arc<ReadsATarget>,
    },
    Listed(ListedTargets),
}

impl<Args> From<JobTarget<Args>> for TakesATarget
where
    Args: Fn(&Path, &str) -> Arguments + Send + Sync + 'static,
{
    fn from(target: JobTarget<Args>) -> TakesATarget {
        TakesATarget {
            job: target.job,
            takes: Takes::Described {
                description: target.description,
                args: Arc::new(target.args),
            },
        }
    }
}

impl TakesATarget {
    pub(crate) fn listed(job: &str, targets: ListedTargets) -> TakesATarget {
        TakesATarget {
            job: job.to_owned(),
            takes: Takes::Listed(targets),
        }
    }

    pub(crate) fn of<'t>(
        targets: &'t [TakesATarget],
        job: &str,
        command: &[String],
    ) -> Option<&'t TakesATarget> {
        let of_the_name = || targets.iter().filter(|takes| takes.job == job);
        let listed = has_a_place_for_a_target(command)
            .then(|| of_the_name().find(|takes| takes.fills_a_place()))
            .flatten();
        listed.or_else(|| of_the_name().find(|takes| !takes.fills_a_place()))
    }

    pub(crate) fn fills_a_place(&self) -> bool {
        matches!(self.takes, Takes::Listed(_))
    }

    pub(crate) fn rule_in_words(&self) -> String {
        match &self.takes {
            Takes::Described { description, .. } => description.clone(),
            Takes::Listed(targets) => targets.rule_in_words(),
        }
    }

    pub(crate) fn in_words(&self, checkout: &Path) -> String {
        match &self.takes {
            Takes::Described { description, .. } => description.clone(),
            Takes::Listed(targets) => targets.in_words(checkout),
        }
    }

    pub(crate) fn needs_one(&self, checkout: &Path) -> String {
        format!("{} needs one: {}.", self.job, self.in_words(checkout))
    }
}

pub(crate) struct TargetOf<'a> {
    pub(crate) tool: &'a str,
    pub(crate) what: &'a str,
    pub(crate) name: &'a str,
    pub(crate) command: &'a [String],
    pub(crate) target: Option<&'a str>,
}

pub(crate) fn target_args(
    targets: &[TakesATarget],
    asked: &TargetOf<'_>,
    dir: &Path,
) -> Result<Vec<String>, String> {
    let TargetOf {
        tool,
        what,
        name,
        command,
        target,
    } = asked;
    let (takes, target) = match (TakesATarget::of(targets, name, command), target) {
        (None, None) => return Ok(Vec::new()),
        (None, Some(_)) => {
            return Err(format!(
                "the {what} {name} takes no target: call {tool} with its name alone"
            ));
        }
        (Some(takes), None) => {
            return Err(format!(
                "the {what} {name} needs a target: {}",
                takes.in_words(dir)
            ));
        }
        (Some(takes), Some(target)) => (takes, target),
    };
    match &takes.takes {
        Takes::Described { args, .. } => args(dir, target),
        Takes::Listed(listed) => match listed.pick(dir, target) {
            Ok(picked) => Ok(vec![picked]),
            Err(NoTarget::Refused(why)) => Err(why),
            Err(NoTarget::Unread(why)) => Err(format!(
                "the {what} {name} gave no verdict and did not start: {why}"
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked<'a>(command: &'a [String], target: Option<&'a str>) -> TargetOf<'a> {
        TargetOf {
            tool: "start_job",
            what: "job",
            name: "test",
            command,
            target,
        }
    }

    #[test]
    fn a_target_may_carry_a_closure_that_holds_a_rule_read_at_run_time() {
        let allowed = [String::from("api"), String::from("web")];
        let targets = [TakesATarget::from(JobTarget {
            job: String::from("test"),
            description: String::from("a package"),
            args: move |_: &Path, target: &str| match allowed.iter().any(|one| one == target) {
                true => Ok(vec![String::from("-p"), target.to_owned()]),
                false => Err(format!("{target} is not allowed")),
            },
        })];
        let on = |target| target_args(&targets, &asked(&[], Some(target)), Path::new("/"));
        assert_eq!(on("api"), Ok(vec![String::from("-p"), String::from("api")]));
        assert_eq!(on("cli"), Err(String::from("cli is not allowed")));
    }

    #[test]
    fn a_job_with_a_place_and_another_of_its_name_each_take_their_own_targets() {
        let plain: TakesATarget = JobTarget {
            job: String::from("test"),
            description: String::from("a word"),
            args: |_: &Path, target: &str| Ok(vec![target.to_owned()]),
        }
        .into();
        let targets = [
            TakesATarget::listed(
                "test",
                ListedTargets::matching(lane::TargetsOf::Job(String::from("test")), "packages/*"),
            ),
            plain,
        ];
        let with_a_place = [String::from("make"), String::from(lane::TARGET_PLACE)];
        let without = [String::from("make")];
        let needs = |command| {
            target_args(
                &targets,
                &asked(command, None),
                Path::new("/no-such-folder"),
            )
            .unwrap_err()
        };
        assert!(needs(&with_a_place).contains("`packages/*`"));
        assert!(needs(&without).ends_with("a word"));
    }
}
