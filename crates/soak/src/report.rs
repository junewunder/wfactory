use std::fmt;
use std::process::ExitCode;

use crate::settled::{Judged, Stands, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Drained,
    TimeUp,
}

type Wanted = fn(&Stands) -> bool;

#[derive(Debug)]
pub struct Report {
    ended: Ended,
    verdict: Verdict,
    breaches: Vec<String>,
}

impl Report {
    pub fn new(ended: Ended, verdict: Verdict, breaches: Vec<String>) -> Report {
        Report {
            ended,
            verdict,
            breaches,
        }
    }

    pub fn unexplained(&self) -> usize {
        self.of(|stands| matches!(stands, Stands::Unexplained(_)))
            .count()
            + self.verdict.vanished.len()
    }

    pub fn exit(&self) -> ExitCode {
        if self.unexplained() == 0 && self.breaches.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }

    fn of(&self, wanted: Wanted) -> impl Iterator<Item = &Judged> {
        self.verdict
            .units
            .iter()
            .filter(move |unit| wanted(&unit.stands))
    }
}

impl fmt::Display for Judged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (unit {}): {}, attempts {}",
            self.title, self.id, self.state, self.attempt
        )?;
        match &self.stands {
            Stands::Done => Ok(()),
            Stands::StillMoving(why) | Stands::NeedsAPerson(why) | Stands::Unexplained(why) => {
                write!(f, ": {why}")
            }
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{} of {} units done, {} neither done nor explained; {}",
            self.of(|stands| *stands == Stands::Done).count(),
            self.verdict.units.len() + self.verdict.vanished.len(),
            self.unexplained(),
            match self.ended {
                Ended::Drained => "the queue drained",
                Ended::TimeUp => "stopped when --for had passed",
            }
        )?;
        let lists: [(&str, Wanted, &[String]); 4] = [
            ("done", |stands| *stands == Stands::Done, &[]),
            (
                "still moving",
                |stands| matches!(stands, Stands::StillMoving(_)),
                &[],
            ),
            (
                "needs a person",
                |stands| matches!(stands, Stands::NeedsAPerson(_)),
                &self.verdict.left_down,
            ),
            (
                "neither done nor explained",
                |stands| matches!(stands, Stands::Unexplained(_)),
                &self.verdict.vanished,
            ),
        ];
        for (title, wanted, others) in lists {
            let lines: Vec<String> = self
                .of(wanted)
                .map(ToString::to_string)
                .chain(others.iter().cloned())
                .collect();
            if !lines.is_empty() {
                writeln!(f, "{title}:\n  {}", lines.join("\n  "))?;
            }
        }
        if self.breaches.is_empty() {
            writeln!(
                f,
                "every unit had one holder at a time, every state change is in the log, and only checked work landed"
            )?;
        } else {
            writeln!(f, "{} breaches of what wf promises", self.breaches.len())?;
            for breach in &self.breaches {
                writeln!(f, "  {breach}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use machines::unit::State;
    use tracker::UnitId;

    use super::*;

    fn unit(id: i64, title: &str, state: State, attempt: u32, stands: Stands) -> Judged {
        Judged {
            id: UnitId(id),
            title: title.to_owned(),
            state,
            attempt,
            stands,
        }
    }

    #[test]
    fn the_explained_are_listed_by_whether_they_need_a_person_and_the_unexplained_apart() {
        let why = String::from;
        let verdict = Verdict {
            units: vec![
                unit(9, "Write a", State::Done, 2, Stands::Done),
                unit(
                    4,
                    "Write b",
                    State::Stuck,
                    3,
                    Stands::NeedsAPerson(why("no route to host")),
                ),
                unit(
                    5,
                    "Write c",
                    State::Waiting,
                    1,
                    Stands::StillMoving(why("waits on job 7")),
                ),
                unit(
                    2,
                    "Write d",
                    State::Queued,
                    0,
                    Stands::Unexplained(why("lane-1 sat idle")),
                ),
            ],
            vanished: vec![why("e: no unit carries it")],
            left_down: vec![why("lane-2 was left down: died twice")],
        };
        let report = Report::new(Ended::TimeUp, verdict, Vec::new());
        assert_eq!(
            report.to_string(),
            "1 of 5 units done, 2 neither done nor explained; stopped when --for had passed\n\
             done:\n  \
             Write a (unit 9): done, attempts 2\n\
             still moving:\n  \
             Write c (unit 5): waiting, attempts 1: waits on job 7\n\
             needs a person:\n  \
             Write b (unit 4): stuck, attempts 3: no route to host\n  \
             lane-2 was left down: died twice\n\
             neither done nor explained:\n  \
             Write d (unit 2): queued, attempts 0: lane-1 sat idle\n  \
             e: no unit carries it\n\
             every unit had one holder at a time, every state change is in the log, and only checked work landed\n"
        );
        assert_eq!(report.exit(), ExitCode::FAILURE);
    }

    #[test]
    fn a_breach_fails_a_run_whose_units_are_all_done_and_is_printed() {
        let ended = |breaches| {
            let verdict = Verdict {
                units: vec![unit(9, "Write a", State::Done, 2, Stands::Done)],
                vanished: Vec::new(),
                left_down: Vec::new(),
            };
            Report::new(Ended::Drained, verdict, breaches)
        };
        assert_eq!(ended(Vec::new()).exit(), ExitCode::SUCCESS);
        let broken = ended(vec![String::from("Write a (unit 9) had two holders")]);
        assert_eq!(broken.exit(), ExitCode::FAILURE);
        assert_eq!(
            broken.to_string(),
            "1 of 1 units done, 0 neither done nor explained; the queue drained\n\
             done:\n  \
             Write a (unit 9): done, attempts 2\n\
             1 breaches of what wf promises\n  \
             Write a (unit 9) had two holders\n"
        );
    }

    #[test]
    fn a_run_whose_only_unfinished_units_need_a_person_lists_why_and_exits_zero() {
        let stuck = Stands::NeedsAPerson(String::from("no route to host"));
        let verdict = Verdict {
            units: vec![
                unit(1, "Write a", State::Done, 1, Stands::Done),
                unit(2, "Write b", State::Stuck, 3, stuck),
            ],
            vanished: Vec::new(),
            left_down: Vec::new(),
        };
        let report = Report::new(Ended::Drained, verdict, Vec::new());
        assert_eq!(
            report.to_string(),
            "1 of 2 units done, 0 neither done nor explained; the queue drained\n\
             done:\n  \
             Write a (unit 1): done, attempts 1\n\
             needs a person:\n  \
             Write b (unit 2): stuck, attempts 3: no route to host\n\
             every unit had one holder at a time, every state change is in the log, and only checked work landed\n"
        );
        assert_eq!(report.exit(), ExitCode::SUCCESS);
    }
}
