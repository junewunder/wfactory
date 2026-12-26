use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const ON_A_TARGET: &str = "on `";
const ALONE: &str = "` alone ";
const NAMES_ITS_JOB: &str = " Full output for job ";
pub(crate) const NOT_COUNTED_STARTED_ON: &str = " started on ";
pub(crate) const ABOUT_THE_TREE: &str = "About the work tree ";
pub(crate) const MAY_NOT_BE_MEANT: &str = ". It may not be the one you meant: ";
pub(crate) const GIVE_IT_AGAIN: &str =
    ". Give this directory again in each call of run_check that this answer asks for: ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckAnswer {
    Passed,
    Failed,
    NoVerdict,
    AlreadyPassed,
    Running,
    NotStarted,
}

impl CheckAnswer {
    pub fn of_logged(verdict: &str, job: Option<i64>) -> Option<CheckAnswer> {
        Some(match verdict {
            "pass" => CheckAnswer::Passed,
            "fail" => CheckAnswer::Failed,
            "no_verdict" if job.is_none() => CheckAnswer::NotStarted,
            "no_verdict" => CheckAnswer::NoVerdict,
            "already_passed" => CheckAnswer::AlreadyPassed,
            "running" => CheckAnswer::Running,
            "waiting_for_room"
            | "waiting_for_kept"
            | "waiting_for_build"
            | "waiting_for_build_place"
            | "building" => CheckAnswer::NotStarted,
            _ => return None,
        })
    }

    pub fn in_words(said: &str) -> Option<CheckAnswer> {
        let (_, after_the_name) = after_the_tree(said)
            .strip_prefix("the check ")?
            .split_once(' ')?;
        let after_the_name = after_the_name
            .strip_prefix(ON_A_TARGET)
            .and_then(|rest| rest.split_once(ALONE))
            .map_or(after_the_name, |(_, rest)| rest);
        let begins = |words: &str| after_the_name.starts_with(words);
        Some(if begins("passed.") {
            CheckAnswer::Passed
        } else if begins("failed: ") {
            CheckAnswer::Failed
        } else if begins("gave no verdict and did not run: ") || begins("has not started: ") {
            CheckAnswer::NotStarted
        } else if begins("gave no verdict: ") {
            CheckAnswer::NoVerdict
        } else if begins("was not run: it already passed") {
            CheckAnswer::AlreadyPassed
        } else if begins("is still running: ") {
            CheckAnswer::Running
        } else {
            return None;
        })
    }

    pub fn tree_in_words(said: &str) -> Option<&Path> {
        let (first, _) = said.split_once('\n')?;
        let named = first.strip_prefix(ABOUT_THE_TREE)?;
        let tree = [MAY_NOT_BE_MEANT, GIVE_IT_AGAIN]
            .iter()
            .find_map(|more| Some(named.split_once(more)?.0))
            .or_else(|| named.strip_suffix('.'))?;
        Some(Path::new(tree))
    }

    pub fn job_in_words(said: &str) -> Option<&str> {
        let (_, rest) = after_the_tree(said)
            .lines()
            .next()?
            .split_once(NAMES_ITS_JOB)?;
        rest.split_once(' ').map(|(job, _)| job)
    }

    pub fn not_counted_in_words(said: &str) -> Vec<&str> {
        lines_of_all_needed(said)
            .filter_map(|line| line.strip_prefix("job ")?.split_once(" of the check "))
            .filter_map(|(_, run)| Some(run.split_once(NOT_COUNTED_STARTED_ON)?.0))
            .collect()
    }

    pub fn each_in_words(said: &str) -> Vec<(&str, &str)> {
        lines_of_all_needed(said)
            .filter(|line| CheckAnswer::in_words(line).is_some())
            .filter_map(|line| Some((line.strip_prefix("the check ")?.split_once(' ')?.0, line)))
            .collect()
    }
}

