use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::now;
use super::pool::ended_within;

const SYSTEMCTL: &str = "systemctl";
const SOMETHING_SMALL: [&str; 3] = ["--user", "show", "--property=Version"];
const ANSWERS_WITHIN: Duration = Duration::from_secs(3);
const BETWEEN_QUESTIONS: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Silence {
    pub from: Timestamp,
    pub until: Timestamp,
}

#[derive(Debug, Clone)]
pub struct Questions {
    pub systemctl: PathBuf,
    pub answers_within: Duration,
    pub between: Duration,
}

impl Default for Questions {
    fn default() -> Questions {
        Questions {
            systemctl: PathBuf::from(SYSTEMCTL),
            answers_within: ANSWERS_WITHIN,
            between: BETWEEN_QUESTIONS,
        }
    }
}

impl Questions {
    pub fn asked_during<T>(
        &self,
        reach_the_manager: impl Fn(&mut Command) + Sync,
        work: impl FnOnce() -> T,
    ) -> (T, Vec<Silence>) {
        std::thread::scope(|scope| {
            let (working, work_ended) = mpsc::channel::<()>();
            let reach_the_manager = &reach_the_manager;
            let asks = scope.spawn(move || self.ask_until(&work_ended, reach_the_manager));
            let done = work();
            drop(working);
            match asks.join() {
                Ok(silences) => (done, silences),
                Err(panicked) => std::panic::resume_unwind(panicked),
            }
        })
    }

    fn ask_until(
        &self,
        work_ended: &Receiver<()>,
        reach_the_manager: impl Fn(&mut Command),
    ) -> Vec<Silence> {
        let mut silences = Vec::new();
        let mut silent_from = None;
        loop {
            let is_the_last = work_ended.try_recv() == Err(TryRecvError::Disconnected);
            let asked_at = now();
            let answered = self.is_answered(&reach_the_manager);
            if !answered {
                silent_from.get_or_insert(asked_at);
            }
            if (answered || is_the_last)
                && let Some(from) = silent_from.take()
            {
                silences.push(Silence { from, until: now() });
            }
            if is_the_last {
                return silences;
            }
            if answered {
                let _: Result<(), RecvTimeoutError> = work_ended.recv_timeout(self.between);
            }
        }
    }

    fn is_answered(&self, reach_the_manager: impl Fn(&mut Command)) -> bool {
        let mut question = Command::new(&self.systemctl);
        question
            .args(SOMETHING_SMALL)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        reach_the_manager(&mut question);
        let ended: std::io::Result<_> = ended_within(self.answers_within, || question.spawn());
        ended.map_or(true, |(_, ran_out_of_time)| !ran_out_of_time)
    }
}

#[derive(Debug)]
pub struct ManagerWasSilent {
    pub silences: Vec<Silence>,
    pub failed: Vec<String>,
}

impl std::fmt::Display for ManagerWasSilent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no verdict on the change: the service manager gave no answer {} while the tests ran, which can fail any test that starts a job. Run the check again. In this run these did not pass:\n{}",
            in_words(&self.silences),
            self.failed.join("\n")
        )
    }
}

impl std::error::Error for ManagerWasSilent {}

fn in_words(silences: &[Silence]) -> String {
    let at = |time: Timestamp| {
        time.to_zoned_datetime(TimeZone::system())
            .strftime("%H:%M:%S")
            .to_string()
    };
    joined(silences)
        .iter()
        .map(|silence| format!("from {} to {}", at(silence.from), at(silence.until)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn joined(silences: &[Silence]) -> Vec<Silence> {
    let mut in_order = silences.to_vec();
    in_order.sort_unstable();
    let mut joined: Vec<Silence> = Vec::new();
    for silence in in_order {
        match joined.last_mut() {
            Some(last) if silence.from <= last.until => last.until = last.until.max(silence.until),
            _ => joined.push(silence),
        }
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silence_as_long_as_a_job_waits_for_an_answer_is_always_met_by_a_question() {
        assert!(
            ANSWERS_WITHIN + BETWEEN_QUESTIONS <= os::DEFAULT_LIMIT,
            "a call to the service manager fails after {:?}, so a shorter silence than that must be seen",
            os::DEFAULT_LIMIT
        );
    }

    #[test]
    fn silences_seen_beside_each_other_are_told_as_one() {
        let silence = |from, until| Silence {
            from: Timestamp::constant(from, 0),
            until: Timestamp::constant(until, 0),
        };
        assert_eq!(
            joined(&[silence(20, 25), silence(3, 9), silence(1, 4), silence(2, 3)]),
            [silence(1, 9), silence(20, 25)]
        );
    }

    #[test]
    fn a_silence_ends_with_the_first_answer_and_a_refusal_in_time_is_an_answer() {
        let folder = tempfile::tempdir().unwrap();
        let systemctl = folder.path().join("systemctl");
        let count = folder.path().join("asked");
        os::write_program(
            &systemctl,
            format!(
                "#!/bin/sh\necho asked >> '{0}'\n[ $(wc -l < '{0}') = 2 ] && exec sleep 600\nexit 1\n",
                count.display()
            ),
        )
        .unwrap();
        let questions = Questions {
            systemctl,
            answers_within: Duration::from_secs(1),
            between: Duration::from_millis(10),
        };
        let asked = || std::fs::read_to_string(&count).map_or(0, |asked| asked.lines().count());
        let ((), silences) = questions.asked_during(
            |_| {},
            || {
                for _ in 0..3000 {
                    if asked() >= 4 {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                panic!("asked only {} times", asked());
            },
        );
        assert_eq!(silences.len(), 1, "{silences:?}");
        assert!(silences[0].from < silences[0].until, "{silences:?}");
    }
}
