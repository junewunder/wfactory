use lane::{PastSession, RunsAt, StepKind};
use serde::Serialize;

use crate::session_shown::kind_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum NotKnown {
    OwnersSession,
    NotStarted,
    EndedUnstarted,
    NotRecorded,
}

impl NotKnown {
    fn says(self) -> &'static str {
        match self {
            NotKnown::OwnersSession => {
                "a session the owner opened, so wf set no model or effort for it"
            }
            NotKnown::NotStarted => "wf has not started it",
            NotKnown::EndedUnstarted => "it ended before wf started a session for it",
            NotKnown::NotRecorded => {
                "its model and effort were not recorded, as an earlier wf started it"
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct SessionRan {
    attempt: u32,
    step: u32,
    kind: StepKind,
    runs_at: Option<RunsAt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_known: Option<NotKnown>,
}

impl From<PastSession> for SessionRan {
    fn from(ran: PastSession) -> SessionRan {
        let not_known = if ran.by_the_owners_session {
            Some(NotKnown::OwnersSession)
        } else if ran.output.is_none() {
            Some(match ran.recorded {
                Some(_) => NotKnown::EndedUnstarted,
                None => NotKnown::NotStarted,
            })
        } else {
            ran.runs_at.is_none().then_some(NotKnown::NotRecorded)
        };
        SessionRan {
            attempt: ran.attempt,
            step: ran.step,
            kind: ran.kind,
            runs_at: ran.runs_at.filter(|_| not_known.is_none()),
            not_known,
        }
    }
}

impl SessionRan {
    pub(super) fn lines(&self) -> Vec<String> {
        let kind = kind_name(self.kind);
        let which = format!("  attempt {}, step {}, {kind}", self.attempt, self.step);
        if let Some(why) = self.not_known {
            return vec![format!("{which}: {}", why.says())];
        }
        let Some(runs_at) = &self.runs_at else {
            return vec![which];
        };
        let mut lines = vec![
            format!("{which}: worker {}, {}", runs_at.worker, runs_at.provider),
            format!(
                "    {}, {}",
                runs_at.at.model.with_its_source("model"),
                runs_at.at.effort.with_its_source("effort")
            ),
        ];
        if let Some(next) = &runs_at.next {
            let differs: Vec<String> = next
                .each()
                .map(|(name, stated)| stated.with_its_source(name))
                .collect();
            lines.push(format!(
                "    a setting changed since, and the next one starts with {}",
                differs.join(", ")
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tracker::{ModelAndEffort, NextDiffers, RunId, Stated, StatedBy, UnitId};

    use super::*;

    fn stated(value: Option<&str>, by: StatedBy) -> Stated {
        Stated {
            value: value.map(str::to_owned),
            by,
        }
    }

    fn ran(effort: Stated, next: Option<Stated>) -> PastSession {
        PastSession {
            unit: UnitId(3),
            attempt: 1,
            step: 4,
            kind: StepKind::Review,
            worker: lane::WorkerChoice::default(),
            provider: String::from("claude"),
            by_the_owners_session: false,
            prompt: "prompt".into(),
            output: Some(lane::StepOutput {
                path: "output".into(),
                gone: false,
            }),
            submitted: None,
            recorded: None,
            runs_at: Some(RunsAt {
                worker: String::from("default"),
                provider: String::from("claude"),
                at: ModelAndEffort {
                    model: stated(Some("example-model-1"), StatedBy::Worker),
                    effort,
                },
                next: next.map(|effort| NextDiffers {
                    effort: Some(effort),
                    ..NextDiffers::default()
                }),
            }),
        }
    }

    #[test]
    fn each_source_of_an_effort_has_words_of_its_own() {
        let kind = StatedBy::Kind(String::from("issue"));
        for (value, by, effort) in [
            (
                Some("low"),
                StatedBy::Unit(UnitId(3)),
                "effort low from unit 3",
            ),
            (Some("low"), kind, "effort low from kind issue"),
            (
                Some("low"),
                StatedBy::Run(RunId(2)),
                "effort low from run 2",
            ),
            (
                Some("low"),
                StatedBy::Program,
                "effort low from the program",
            ),
            (
                Some("low"),
                StatedBy::Worker,
                "effort low from the worker's default",
            ),
            (None, StatedBy::Provider, "the provider's default effort"),
        ] {
            let lines = SessionRan::from(ran(stated(value, by), None)).lines();
            let model = "    model example-model-1 from the worker's default";
            assert_eq!(
                lines,
                [
                    String::from("  attempt 1, step 4, review: worker default, claude"),
                    format!("{model}, {effort}"),
                ]
            );
        }
    }

    #[test]
    fn a_setting_changed_since_is_told_beside_what_the_session_started_with() {
        let by_run = |effort| stated(Some(effort), StatedBy::Run(RunId(2)));
        let shown = SessionRan::from(ran(by_run("high"), Some(by_run("low"))));
        let text = shown.lines().join("\n");
        assert!(text.contains("effort high from run 2\n"), "{text}");
        assert!(
            text.ends_with("the next one starts with effort low from run 2"),
            "{text}"
        );
        assert_eq!(
            serde_json::to_value(&shown).unwrap(),
            json!({
                "attempt": 1,
                "step": 4,
                "kind": "review",
                "runs_at": {
                    "worker": "default",
                    "provider": "claude",
                    "model": { "value": "example-model-1", "from": "worker" },
                    "effort": { "value": "high", "from": "run", "of": 2 },
                    "next": { "effort": { "value": "low", "from": "run", "of": 2 } },
                },
            })
        );
    }

    #[test]
    fn a_session_with_no_model_or_effort_to_tell_says_why() {
        let started = || ran(stated(None, StatedBy::Provider), None);
        let waiting = PastSession {
            output: None,
            ..started()
        };
        let skipped = PastSession {
            output: None,
            recorded: Some(lane::Ending {
                outcome: String::from("fix"),
                text: String::from("wrong: the greeting"),
            }),
            runs_at: None,
            ..started()
        };
        let earlier = PastSession {
            runs_at: None,
            ..started()
        };
        let owners = PastSession {
            runs_at: None,
            by_the_owners_session: true,
            ..started()
        };
        for (ran, why) in [
            (waiting, NotKnown::NotStarted),
            (skipped, NotKnown::EndedUnstarted),
            (earlier, NotKnown::NotRecorded),
            (owners, NotKnown::OwnersSession),
        ] {
            let shown = SessionRan::from(ran);
            assert_eq!(shown.not_known, Some(why));
            assert_eq!(shown.runs_at, None);
            assert!(shown.lines()[0].ends_with(why.says()));
        }
    }
}