pub fn check_asked_for(input: &Value) -> String {
    let named = |key: &str| input[key].as_str();
    check_and_target(named("check").unwrap_or_default(), named("target"))
}

pub(crate) fn check_and_target(check: &str, target: Option<&str>) -> String {
    target.map_or_else(
        || check.to_owned(),
        |target| format!("{check} {ON_A_TARGET}{target}{}", ALONE.trim_end()),
    )
}

fn after_the_tree(said: &str) -> &str {
    match said.split_once('\n') {
        Some((tree, answer)) if tree.starts_with(ABOUT_THE_TREE) => answer,
        _ => said,
    }
}

fn lines_of_all_needed(said: &str) -> impl Iterator<Item = &str> {
    said.lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix("- "))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::{SignedDuration, Timestamp};
    use jobs::{DiskSpace, JobId, NoRoom, Room, Standing};
    use tracker::UnitId;

    use super::CheckAnswer;
    use crate::already_passed::EarlierPass;
    use crate::check::Judged;
    use crate::check_wait::SharedRun;
    use crate::finished_check::{FinishedCheck, Reuse};
    use crate::how_it_goes::of_a_first_run;
    use crate::owner_check::{EarlierRun, HoldsBy, OwnerCheckRun};
    use crate::ready_first::{NotReady, WhatToDo};
    use crate::session_build::WrittenBy;
    use crate::tests_ran::TestsRan;
    use crate::tools::CheckRun;
    use crate::tree_asked::TreeAsked;

    const JOB: JobId = JobId(7);
    const RAN: SignedDuration = SignedDuration::from_secs(5);
    const AT: Timestamp = Timestamp::UNIX_EPOCH;

    fn about_a_tree(answer: &str) -> [String; 3] {
        let plain = TreeAsked {
            tree: "/a tree. Mine".into(),
            maybe_meant: Vec::new(),
            in_place_of: None,
        };
        let maybe_another = TreeAsked {
            maybe_meant: vec!["/other".into()],
            ..plain.clone()
        };
        let not_the_checkout = TreeAsked {
            in_place_of: Some("/repo".into()),
            ..plain.clone()
        };
        [plain, maybe_another, not_the_checkout].map(|asked| asked.before(answer))
    }

    fn judged() -> [Judged; 3] {
        [
            Judged::Pass,
            Judged::Fail {
                exit: Some(1),
                why: String::from("exit 1"),
            },
            Judged::NoVerdict {
                why: String::from("could not run"),
            },
        ]
    }

    fn finished(judged: Judged, reuse: Option<Reuse>) -> FinishedCheck {
        FinishedCheck {
            check: String::from("gate"),
            tests_ran: TestsRan::NotAsked,
            target: None,
            job: JOB,
            judged,
            ran: RAN,
            output: "/out".into(),
            what_failed: None,
            unsteady: Vec::new(),
            output_tail: String::from("the check gate passed."),
            reuse,
            changed_since: None,
            fix: None,
            shared: None,
        }
    }

    fn shared() -> Box<SharedRun> {
        Box::new(SharedRun {
            started_by: String::from("claude-session-1"),
            since: AT,
            elsewhere: Some("/other".into()),
            files_changed_there: true,
        })
    }

    fn no_room() -> Box<NoRoom> {
        Box::new(NoRoom {
            needed: None,
            expected: None,
            slots: vec![String::from("full")],
            room: Room {
                disk: DiskSpace::Unknown {
                    why: String::from("not read"),
                },
                available: os::Memory::Unknown {
                    why: String::from("not read"),
                },
                memory_pressure: None,
                memory_limit: None,
                reserve: 0,
                promised: Vec::new(),
                in_use_by_jobs: 0,
                slots: Vec::new(),
                line: Vec::new(),
                unseen: None,
                end_by_themselves: Vec::new(),
            },
            standing: Standing::default(),
            lock_busy: None,
        })
    }

    fn job_logged_for(run: &CheckRun) -> Option<i64> {
        (!matches!(run, CheckRun::NotRun { .. })).then_some(JOB.0)
    }

    fn of_units() -> Vec<CheckRun> {
        let check = || String::from("gate");
        let build = || String::from("tools");
        let mut runs: Vec<CheckRun> = judged()
            .into_iter()
            .map(|judged| CheckRun::Ended(finished(judged, Some(Reuse::AdvisoryOnly))))
            .collect();
        runs.extend([
            CheckRun::AlreadyPassed {
                check: check(),
                earlier: EarlierPass {
                    unit: Some(UnitId(1)),
                    job: Some(JOB),
                    at: AT,
                },
            },
            CheckRun::Running {
                check: check(),
                job: JOB,
                since: AT,
                ran: RAN,
                time_limit: RAN,
                output: "/out".into(),
                failed_so_far: None,
                output_tail: String::new(),
                goes: of_a_first_run(),
            },
            CheckRun::WaitingForRoom {
                check: check(),
                no_room: no_room(),
            },
            CheckRun::WaitingForKept {
                check: check(),
                job: JOB,
                kept: "/kept".into(),
            },
            CheckRun::Building {
                check: check(),
                build: build(),
                job: JOB,
                since: AT,
                ran: RAN,
                time_limit: RAN,
                output: "/out".into(),
                output_tail: String::new(),
                goes: of_a_first_run(),
            },
            CheckRun::WaitingForBuild {
                check: check(),
                build: build(),
                by: WrittenBy::Job(JOB),
            },
            CheckRun::WaitingForBuildPlace {
                check: check(),
                build: build(),
            },
            CheckRun::NotRun {
                check: check(),
                why: String::from("no tree"),
            },
        ]);
        runs
    }

    fn earlier(holds_by: HoldsBy) -> EarlierRun {
        EarlierRun {
            unit: None,
            job: JOB,
            at: AT,
            output: "/out".into(),
            holds_by,
        }
    }

    fn of_owners() -> Vec<OwnerCheckRun> {
        let by_package = OwnerCheckRun::AlreadyPassed {
            check: String::from("gate:a"),
            target: None,
            by_the_whole: false,
            earlier: earlier(HoldsBy::PackageFiles),
        };
        [None, Some("-p a --test b")]
            .into_iter()
            .flat_map(of_owners_on)
            .chain([by_package])
            .collect()
    }

    fn of_owners_on(target: Option<&str>) -> Vec<OwnerCheckRun> {
        let check = || String::from("gate");
        let target = || target.map(String::from);
        let mut runs: Vec<OwnerCheckRun> = judged()
            .into_iter()
            .map(|judged| {
                OwnerCheckRun::Ended(FinishedCheck {
                    target: target(),
                    shared: Some(shared()),
                    ..finished(judged, None)
                })
            })
            .collect();
        runs.extend([
            OwnerCheckRun::AlreadyPassed {
                check: check(),
                target: target(),
                by_the_whole: false,
                earlier: earlier(HoldsBy::ExactFiles),
            },
            OwnerCheckRun::Running {
                check: check(),
                target: target(),
                job: JOB,
                since: AT,
                ran: RAN,
                time_limit: RAN,
                output: "/out".into(),
                failed_so_far: None,
                output_tail: String::new(),
                goes: of_a_first_run(),
                shared: None,
                on_a_copy: true,
            },
            OwnerCheckRun::Running {
                check: check(),
                target: target(),
                job: JOB,
                since: AT,
                ran: RAN,
                time_limit: RAN,
                output: "/out".into(),
                failed_so_far: None,
                output_tail: String::new(),
                goes: of_a_first_run(),
                shared: Some(shared()),
                on_a_copy: false,
            },
            OwnerCheckRun::WaitingForRoom {
                check: check(),
                target: target(),
                no_room: no_room(),
            },
            OwnerCheckRun::NotReady {
                check: check(),
                target: target(),
                not_ready: NotReady {
                    why: String::from("`ready` failed (exit 1) and printed nothing"),
                    what_to_do: WhatToDo::StartJob(String::from("install")),
                },
            },
            OwnerCheckRun::DidNotRun {
                check: check(),
                target: target(),
                why: String::from("its copy could not be prepared"),
            },
        ]);
        runs
    }

    #[test]
    fn an_answer_in_words_reads_back_as_the_verdict_the_log_has_for_it() {
        let units = of_units();
        let owners = of_owners();
        let answers = units
            .iter()
            .map(|run| (run.in_words(), run.verdict(), job_logged_for(run)))
            .chain(owners.iter().map(|run| {
                let job = run.job().map(|job| job.0);
                (run.in_words(), run.verdict(), job)
            }));
        for (words, verdict, job) in answers {
            let read = CheckAnswer::in_words(&words);
            assert!(read.is_some(), "{words}");
            assert_eq!(read, CheckAnswer::of_logged(verdict, job), "{words}");
            assert_eq!(CheckAnswer::tree_in_words(&words), None, "{words}");
            for named in about_a_tree(&words) {
                assert_eq!(CheckAnswer::in_words(&named), read, "{named}");
                let tree = CheckAnswer::tree_in_words(&named);
                assert_eq!(tree, Some(Path::new("/a tree. Mine")), "{named}");
            }
        }
    }

    #[test]
    fn an_answer_of_a_run_that_goes_on_or_ended_names_its_job() {
        let printed = || String::from("Full output for job 9 is in /other.");
        let mut goes_on_or_ended: Vec<String> = judged()
            .into_iter()
            .map(|judged| {
                let mut finished = finished(judged, None);
                finished.output_tail = printed();
                finished.in_words()
            })
            .collect();
        goes_on_or_ended.extend([
            CheckRun::Running {
                check: String::from("gate"),
                job: JOB,
                since: AT,
                ran: RAN,
                time_limit: RAN,
                output: "/out".into(),
                failed_so_far: None,
                output_tail: printed(),
                goes: of_a_first_run(),
            }
            .in_words(),
            OwnerCheckRun::Running {
                check: String::from("gate"),
                target: Some(String::from("-p a --test b")),
                job: JOB,
                since: AT,
                ran: RAN,
                time_limit: RAN,
                output: "/out".into(),
                failed_so_far: None,
                output_tail: printed(),
                goes: of_a_first_run(),
                shared: Some(shared()),
                on_a_copy: false,
            }
            .in_words(),
        ]);
        for said in goes_on_or_ended {
            assert_eq!(CheckAnswer::job_in_words(&said), Some("7"), "{said}");
            for named in about_a_tree(&said) {
                assert_eq!(CheckAnswer::job_in_words(&named), Some("7"), "{named}");
            }
        }
        let names_none = format!(
            "the check gate is still running: it started\n {}",
            printed()
        );
        assert_eq!(CheckAnswer::job_in_words(&names_none), None);
    }

    #[test]
    fn a_check_reads_as_not_started_exactly_when_nothing_of_it_ran() {
        for run in of_units() {
            let nothing_ran = matches!(
                run,
                CheckRun::NotRun { .. }
                    | CheckRun::Building { .. }
                    | CheckRun::WaitingForRoom { .. }
                    | CheckRun::WaitingForKept { .. }
                    | CheckRun::WaitingForBuild { .. }
                    | CheckRun::WaitingForBuildPlace { .. }
            );
            let words = run.in_words();
            assert_eq!(
                CheckAnswer::in_words(&words) == Some(CheckAnswer::NotStarted),
                nothing_ran,
                "{words}"
            );
        }
    }

    #[test]
    fn text_that_is_no_answer_of_a_check_reads_as_none() {
        for said in [
            "",
            "Connection closed",
            "the check gate",
            "the check gate flew",
        ] {
            assert_eq!(CheckAnswer::in_words(said), None, "{said}");
        }
    }
}
