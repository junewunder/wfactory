use std::collections::BTreeSet;

use jobs::{BadMachineFile, MachineLimits};
use os::NoManager;

use super::files::free_name_beside;
use super::fix::Command;
use super::{Finding, Here, Stands};

pub(super) struct JobsStart;

impl Finding for JobsStart {
    fn about(&self) -> &'static str {
        "jobs"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        match &here.runner {
            Err(bad) => vec![of_a_bad_file(bad)],
            Ok(runner) => match MachineLimits::read(&here.machine_file, crate::now()) {
                Err(bad) => vec![of_a_bad_file(&bad)],
                Ok(limits) => std::iter::once(under(here, &**runner))
                    .chain(slots_with_no_number(here, &limits))
                    .collect(),
            },
        }
    }
}

fn slots_with_no_number(here: &Here<'_>, limits: &MachineLimits) -> Option<Stands> {
    let factory = here.factory;
    let has_a_number =
        |slot: &str| limits.slots.contains_key(slot) || factory.slot_limits.contains_key(slot);
    let of_checks = factory
        .owner_checks
        .iter()
        .flat_map(|check| &check.run.slots);
    let of_jobs = factory.owner_jobs.iter().flat_map(|job| &job.slots);
    let without: BTreeSet<&str> = of_checks
        .chain(of_jobs)
        .map(String::as_str)
        .filter(|slot| !has_a_number(slot))
        .collect();
    let first = without.first()?;
    Some(Stands::unknown(format!(
        "nothing says how many jobs may take a slot at once, so it holds none back: {}. Give it a number in the factory, as in .slot({first:?}, 1), or on this machine, as in {} machine set slots.{first} 1",
        without.iter().copied().collect::<Vec<_>>().join(", "),
        factory.name
    )))
}

fn of_a_bad_file(bad: &BadMachineFile) -> Stands {
    Stands::mended_by(
        format!("no job starts while this machine's file is wrong. {bad}. The fix keeps it aside"),
        Command::MoveAside {
            from: bad.path.clone(),
            to: free_name_beside(&bad.path),
            then: None,
        },
    )
}

fn under(here: &Here<'_>, runner: &dyn os::Os) -> Stands {
    let name = runner.runner_name();
    if name != os::SERVICE_MANAGER {
        return Stands::working(format!("they run under {name}"));
    }
    match runner.manager_answers() {
        Ok(()) => Stands::working(format!("{name} answers")),
        Err(NoManager::Missing { why }) => Stands::mended_by_hand(
            format!("jobs run under {name}, and this machine has none ({why})"),
            format!(
                "put the line job_runner = \"supervisor\" at the top of {}, which runs jobs without it",
                here.machine_file.display()
            ),
        ),
        Err(NoManager::Refused(refused)) => Stands::mended_by(
            format!(
                "{refused}. A shell from su or cron has no user session: once the fix has started one, log in as this user again"
            ),
            Command::KeepTheUsersManagerRunning,
        ),
        Err(NoManager::NoAnswer(unreachable)) => Stands::unknown(unreachable.to_string()),
    }
}
