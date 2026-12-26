use std::path::Path;

use wf::{Judged, Reviewed, Verdict, fence_around};

use crate::judge_changes::JudgeChanges;
use crate::test_proofs::{Proof, SinceReview};

pub const HEADING: &str = "## What the harness observed";
pub const FROM: &str = "The harness wrote this section from what it ran and read itself, up to the opening of this pull request. It covers no commit pushed after that.";
const REVIEW: &str = "The review";
const MOST_CHARS: usize = 8_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judgement {
    Pass,
    Fail,
    NoVerdict,
    OnlyListed,
    Answers(&'static str),
}

impl Judgement {
    fn in_words(self) -> &'static str {
        match self {
            Judgement::Pass => "passed",
            Judgement::Fail => "failed",
            Judgement::NoVerdict => "no verdict",
            Judgement::OnlyListed => "listed to inform, and nothing is refused over it",
            Judgement::Answers(answer) => answer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub name: String,
    pub commit: String,
    pub judgement: Judgement,
    pub detail: String,
}

impl Observation {
    fn to_markdown(&self) -> String {
        let line = format!(
            "**{}** on `{}`: {}",
            self.name,
            self.commit,
            self.judgement.in_words()
        );
        if self.detail.trim().is_empty() {
            return line;
        }
        let shown = start_of(self.detail.trim(), MOST_CHARS);
        let fence = fence_around(&shown);
        format!("{line}\n\n{fence}text\n{shown}\n{fence}")
    }
}

fn start_of(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.to_owned();
    }
    let kept: String = text.chars().take(most).collect();
    format!("{kept}…\n({} more characters left out)", count - most)
}

#[derive(Debug, Clone)]
pub struct Hidden(Vec<(String, &'static str)>);

impl Hidden {
    pub fn of(tree: &Path) -> Hidden {
        Hidden::with_home(tree, std::env::home_dir().as_deref())
    }

    fn with_home(tree: &Path, home: Option<&Path>) -> Hidden {
        let hidden = [(Some(tree), "."), (home, "~")]
            .into_iter()
            .filter_map(|(path, shown)| Some((path?.to_string_lossy().into_owned(), shown)))
            .filter(|(path, _)| path.len() > 1)
            .collect();
        Hidden(hidden)
    }

    pub fn hide(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (path, shown)| {
            text.replace(path, shown)
        })
    }
}

#[derive(Debug, Clone)]
pub struct Observed {
    command: String,
    hidden: Hidden,
    gate_passed: Option<String>,
    people: Option<tracker::IssuePeople>,
    rounds: Vec<Vec<Observation>>,
}

impl Observed {
    pub fn begin(command: String, tree: &Path) -> Observed {
        Observed::hiding(command, Hidden::of(tree))
    }

    fn hiding(command: String, hidden: Hidden) -> Observed {
        Observed {
            command,
            hidden,
            gate_passed: None,
            people: None,
            rounds: Vec::new(),
        }
    }

    pub fn with_issue_people(mut self, people: Option<tracker::IssuePeople>) -> Self {
        self.people = people;
        self
    }

    pub fn gated_with(&mut self, command: String) {
        self.command = command;
    }

    pub fn begin_round(&mut self) {
        self.rounds.push(Vec::new());
    }

    pub fn note(&mut self, observation: Observation) {
        self.note_in(self.rounds.len().saturating_sub(1), observation);
    }

    fn note_in(&mut self, round: usize, observation: Observation) {
        let observation = Observation {
            detail: self.hidden.hide(&observation.detail),
            ..observation
        };
        match self.rounds.get_mut(round) {
            Some(round) => round.push(observation),
            None => self.rounds.push(vec![observation]),
        }
    }

    pub fn gate(&mut self, commit: &str, verdict: &Verdict) {
        let (judgement, detail) = match verdict {
            Verdict::Pass(checked) => (
                Judgement::Pass,
                checked
                    .red_at_base()
                    .iter()
                    .map(wf::RedAtBase::describe)
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Verdict::Fail(findings) => (
                Judgement::Fail,
                format!("{}\n{}", findings.why, findings.output()),
            ),
            Verdict::NoVerdict { why, .. } => (Judgement::NoVerdict, why.clone()),
        };
        if let Verdict::Pass(checked) = verdict {
            let command = &self.command;
            self.gate_passed = Some(if checked.red_at_base().is_empty() {
                format!("`{command}` passed on `{commit}`.")
            } else {
                format!(
                    "`{command}` fails on `{commit}`. The gate passed that commit because the base fails too, as the last round says."
                )
            });
        }
        self.note(Observation {
            name: format!("The gate, `{}`,", self.command),
            commit: commit.to_owned(),
            judgement,
            detail,
        });
    }

    pub fn acceptance(&mut self, commit: &str, command: &str, answer: &Judged) {
        let (judgement, detail) = match answer {
            Judged::Pass => (
                Judgement::Pass,
                "the command passes on the candidate and fails without the change",
            ),
            Judged::Fail { why, .. } => (Judgement::Fail, why.as_str()),
            Judged::NoVerdict { why } => (Judgement::NoVerdict, why.as_str()),
        };
        self.note(Observation {
            name: String::from("Acceptance"),
            commit: commit.to_owned(),
            judgement,
            detail: format!("{command}\n{detail}"),
        });
    }

    pub fn proof(&mut self, commit: &str, proof: &Proof) {
        let (judgement, detail) = match &proof.judged {
            Judged::Pass => (Judgement::Pass, proof.table.clone()),
            Judged::Fail { .. } => (Judgement::Fail, proof.table.clone()),
            Judged::NoVerdict { why } => (Judgement::NoVerdict, format!("{why}\n{}", proof.table)),
        };
        self.note(Observation {
            name: format!("The proof `{}`", proof.name),
            commit: commit.to_owned(),
            judgement,
            detail,
        });
    }

    pub fn judge_changes(&mut self, commit: &str, changes: &JudgeChanges) {
        self.note(Observation {
            name: String::from("What the candidate changed in its judge"),
            commit: commit.to_owned(),
            judgement: Judgement::OnlyListed,
            detail: changes.to_text(),
        });
    }

    pub fn review(&mut self, commit: &str, reviewed: &Reviewed) {
        let (judgement, detail) = match reviewed {
            Reviewed::Pass { report } => (Judgement::Pass, report),
            Reviewed::Fix { findings } | Reviewed::AnotherApproach { why: findings } => {
                (Judgement::Fail, findings)
            }
            Reviewed::NoVerdict { why } => (Judgement::NoVerdict, why),
        };
        self.note(Observation {
            name: REVIEW.to_owned(),
            commit: commit.to_owned(),
            judgement,
            detail: detail.clone(),
        });
    }

    pub fn since_review(&mut self, since: &SinceReview) {
        let observation = Observation {
            name: String::from("The proof `new-tests`, counted from this review,"),
            commit: since.commit.clone(),
            judgement: Judgement::Answers(since.answer()),
            detail: since.detail(),
        };
        let reviewed_in = self.rounds.iter().rposition(|round| {
            round
                .iter()
                .any(|seen| seen.name == REVIEW && seen.commit == since.reviewed)
        });
        match reviewed_in {
            Some(round) => self.note_in(round, observation),
            None => self.note(observation),
        }
    }

    pub fn below(&self, said: &str) -> String {
        let gate = self
            .gate_passed
            .clone()
            .unwrap_or_else(|| format!("`{}` has passed on no commit.", self.command));
        let mut parts = vec![said.to_owned(), HEADING.to_owned()];
        if let Some(people) = &self.people {
            parts.push(format!(
                "Asked by: {}  \nApproved by: {}",
                people.asked_by, people.approved_by
            ));
        }
        parts.extend([gate, FROM.to_owned()]);
        for (index, round) in self.rounds.iter().enumerate() {
            parts.push(format!("### Round {}", index + 1));
            parts.extend(round.iter().map(Observation::to_markdown));
        }
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use wf::Findings;

    use super::*;

    fn observed() -> Observed {
        Observed::hiding(
            crate::check().command.join(" "),
            Hidden::with_home(Path::new("/made/up/tree"), Some(Path::new("/made/up"))),
        )
    }

    #[test]
    fn only_recorded_issue_people_are_shown_and_neither_is_mentioned() {
        assert!(!observed().below("Done").contains("Asked by"));
        let body = observed()
            .with_issue_people(Some(tracker::IssuePeople {
                asked_by: "reporter".into(),
                approved_by: "maintainer".into(),
            }))
            .below("Done");
        let (_, observed) = body.split_once(HEADING).unwrap();
        assert!(observed.contains("Asked by: reporter"), "{observed}");
        assert!(observed.contains("Approved by: maintainer"), "{observed}");
        assert!(!observed.contains('@'), "{observed}");
    }

    #[test]
    fn an_observation_with_no_verdict_is_printed_as_no_verdict() {
        let mut observed = observed();
        observed.begin_round();
        observed.gate(
            "c1",
            &Verdict::NoVerdict {
                check: String::from("xtask_check"),
                why: String::from("could not run: exit 75"),
            },
        );
        observed.review(
            "c1",
            &Reviewed::NoVerdict {
                why: String::from("the reviewer fell silent"),
            },
        );
        let body = observed.below("I did it.");
        for line in [
            "`cargo xtask check` has passed on no commit.",
            "**The gate, `cargo xtask check`,** on `c1`: no verdict\n\n```text\ncould not run: exit 75\n```",
            "**The review** on `c1`: no verdict\n\n```text\nthe reviewer fell silent\n```",
        ] {
            assert!(body.contains(line), "{line} is missing from:\n{body}");
        }
        assert!(!body.contains(": passed"), "{body}");
    }

    #[test]
    fn a_gate_failure_shows_its_reason_and_the_end_of_its_output_without_the_machines_paths() {
        let mut observed = observed();
        observed.begin_round();
        observed.gate(
            "c1",
            &Verdict::Fail(Findings {
                check: String::from("xtask_check"),
                exit: Some(1),
                why: String::from("exit 1"),
                what_failed: None,
                output_tail: String::from(
                    "at /made/up/tree/src/lib.rs\nin /made/up/.cargo\nError: no\n",
                ),
            }),
        );
        let body = observed.below("I did it.");
        assert!(
            body.ends_with(
                "`c1`: failed\n\n```text\nexit 1\nat ./src/lib.rs\nin ~/.cargo\nError: no\n```"
            ),
            "{body}"
        );
    }

    #[test]
    fn what_a_fix_added_is_told_in_the_round_whose_review_asked_for_it() {
        let mut observed = observed();
        for commit in ["c1", "c2"] {
            observed.begin_round();
            observed.review(
                commit,
                &Reviewed::Fix {
                    findings: format!("found in {commit}"),
                },
            );
        }
        observed.begin_round();
        for (reviewed, judged) in [
            ("c1", Judged::Pass),
            (
                "c2",
                Judged::NoVerdict {
                    why: String::from("exit 75"),
                },
            ),
        ] {
            observed.since_review(&SinceReview {
                reviewed: reviewed.to_owned(),
                commit: String::from("c3"),
                proof: Proof {
                    name: "new-tests",
                    judged,
                    table: String::new(),
                },
            });
        }
        let body = observed.below("I did it.");
        for beside in [
            "found in c1\n```\n\n**The proof `new-tests`, counted from this review,** on `c3`: a test added since the review fails on the code it read",
            "found in c2\n```\n\n**The proof `new-tests`, counted from this review,** on `c3`: no verdict\n\n```text\nexit 75\n```",
        ] {
            assert!(body.contains(beside), "{beside} is missing from:\n{body}");
        }
        assert!(body.ends_with("### Round 3"), "{body}");
    }

    #[test]
    fn a_long_detail_says_how_much_of_it_was_left_out() {
        let mut observed = observed();
        observed.review(
            "c1",
            &Reviewed::Fix {
                findings: "é".repeat(MOST_CHARS + 5),
            },
        );
        let body = observed.below("I did it.");
        assert!(body.contains("(5 more characters left out)"), "{body}");
        assert_eq!(body.matches('é').count(), MOST_CHARS);
    }
}
