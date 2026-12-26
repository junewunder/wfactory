use jiff::{SignedDuration, Timestamp};

const BEGAN: &str = " is still running: it started at ";
const CHECK_RAN: &str = ". It ran ";
const JOB_RAN: &str = ", after ";
const JOB_RAN_ENDS: &str = ". Its whole output is in ";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunTimes {
    pub began: Option<Timestamp>,
    pub ran_whole_seconds: Option<SignedDuration>,
}

impl RunTimes {
    pub fn in_words(said: &str) -> RunTimes {
        let began = said
            .split_once(BEGAN)
            .and_then(|(_, rest)| rest.split_once(", ")?.0.parse().ok());
        let of_a_job = || {
            let (how, _) = said.split_once(JOB_RAN_ENDS)?;
            how.rsplit_once(JOB_RAN).map(|(_, ran)| ran)
        };
        let of_a_check = || {
            let (_, rest) = said.split_once(CHECK_RAN)?;
            rest.split_once('.').map(|(ran, _)| ran)
        };
        let ran = match said.starts_with("the job ") {
            true => of_a_job(),
            false => of_a_check(),
        };
        RunTimes {
            began,
            ran_whole_seconds: ran.and_then(|ran| ran.parse().ok()),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use jobs::JobId;

    use super::RunTimes;
    use crate::check::Judged;
    use crate::command::{HowItRan, Ran};
    use crate::finished_check::FinishedCheck;
    use crate::how_it_goes::of_a_first_run;
    use crate::session_jobs::{JobNow, JobOf};
    use crate::tests_ran::TestsRan;
    use crate::tools::CheckRun;

    const AT: Timestamp = Timestamp::UNIX_EPOCH;
    const RAN: SignedDuration = SignedDuration::from_millis(3_725_400);
    const WHOLE: SignedDuration = SignedDuration::from_secs(3_725);

    #[test]
    fn what_wf_says_of_a_run_that_ended_says_how_long_it_ran() {
        let mut said: Vec<String> = [
            (HowItRan::Exited { code: 0 }, JobOf::Session),
            (HowItRan::Exited { code: 0 }, JobOf::Checkout),
            (HowItRan::Exited { code: 101 }, JobOf::Checkout),
            (HowItRan::TimedOut { limit: RAN }, JobOf::Session),
        ]
        .into_iter()
        .map(|(how, of)| {
            JobNow::Ended {
                of,
                ended_at: Some(AT),
                ran: Ran {
                    name: String::from("test"),
                    how,
                    output: "/out".into(),
                    ms: 3_725_400,
                    job: 7,
                },
                judged: Judged::Pass,
                what_failed: None,
                output_tail: String::from("done. It ran 1s. , after 2s"),
                why_stopped: None,
            }
            .in_words()
        })
        .collect();
        said.extend(
            [
                Judged::Pass,
                Judged::Fail {
                    exit: Some(1),
                    why: String::from("exit 1"),
                },
            ]
            .map(|judged| {
                FinishedCheck {
                    check: String::from("gate"),
                    tests_ran: TestsRan::NotAsked,
                    target: None,
                    job: JobId(7),
                    judged,
                    ran: RAN,
                    output: "/out".into(),
                    what_failed: None,
                    unsteady: Vec::new(),
                    output_tail: String::from("done. It ran 1s."),
                    reuse: None,
                    changed_since: None,
                    fix: None,
                    shared: None,
                }
                .in_words()
            }),
        );
        for said in said {
            let told = RunTimes {
                began: None,
                ran_whole_seconds: Some(WHOLE),
            };
            assert_eq!(RunTimes::in_words(&said), told, "{said}");
        }
    }

    #[test]
    fn what_wf_says_of_a_run_that_goes_on_says_when_it_began() {
        let job = JobNow::Running {
            name: String::from("test"),
            job: JobId(7),
            of: JobOf::Checkout,
            since: AT,
            ran: RAN,
            time_limit: RAN,
            output: "/out".into(),
            failed_so_far: None,
            output_tail: String::new(),
            goes: of_a_first_run(),
            may_be_waited_on: true,
        };
        let check = CheckRun::Running {
            check: String::from("gate"),
            job: JobId(7),
            since: AT,
            ran: RAN,
            time_limit: RAN,
            output: "/out".into(),
            failed_so_far: None,
            output_tail: String::new(),
            goes: of_a_first_run(),
        };
        for said in [job.in_words(), check.in_words()] {
            let told = RunTimes {
                began: Some(AT),
                ran_whole_seconds: None,
            };
            assert_eq!(RunTimes::in_words(&said), told, "{said}");
        }
        assert_eq!(RunTimes::in_words("Connection closed"), RunTimes::default());
    }
}
