use std::path::Path;

use jobs::{Ended, Job};
use os::{FoundProgram, PATH};
use serde::{Deserialize, Serialize};
use tracker::Cause;

use crate::check::RunCheck;
use crate::{Cx, Error, Stop};

pub const CHECK_PROGRAMS_STEP: &str = "check_programs";

const NOT_RUN_BY_ENV: [i32; 2] = [126, 127];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error(
    "the check {check} cannot be launched: its program {program} was not found or cannot be executed. Correct the check's command, or install the program where the lanes run"
)]
pub struct MissingCheckProgram {
    pub check: String,
    pub program: String,
}

impl MissingCheckProgram {
    fn of(check: &RunCheck, program: &str) -> MissingCheckProgram {
        MissingCheckProgram {
            check: check.name.clone(),
            program: program.to_owned(),
        }
    }

    pub(crate) fn cause(&self) -> Cause {
        Cause::MissingCheckProgram {
            check: self.check.clone(),
            program: self.program.clone(),
        }
    }
}

#[derive(Serialize)]
struct CheckProgramsInput<'a> {
    programs: Vec<(&'a str, &'a str)>,
}

fn a_session_may_write(program: &str, tree: &Path) -> bool {
    let named = Path::new(program);
    let in_the_tree = || std::path::absolute(tree).is_ok_and(|tree| named.starts_with(tree));
    program.contains('/') && (named.is_relative() || in_the_tree())
}

impl Cx<'_> {
    pub(crate) fn unless_a_check_program_is_missing(
        &mut self,
        tree: &Path,
        checks: &[RunCheck],
    ) -> Result<(), Stop> {
        let journaled = self.next_step_kind()?;
        let missing = match journaled.as_deref() {
            Some(CHECK_PROGRAMS_STEP) => None,
            Some(_) => return Ok(()),
            None if self.previewing || self.taken_by.is_some() => return Ok(()),
            None => match self.missing_before_a_session(tree, checks) {
                None => return Ok(()),
                found => found,
            },
        };
        let input = CheckProgramsInput {
            programs: checks
                .iter()
                .filter_map(|check| Some((check.name.as_str(), check.command.first()?.as_str())))
                .collect(),
        };
        let recorded: Option<MissingCheckProgram> =
            self.step_in_store(CHECK_PROGRAMS_STEP, &input, |_, _| Ok(missing))?;
        recorded.map_or(Ok(()), |missing| Err(Stop::MissingCheckProgram(missing)))
    }

    fn missing_before_a_session(
        &self,
        tree: &Path,
        checks: &[RunCheck],
    ) -> Option<MissingCheckProgram> {
        let passed = self.os.path_for_a_job(self.passed_env).path;
        let own = std::env::var(PATH).ok();
        checks.iter().find_map(|check| {
            let program = check.command.first()?;
            if a_session_may_write(program, tree) {
                return None;
            }
            let paths = match (&check.keyed, &passed) {
                (Some(_), Some(_)) => vec![passed.as_deref()],
                _ => vec![passed.as_deref(), own.as_deref()],
            };
            let found = paths
                .into_iter()
                .any(|path| self.os.find_program(tree, program, path) == FoundProgram::Runnable);
            (!found).then(|| MissingCheckProgram::of(check, program))
        })
    }

    pub(crate) fn never_launched(
        &self,
        check: &RunCheck,
        job: &Job,
    ) -> Result<Option<MissingCheckProgram>, Error> {
        let Some(program) = check.command.first() else {
            return Ok(None);
        };
        let exit = match job.ending.as_ref().map(|ending| &ending.ended) {
            Some(Ended::Exited { code }) => Some(*code),
            _ => None,
        };
        let never_launched = if job.spec.sandbox.is_some() {
            let passed = self.os.path_for_a_job(self.passed_env).path;
            let path = passed.or_else(|| std::env::var(PATH).ok());
            exit.is_some_and(|code| NOT_RUN_BY_ENV.contains(&code))
                && self
                    .os
                    .find_program(&job.spec.dir, program, path.as_deref())
                    != FoundProgram::Runnable
        } else {
            let the_session_can_mend_it =
                exit.is_some() && a_session_may_write(program, &job.spec.dir);
            !the_session_can_mend_it && jobs::program_missing(self.store.sql()?, job)?.is_some()
        };
        Ok(never_launched.then(|| MissingCheckProgram::of(check, program)))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::a_session_may_write;

    #[test]
    fn a_session_may_write_only_what_its_work_tree_would_hold() {
        let tree = Path::new("/state/work/unit-1-a1");
        for (program, may_write) in [
            ("./check.sh", true),
            ("scripts/check.sh", true),
            ("/state/work/unit-1-a1/check.sh", true),
            ("/state/work/unit-1-a10/check.sh", false),
            ("/usr/bin/check", false),
            ("check", false),
        ] {
            assert_eq!(a_session_may_write(program, tree), may_write, "{program}");
        }
    }
}
