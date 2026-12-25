use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs};
use machines::Machine;
use serde::Serialize;

use crate::room::since_in_words;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunningFor {
    so_far: SignedDuration,
    #[serde(skip_serializing_if = "Option::is_none")]
    waited_for_build_folders: Option<SignedDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine_slept: Option<SignedDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    earlier_good_runs: Option<EarlierGoodRuns>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct EarlierGoodRuns {
    count: usize,
    #[serde(flatten)]
    took: Option<Took>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Took {
    shortest: SignedDuration,
    longest: SignedDuration,
}

impl Took {
    fn in_words(self) -> String {
        let [shortest, longest] = [self.shortest, self.longest].map(since_in_words);
        if shortest == longest {
            shortest
        } else {
            format!("{shortest} to {longest}")
        }
    }
}

impl EarlierGoodRuns {
    fn of(lengths: &[SignedDuration]) -> EarlierGoodRuns {
        let ends = lengths.iter().min().zip(lengths.iter().max());
        EarlierGoodRuns {
            count: lengths.len(),
            took: ends.map(|(&shortest, &longest)| Took { shortest, longest }),
        }
    }
}

const SLEEP_WORTH_TELLING: SignedDuration = SignedDuration::from_mins(1);

pub(super) fn worth_telling(slept: SignedDuration) -> Option<SignedDuration> {
    Some(slept).filter(|slept| *slept > SLEEP_WORTH_TELLING)
}

fn runs_an_agent(jobs: &Jobs<'_>, job: &Job) -> Result<bool, lane::Error> {
    job.tag.as_deref().map_or(Ok(false), |tag| {
        lane::ended_by_its_silence_limit(jobs.store(), tag)
    })
}

impl RunningFor {
    pub fn of(jobs: &Jobs<'_>, job: &Job, now: Timestamp) -> anyhow::Result<Option<RunningFor>> {
        if job.state.is_final() {
            return Ok(None);
        }
        let waited = jobs.waited_for_folders(job.id, now)?;
        Ok(Some(RunningFor {
            so_far: (jobs.ran_so_far(job, now) - waited).max(SignedDuration::ZERO),
            waited_for_build_folders: Some(waited).filter(|waited| waited.as_secs() > 0),
            machine_slept: worth_telling(jobs.asleep(job)),
            earlier_good_runs: if runs_an_agent(jobs, job)? {
                None
            } else {
                Some(EarlierGoodRuns::of(&jobs.lengths_of_good_runs_before(job)?))
            },
        }))
    }

    pub fn in_words(&self) -> String {
        let mut text = format!("{} so far", since_in_words(self.so_far));
        if let Some(waited) = self.waited_for_build_folders {
            text.push_str(&format!(
                ", not counting {} it waited for a build folder",
                since_in_words(waited)
            ));
        }
        if let Some(slept) = self.machine_slept {
            text.push_str(&format!(
                ", not counting {} the machine slept",
                since_in_words(slept)
            ));
        }
        match &self.earlier_good_runs {
            None => {}
            Some(EarlierGoodRuns { took: None, .. }) => {
                text.push_str("; its command has no earlier good run");
            }
            Some(EarlierGoodRuns {
                count: 1,
                took: Some(took),
            }) => text.push_str(&format!(
                "; its one earlier good run took {}",
                took.in_words()
            )),
            Some(EarlierGoodRuns {
                count,
                took: Some(took),
            }) => text.push_str(&format!(
                "; its last {count} good runs took {}",
                took.in_words()
            )),
        }
        text
    }

    pub(super) fn time_cell(&self) -> String {
        let mut cell = since_in_words(self.so_far);
        for (left_out, what) in [
            (self.waited_for_build_folders, "waiting"),
            (self.machine_slept, "asleep"),
        ] {
            if let Some(left_out) = left_out {
                cell.push_str(&format!(" + {} {what}", since_in_words(left_out)));
            }
        }
        cell
    }

    pub(super) fn earlier_cell(&self) -> Option<String> {
        let earlier = self.earlier_good_runs.as_ref()?;
        Some(match earlier.took {
            None => String::from("none"),
            Some(took) => format!("{} took {}", earlier.count, took.in_words()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepJob {
    id: JobId,
    #[serde(flatten)]
    running: RunningFor,
}

impl StepJob {
    pub fn observed(
        jobs: &mut Jobs<'_>,
        job: &Job,
        now: Timestamp,
    ) -> anyhow::Result<Option<StepJob>> {
        if job.state.is_final() || runs_an_agent(jobs, job)? {
            return Ok(None);
        }
        let job = jobs.observe(job.id, now)?;
        Ok(RunningFor::of(jobs, &job, now)?.map(|running| StepJob {
            id: job.id,
            running,
        }))
    }

    pub fn in_words(&self) -> String {
        format!("job {}: {}", self.id, self.running.in_words())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use jiff::Timestamp;
    use jobs::{Job, Jobs};
    use machines::Machine;
    use os::{How, Observed};
    use serde_json::{Value, json};
    use store::Store;
    use test_services::Scripted;

    use super::super::Shown;
    use super::super::listed::{EndedShown, JobsListed};
    use crate::output::Render;

    const MINUTE: i64 = 60;
    const LAUNCHED: i64 = 100_000;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    struct Fixture {
        dir: tempfile::TempDir,
        os: Scripted,
        store: Store,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::commands::open_a_store_of_a_test(
                &dir.path().join("state.db"),
                uuid::Uuid::from_u128(1),
            );
            Fixture {
                dir,
                os: Scripted::new(),
                store,
            }
        }

        fn starts(&mut self, tag: Option<&str>, second: i64) -> Job {
            let dir: &Path = self.dir.path();
            let request = jobs::Request {
                sandbox: None,
                command: vec![String::from("run-suite")],
                dir: dir.to_path_buf(),
                env: BTreeMap::new(),
                output_dir: dir.to_path_buf(),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                merge_check: false,
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: tag.map(String::from),
            };
            let mut jobs = Jobs::new(&mut self.store, &self.os);
            let job = jobs.launch(&request, "test", at(second)).unwrap();
            self.os.set(
                &job.name,
                Observed::Running {
                    pid: 7,
                    memory_in_use: None,
                },
            );
            jobs.observe(job.id, at(second)).unwrap()
        }

        fn ends(&mut self, job: &Job, how: How, second: i64) {
            self.os.set(
                &job.name,
                Observed::Ended(os::End {
                    how,
                    ended_at: Some(at(second)),
                    memory_peak: None,
                    cpu_ns: None,
                    timed_out: false,
                    asleep: None,
                }),
            );
            let ended = Jobs::new(&mut self.store, &self.os)
                .observe(job.id, at(second))
                .unwrap();
            assert!(ended.state.is_final());
        }

        fn ran(&mut self, from: i64, seconds: i64, how: How) {
            let job = self.starts(None, from);
            self.ends(&job, how, from + seconds);
        }

        fn was_stopped(&mut self, from: i64, seconds: i64) {
            let job = self.starts(None, from);
            Jobs::new(&mut self.store, &self.os)
                .stop(job.id, "test", "not needed", at(from + seconds))
                .unwrap();
            self.ends(&job, How::Exited { code: 0 }, from + seconds);
        }

        fn shown(&mut self, job: &Job, second: i64) -> (String, Value) {
            let jobs = Jobs::new(&mut self.store, &self.os);
            let (job, transitions) = jobs.show(job.id).unwrap();
            let running = super::RunningFor::of(&jobs, &job, at(second)).unwrap();
            let shown = Shown {
                job,
                running,
                under_another_runner: None,
                transitions,
            };
            (
                shown.human(),
                serde_json::to_value(&shown).unwrap()["running"].clone(),
            )
        }

        fn listed(&mut self, second: i64) -> (String, Value) {
            let jobs = Jobs::new(&mut self.store, &self.os);
            let every = jobs.list(None).unwrap();
            let listed = JobsListed::read(&jobs, every, EndedShown::All, at(second)).unwrap();
            let line = listed.human().lines().nth(1).unwrap().to_owned();
            let json = serde_json::to_value(&listed).unwrap();
            (
                line,
                json.as_array().unwrap().last().unwrap()["running"].clone(),
            )
        }
    }

    #[test]
    fn a_running_job_shows_the_shortest_and_longest_of_its_good_runs_and_counts_no_other_run() {
        let mut fixture = Fixture::new();
        for (from, minutes) in [(0, 4), (1000, 3), (2000, 6)] {
            fixture.ran(from, minutes * MINUTE, How::Exited { code: 0 });
        }
        fixture.ran(3000, 2, How::Exited { code: 1 });
        fixture.ran(4000, 900, How::OutOfMemory);
        fixture.ran(5000, 1, How::Signaled { signal: 9 });
        fixture.was_stopped(6000, 5);
        let job = fixture.starts(None, LAUNCHED);

        let now = LAUNCHED + 4 * MINUTE;
        let figures = json!({
            "so_far": "PT4M",
            "earlier_good_runs": { "count": 3, "shortest": "PT3M", "longest": "PT6M" },
        });
        let (text, json) = fixture.shown(&job, now);
        assert!(
            text.contains("\nrunning: 4m so far; its last 3 good runs took 3m to 6m\n"),
            "{text}"
        );
        assert_eq!(json, figures);
        let (line, json) = fixture.listed(now);
        assert!(line.contains("  4m       3 took 3m to 6m  "), "{line}");
        assert_eq!(json, figures);

        fixture.ends(&job, How::Exited { code: 0 }, now);
        let (text, json) = fixture.shown(&job, now + MINUTE);
        assert!(!text.contains("so far"), "{text}");
        assert_eq!(json, Value::Null, "a job that has ended runs no more");
    }

    #[test]
    fn a_command_with_no_earlier_good_run_says_so_and_gives_no_figure() {
        let mut fixture = Fixture::new();
        fixture.ran(0, 2, How::Exited { code: 1 });
        let job = fixture.starts(None, LAUNCHED);
        let now = LAUNCHED + 4 * MINUTE;
        let figures = json!({ "so_far": "PT4M", "earlier_good_runs": { "count": 0 } });
        let (text, json) = fixture.shown(&job, now);
        assert!(
            text.contains("\nrunning: 4m so far; its command has no earlier good run\n"),
            "{text}"
        );
        assert_eq!(json, figures);
        let (line, json) = fixture.listed(now);
        assert!(line.contains("  4m       none  "), "{line}");
        assert_eq!(json, figures);
    }

    #[test]
    fn one_earlier_good_run_is_no_range() {
        let mut fixture = Fixture::new();
        fixture.ran(0, 3 * MINUTE, How::Exited { code: 0 });
        let job = fixture.starts(None, LAUNCHED);
        let (text, _) = fixture.shown(&job, LAUNCHED + 5);
        assert!(
            text.contains("\nrunning: 5s so far; its one earlier good run took 3m\n"),
            "{text}"
        );
    }

    #[test]
    fn a_session_shows_how_long_it_has_run_and_nothing_of_earlier_ones() {
        let mut fixture = Fixture::new();
        let now = LAUNCHED + 4 * MINUTE;
        let unit = tracker::Tracker::new(&mut fixture.store)
            .add("Repair parser", "", "unit", at(0))
            .unwrap();
        fixture
            .store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, 0, ?2, '{}', 0)",
                rusqlite::params![unit.0, lane::SESSION_STEP],
            )
            .unwrap();
        let job = fixture.starts(Some(&format!("t{unit}.a1.s0")), LAUNCHED);
        let (text, json) = fixture.shown(&job, now);
        assert!(text.contains("\nrunning: 4m so far\n"), "{text}");
        assert_eq!(json, json!({ "so_far": "PT4M" }));
        let (line, _) = fixture.listed(now);
        assert!(!line.contains("none"), "{line}");
    }

    #[test]
    fn a_job_shows_how_long_the_machine_slept_while_it_runs_and_after_only_over_a_minute() {
        let mut fixture = Fixture::new();
        for (slept, told) in [(60, false), (8 * 60 * MINUTE, true)] {
            let job = fixture.starts(None, LAUNCHED);
            let asleep = std::time::Duration::from_secs(slept.unsigned_abs());
            fixture.os.set_asleep(&job.name, asleep);
            let now = LAUNCHED + slept + 8 * MINUTE;
            let (text, json) = fixture.shown(&job, now);
            let running = "running: 8m so far, not counting 8h the machine slept; ";
            assert_eq!(text.contains(running), told, "{text}");
            assert!(text.contains("running: 8m so far"), "{text}");
            assert_eq!(json["so_far"], "PT8M");
            assert_eq!(json["machine_slept"] == "PT8H", told, "{json}");
            let (line, _) = fixture.listed(now);
            assert_eq!(line.contains("  8m + 8h asleep  "), told, "{line}");

            let end = os::End {
                how: How::Exited { code: 0 },
                ended_at: Some(at(now)),
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: Some(asleep),
            };
            fixture.os.set(&job.name, Observed::Ended(end));
            Jobs::new(&mut fixture.store, &fixture.os)
                .observe(job.id, at(now))
                .unwrap();
            let (text, _) = fixture.shown(&job, now);
            let ran = "\nran: 8m, not counting 8h the machine slept\n";
            assert_eq!(text.contains(ran), told, "{text}");
            assert_eq!(text.contains("slept"), told, "{text}");
        }
    }

    #[test]
    fn time_spent_waiting_for_a_build_folder_is_told_apart_from_the_running_time() {
        let mut fixture = Fixture::new();
        let job = fixture.starts(None, LAUNCHED);
        let held = os::HeldFolder {
            folder: "/tree/target/debug".into(),
            holder: Some(os::FolderHolder { pid: 9, job: None }),
        };
        fixture.os.set_waits_for_folder(&job.name, Ok(Some(held)));
        Jobs::new(&mut fixture.store, &fixture.os)
            .observe(job.id, at(LAUNCHED + MINUTE))
            .unwrap();
        let now = LAUNCHED + 11 * MINUTE;
        let (text, json) = fixture.shown(&job, now);
        assert!(
            text.contains("running: 1m so far, not counting 10m it waited for a build folder; "),
            "{text}"
        );
        assert_eq!(json["waited_for_build_folders"], "PT10M");
        let (line, _) = fixture.listed(now);
        assert!(line.contains("  1m + 10m waiting  "), "{line}");
    }
}
