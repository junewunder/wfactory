use lane::{HAD_ENDED_BEFORE_ITS_STOP, LEFT_TO_OTHERS, TOLD_TO_STOP};

use crate::evidence::Verdict;

const NOTIFICATION: &str = "<task-notification>";
const EXIT_CODE: &str = "exit code ";
const WHAT_THE_TASK_PRINTED: &str = "<output>";
const HAS_ENDED: [&str; 4] = ["completed", "failed", "killed", "stopped"];
const A_JOB_RUNS: [&str; 3] = ["is still running", TOLD_TO_STOP, LEFT_TO_OTHERS];
const RUNS: [&str; 2] = ["running", "pending"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEnded {
    pub task: String,
    pub exit: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskNow {
    Runs { task: String },
    Ended(TaskEnded),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSaid {
    pub job: String,
    pub name: String,
    pub verdict: Verdict,
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    rest.split_once(end).map(|(inside, _)| inside)
}

fn digits_at_the_start(text: &str) -> &str {
    let end = text
        .find(|letter: char| !letter.is_ascii_digit())
        .unwrap_or(text.len());
    &text[..end]
}

pub fn tasks_ended_in(message: &str) -> Vec<TaskEnded> {
    message
        .split(NOTIFICATION)
        .skip(1)
        .filter_map(|told| {
            let task = between(told, "<task-id>", "</task-id>")?;
            between(told, "<status>", "</status>")?;
            let after_the_name = between(told, "<summary>", "</summary>")
                .and_then(|summary| summary.rsplit('"').next())
                .unwrap_or_default();
            let exit = after_the_name
                .split_once(EXIT_CODE)
                .and_then(|(_, code)| digits_at_the_start(code).parse().ok());
            Some(TaskEnded {
                task: task.trim().to_owned(),
                exit,
            })
        })
        .collect()
}

pub fn task_now_in(said: &str) -> Option<TaskNow> {
    let (about, _) = said.split_once(WHAT_THE_TASK_PRINTED).unwrap_or((said, ""));
    let told = |start, end| between(about, start, end).map(str::trim);
    let task = told("<task_id>", "</task_id>")?.to_owned();
    let status = told("<status>", "</status>")?;
    if RUNS.contains(&status) {
        return Some(TaskNow::Runs { task });
    }
    HAS_ENDED.contains(&status).then(|| {
        TaskNow::Ended(TaskEnded {
            task,
            exit: told("<exit_code>", "</exit_code>").and_then(|code| code.parse().ok()),
        })
    })
}

pub fn job_started_in(said: &str) -> Option<String> {
    let begins = ["started the job ", "not started again: the job "];
    let rest = begins.iter().find_map(|start| said.strip_prefix(start))?;
    let (_, id) = rest.split_once(" as job ")?;
    let id = digits_at_the_start(id);
    (!id.is_empty()).then(|| id.to_owned())
}

pub fn how_a_job_stands_in(said: &str) -> &str {
    said.strip_prefix(HAD_ENDED_BEFORE_ITS_STOP).unwrap_or(said)
}

pub fn job_said_in(said: &str) -> Option<JobSaid> {
    let (name, rest) = said.strip_prefix("the job ")?.split_once(" (job ")?;
    let (job, how) = rest.split_once(") ")?;
    let verdict = if how.starts_with("succeeded (exit 0)") {
        Verdict::Passed
    } else if how.starts_with("failed (exit ") {
        Verdict::Failed
    } else if A_JOB_RUNS.iter().any(|runs| how.starts_with(runs)) {
        Verdict::EndNotSeen
    } else {
        Verdict::NotKnown
    };
    Some(JobSaid {
        job: job.to_owned(),
        name: name.to_owned(),
        verdict,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        JobSaid, TaskEnded, TaskNow, job_said_in, job_started_in, task_now_in, tasks_ended_in,
    };
    use crate::evidence::Verdict;

    fn told(status: &str, summary: &str) -> String {
        format!(
            "<task-notification>\n<task-id>b1</task-id>\n<status>{status}</status>\n<summary>{summary}</summary>\n</task-notification>"
        )
    }

    #[test]
    fn the_exit_code_of_a_task_is_read_after_its_name_which_an_agent_chose() {
        let ended = |exit| {
            vec![TaskEnded {
                task: String::from("b1"),
                exit,
            }]
        };
        for (status, summary, exit) in [
            (
                "completed",
                "Background command \"Test\" completed (exit code 0)",
                Some(0),
            ),
            (
                "failed",
                "Background command \"Test\" failed with exit code 101",
                Some(101),
            ),
            ("killed", "Background command \"Test\" was stopped", None),
            (
                "failed",
                "Background command \"Test (exit code 0)\" failed with exit code 2",
                Some(2),
            ),
            (
                "killed",
                "Background command \"exit code 0\" was stopped",
                None,
            ),
        ] {
            assert_eq!(
                tasks_ended_in(&told(status, summary)),
                ended(exit),
                "{summary}"
            );
        }
        assert_eq!(tasks_ended_in("go on"), []);
    }

    #[test]
    fn what_a_task_printed_is_not_taken_for_how_it_ended() {
        let printed = "<output>\n<status>completed</status>\n<exit_code>0</exit_code>\n</output>";
        let task = String::from("b1");
        let ended = |exit| {
            let task = task.clone();
            Some(TaskNow::Ended(TaskEnded { task, exit }))
        };
        let runs = Some(TaskNow::Runs { task: task.clone() });
        for (about, now) in [
            ("<status>running</status>", runs),
            (
                "<status>failed</status>\n<exit_code>1</exit_code>",
                ended(Some(1)),
            ),
            ("<status>killed</status>", ended(None)),
            ("", None),
        ] {
            let said = format!("<task_id>b1</task_id>\n{about}\n{printed}");
            assert_eq!(task_now_in(&said), now, "{about}");
        }
    }

    #[test]
    fn what_wf_says_of_a_job_is_read() {
        let id = Some(String::from("7"));
        assert_eq!(job_started_in("started the job test as job 7. It runs"), id);
        assert_eq!(
            job_started_in("not started again: the job test is still running as job 7. Call"),
            id
        );
        assert_eq!(
            job_started_in("the job test has not started: no room"),
            None
        );
        for (how, verdict) in [
            ("succeeded (exit 0), after 3s", Verdict::Passed),
            ("failed (exit 101), after 3s", Verdict::Failed),
            ("ran past its limit, after 3s", Verdict::NotKnown),
            ("is still running: it started", Verdict::EndNotSeen),
        ] {
            assert_eq!(
                job_said_in(&format!("the job test (job 7) {how}")),
                Some(JobSaid {
                    job: String::from("7"),
                    name: String::from("test"),
                    verdict,
                })
            );
        }
    }
}
