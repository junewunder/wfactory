use std::cmp::Reverse;

use jiff::Timestamp;
use jobs::{Job, Jobs, UnderAnotherRunner};
use machines::Machine;
use serde::Serialize;

use super::running_for::RunningFor;
use crate::commands::table;
use crate::output::Render;
use crate::report::cut;
use crate::room::since_in_words;
use crate::up::local_time;

pub const LATEST_ENDED: usize = 20;
const FOR_CHARS: usize = 32;
const ENDING_CHARS: usize = 40;
const COMMAND_CHARS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedShown {
    Latest,
    All,
}

#[derive(Debug, Serialize)]
struct Listed {
    #[serde(flatten)]
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    running: Option<RunningFor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    under_another_runner: Option<UnderAnotherRunner>,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct JobsListed {
    jobs: Vec<Listed>,
    #[serde(skip)]
    ended_shown: EndedShown,
    #[serde(skip)]
    now: Timestamp,
}

impl JobsListed {
    pub fn read(
        jobs: &Jobs<'_>,
        listed: Vec<Job>,
        ended_shown: EndedShown,
        now: Timestamp,
    ) -> anyhow::Result<JobsListed> {
        let listed = listed
            .into_iter()
            .map(|job| {
                let running = RunningFor::of(jobs, &job, now)?;
                let under_another_runner = jobs.under_another_runner(&job);
                Ok(Listed {
                    job,
                    running,
                    under_another_runner,
                })
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(JobsListed {
            jobs: listed,
            ended_shown,
            now,
        })
    }

    fn row(&self, listed: &Listed) -> [String; 8] {
        let Listed { job, running, .. } = listed;
        let dash = || String::from("-");
        let ran_for = || {
            since_in_words(
                job.ran()
                    .unwrap_or_else(|| self.now.duration_since(job.launched_at)),
            )
        };
        [
            job.id.to_string(),
            job.state.to_string(),
            job.tag.as_deref().map_or_else(dash, who_it_is_for),
            local_time(job.launched_at),
            running.as_ref().map_or_else(ran_for, RunningFor::time_cell),
            running
                .as_ref()
                .and_then(RunningFor::earlier_cell)
                .unwrap_or_else(dash),
            job.ending.as_ref().map_or_else(dash, |ending| {
                start_of(&ending.ended.to_string(), ENDING_CHARS)
            }),
            start_of(&job.spec.command.join(" "), COMMAND_CHARS),
        ]
    }
}

fn who_it_is_for(tag: &str) -> String {
    lane::attempt_of_job(tag).map_or_else(
        || start_of(tag, FOR_CHARS),
        |(unit, attempt)| format!("unit {unit} attempt {attempt}"),
    )
}

pub(super) fn start_of(text: &str, chars: usize) -> String {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    cut(&words.join(" "), chars)
}

impl Render for JobsListed {
    fn human(&self) -> String {
        let (mut ended, mut going): (Vec<&Listed>, Vec<&Listed>) = self
            .jobs
            .iter()
            .partition(|listed| listed.job.state.is_final());
        going.sort_by_key(|listed| Reverse(listed.job.id));
        ended.sort_by_key(|listed| Reverse((listed.job.ended_at, listed.job.id)));
        let left_out = match self.ended_shown {
            EndedShown::Latest => ended.len().saturating_sub(LATEST_ENDED),
            EndedShown::All => 0,
        };
        ended.truncate(ended.len() - left_out);
        let mut rows = vec![
            [
                "ID",
                "STATE",
                "FOR",
                "STARTED",
                "RAN FOR",
                "LAST GOOD RUNS",
                "ENDING",
                "COMMAND",
            ]
            .map(String::from),
        ];
        rows.extend(going.into_iter().chain(ended).map(|job| self.row(job)));
        let mut text = table(&rows);
        for Listed {
            job,
            under_another_runner,
            ..
        } in &self.jobs
        {
            if let Some(under) = under_another_runner {
                text.push_str(&format!("\n\njob {}: {under}", job.id));
            }
        }
        if left_out > 0 {
            let jobs = if left_out == 1 { "job" } else { "jobs" };
            text.push_str(&format!(
                "\n\n{left_out} more ended {jobs} left out: add --all to list every job"
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jiff::{SignedDuration, Timestamp};
    use jobs::{Ended, Ending, Job, JobId, StoredSpec};
    use machines::job::State;

    use super::{COMMAND_CHARS, EndedShown, JobsListed, LATEST_ENDED};
    use crate::output::Render;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    fn running(id: i64) -> Job {
        Job {
            id: JobId(id),
            name: os::JobName::new(format!("toy-{id}")).unwrap(),
            tag: None,
            state: State::Running,
            spec: StoredSpec {
                launched_by: None,
                runner: Some(String::from(os::RunnerKind::Systemd.in_a_word())),
                command: vec![String::from("make")],
                dir: PathBuf::from("/work"),
                output: PathBuf::from("/work/out"),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                held_for: None,
                inside_hold: None,
                cpu_weight: None,
                stop_timeout: SignedDuration::from_secs(1),
                time_limit: None,
                env_names: Vec::new(),
                own_tmpdir: None,
                added_to_path: Vec::new(),
                sandbox: None,
                env_sha256: None,
            },
            launched_at: at(id),
            ended_at: None,
            ending: None,
        }
    }

    fn ended(id: i64, after: i64) -> Job {
        Job {
            state: State::Exited,
            ended_at: Some(at(id + after)),
            ending: Some(Ending::from(Ended::Exited { code: 0 })),
            ..running(id)
        }
    }

    fn read(jobs: &[Job], ended_shown: EndedShown) -> JobsListed {
        let dir = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let with_no_history = jobs::Jobs::new(&mut store, &os);
        JobsListed::read(&with_no_history, jobs.to_vec(), ended_shown, at(10_000)).unwrap()
    }

    fn listed(jobs: &[Job], ended_shown: EndedShown) -> String {
        read(jobs, ended_shown).human()
    }

    fn ids(text: &str) -> Vec<i64> {
        text.lines()
            .skip(1)
            .take_while(|line| !line.is_empty())
            .map(|line| line.split_whitespace().next().unwrap().parse().unwrap())
            .collect()
    }

    fn a_long_history() -> Vec<Job> {
        let mut jobs = vec![running(1)];
        jobs.extend((2..=501).map(|id| ended(id, 5)));
        jobs.push(running(502));
        jobs
    }

    #[test]
    fn every_running_job_comes_first_however_old_then_the_latest_ended_and_how_many_are_left_out() {
        let text = listed(&a_long_history(), EndedShown::Latest);
        let latest = (0..).map(|back| 501 - back).take(LATEST_ENDED);
        assert_eq!(
            ids(&text),
            [502, 1].into_iter().chain(latest).collect::<Vec<_>>()
        );
        assert!(
            text.ends_with("\n\n480 more ended jobs left out: add --all to list every job"),
            "{text}"
        );
    }

    #[test]
    fn asked_for_all_it_lists_every_job_and_leaves_none_out() {
        let text = listed(&a_long_history(), EndedShown::All);
        assert_eq!(ids(&text).len(), 502);
        assert!(!text.contains("left out"), "{text}");
    }

    #[test]
    fn the_latest_ended_job_is_the_one_that_ended_last_not_the_one_started_last() {
        let text = listed(&[ended(1, 100), ended(2, 5)], EndedShown::Latest);
        assert_eq!(ids(&text), [1, 2]);
        assert!(!text.contains("left out"), "{text}");
    }

    #[test]
    fn a_job_takes_one_short_line_whatever_its_command_and_ending_hold() {
        let mut job = ended(7, 65);
        let prompt = "Fix\tthe \u{1b}[1mthing\r\n\n".repeat(300);
        job.spec.command = vec![String::from("agent"), prompt];
        job.ending = Some(Ending::from(Ended::Lost {
            why: "no answer\nat all ".repeat(50),
        }));
        let text = listed(&[job], EndedShown::Latest);
        let [_, line] = text.lines().collect::<Vec<_>>()[..] else {
            panic!("{text}");
        };
        assert!(!line.contains(char::is_control), "{line:?}");
        let (_, command) = line.split_once("agent ").unwrap();
        assert!(command.starts_with("Fix the [1mthing Fix the"), "{line}");
        assert_eq!("agent ".len() + command.chars().count(), COMMAND_CHARS);
        assert!(
            line.contains("  lost: no answer at all no answer"),
            "{line}"
        );
        assert!(line.chars().count() < 200, "{line}");
    }

    #[test]
    fn a_line_says_who_the_job_is_for_when_it_started_how_long_it_ran_and_how_it_ended() {
        let step = Job {
            tag: Some(String::from("t9.a2.s1")),
            ..ended(100, 65)
        };
        let other = Job {
            tag: Some(String::from("nightly")),
            ..running(9_990)
        };
        let text = listed(&[step, other], EndedShown::Latest);
        let cells: Vec<Vec<&str>> = text
            .lines()
            .map(|line| {
                line.split("  ")
                    .map(str::trim)
                    .filter(|cell| !cell.is_empty())
                    .collect()
            })
            .collect();
        let started = [9_990, 100].map(|second| crate::up::local_time(at(second)));
        assert_eq!(
            cells,
            [
                vec![
                    "ID",
                    "STATE",
                    "FOR",
                    "STARTED",
                    "RAN FOR",
                    "LAST GOOD RUNS",
                    "ENDING",
                    "COMMAND"
                ],
                vec![
                    "9990",
                    "running",
                    "nightly",
                    &started[0],
                    "10s",
                    "none",
                    "-",
                    "make"
                ],
                vec![
                    "100",
                    "exited",
                    "unit 9 attempt 2",
                    &started[1],
                    "1m 5s",
                    "-",
                    "exit code 0",
                    "make"
                ],
            ]
        );
    }

    #[test]
    fn json_holds_every_job_whole_and_oldest_first() {
        let jobs = a_long_history();
        let mut shown = serde_json::to_value(read(&jobs, EndedShown::Latest)).unwrap();
        let mut running = Vec::new();
        for job in shown.as_array_mut().unwrap() {
            if job.as_object_mut().unwrap().remove("running").is_some() {
                running.push(job["id"].as_i64().unwrap());
            }
        }
        assert_eq!(running, [1, 502], "only a job that runs has a running time");
        assert_eq!(shown, serde_json::to_value(jobs).unwrap());
    }
}
