use repo_checks::{Asked, Doubt, NotRead, Offered, Unrun, Verdict, What};
use serde::Serialize;

use crate::check_by_eye::in_one_line;
use crate::needed_checks::ChangeHere;
use crate::owner::OwnerScope;
use crate::{Error, Repo};

const STEPS_SAID: usize = 20;
const LETTERS_OF_A_STEP: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftToCi {
    step: String,
    because: String,
}

impl LeftToCi {
    pub fn new(step: &str, because: &str) -> Result<LeftToCi, Error> {
        let left = LeftToCi {
            step: in_one_line(step),
            because: in_one_line(because),
        };
        let needs = if left.step.is_empty() {
            "the step's name, command or action"
        } else if left.because.is_empty() {
            "the reason CI alone runs it"
        } else {
            return Ok(left);
        };
        Err(Error::LeftToCiLacks {
            step: left.step,
            needs,
        })
    }

    pub fn step(&self) -> &str {
        &self.step
    }

    pub fn because(&self) -> &str {
        &self.because
    }

    fn is(&self, step: &Unrun) -> bool {
        let is_named = step
            .name
            .as_ref()
            .is_some_and(|name| in_one_line(name) == self.step);
        is_named
            || match &step.what {
                What::Command { command, .. } => in_one_line(command) == self.step,
                What::Action { action } => {
                    *action == self.step
                        || action
                            .split_once('@')
                            .is_some_and(|(name, _)| name == self.step)
                }
            }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OfCi {
    pub steps: Vec<Unrun>,
    pub left_to_ci: usize,
    pub not_read: Vec<NotRead>,
    pub unread: Option<String>,
}

impl OfCi {
    pub fn says_nothing(&self) -> bool {
        *self == OfCi::default()
    }

    pub(crate) fn in_words(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.steps.is_empty() {
            lines.push(String::from(
                "CI runs these steps on this change, and no check here is known to run them:",
            ));
            lines.extend(self.steps.iter().take(STEPS_SAID).map(step_in_words));
            if self.steps.len() > STEPS_SAID {
                lines.push(format!(
                    "- and {} more, which needed-checks --json lists",
                    self.steps.len() - STEPS_SAID
                ));
            }
        }
        if self.left_to_ci > 0 {
            lines.push(format!(
                "Steps of CI on this change that the factory knows of and leaves to CI: {}.",
                self.left_to_ci
            ));
        }
        lines.extend(self.not_read.iter().map(|not| {
            format!(
                "What CI runs by {} cannot be told: {}.",
                not.file,
                in_one_line(&not.error).trim_end_matches('.')
            )
        }));
        lines.extend(
            self.unread
                .iter()
                .map(|why| format!("What CI runs on this change cannot be told: {why}.")),
        );
        lines
    }
}

fn cut(text: &str) -> String {
    let text = in_one_line(text);
    match text.char_indices().nth(LETTERS_OF_A_STEP) {
        Some((at, _)) => format!("{}\u{2026}", &text[..at]),
        None => text,
    }
}

fn step_in_words(step: &Unrun) -> String {
    let what = match (&step.name, &step.what) {
        (Some(name), _) => cut(name),
        (None, What::Command { command, .. }) => cut(command),
        (None, What::Action { action }) => cut(action),
    };
    let mut said = vec![format!(
        "- {what} (job {}, {}): {}.",
        cut(&step.job),
        step.file,
        verdict_in_words(&step.verdict)
    )];
    if !step.because.is_empty() {
        let because: Vec<String> = step.because.iter().map(ToString::to_string).collect();
        let runs_here = match step.runs_here {
            repo_checks::RunsHere::No => "It cannot run here as CI runs it",
            _ => "It may not run here as CI runs it",
        };
        said.push(format!("{runs_here}: {}.", because.join("; ")));
    }
    if !step.conditions.is_empty() {
        let conditions: Vec<String> = step.conditions.iter().map(|words| cut(words)).collect();
        said.push(format!("CI runs it only if {}.", conditions.join(" and ")));
    }
    if let Some(by_hand) = &step.by_hand {
        said.push(format!("By hand: {by_hand}"));
    }
    said.join(" ")
}

fn verdict_in_words(verdict: &Verdict) -> String {
    match verdict {
        Verdict::RunByNone { only } if only.is_empty() => String::from("no check here runs it"),
        Verdict::RunByNone { only } => {
            let only: Vec<String> = only.iter().map(|command| cut(command)).collect();
            format!("no check here runs its part {}", only.join(", "))
        }
        Verdict::CannotTell { doubts } => {
            let doubts: Vec<String> = doubts.iter().map(doubt_in_words).collect();
            format!(
                "cannot tell whether a check here runs it, since {}",
                doubts.join("; ")
            )
        }
        Verdict::RunOnlyOnThisSystem { checks, not_on } => {
            let not_on: Vec<String> = not_on.iter().map(ToString::to_string).collect();
            format!(
                "{} runs it here, and CI also runs it on {}",
                checks.join(" and "),
                not_on.join(" and ")
            )
        }
    }
}

fn doubt_in_words(doubt: &Doubt) -> String {
    match doubt {
        Doubt::MayLoseItsFailure { check, runs } => format!(
            "{check} runs {}, and may skip it or pass when it fails",
            cut(runs)
        ),
        Doubt::KnownOnlyWhenItRuns { check, runs } => format!(
            "{check} runs {}, which holds a value known only when it runs",
            cut(runs)
        ),
        Doubt::RunsItOtherwise { check, runs } => format!(
            "{check} runs {}, with other words or settings or in another folder",
            cut(runs)
        ),
        Doubt::CannotFollow { check, runs } => {
            format!(
                "{check} runs {}, and what that runs cannot be followed",
                cut(runs)
            )
        }
        Doubt::PartNotFollowed { runs } => {
            format!("what its part {} runs cannot be followed", cut(runs))
        }
        Doubt::ActionNotRead => String::from("what its action runs was not read"),
        Doubt::StepsNotRead { because } => format!("its steps were not read: {because}"),
    }
}

impl OwnerScope {
    pub(crate) fn of_ci(&self, repo: &Repo, change: &ChangeHere) -> OfCi {
        if change.changed.is_empty() {
            return OfCi::default();
        }
        let offered: Vec<Offered<'_>> = self
            .may_run
            .iter()
            .map(|check| Offered {
                check: &check.run.name,
                command: &check.run.command,
            })
            .collect();
        let asked = Asked {
            offered: &offered,
            changed: &change.changed,
            base: &repo.branch,
        };
        match repo_checks::not_run_by(&self.checkout, &asked) {
            Ok(found) => {
                let (left, steps): (Vec<Unrun>, Vec<Unrun>) = found
                    .steps
                    .into_iter()
                    .partition(|step| self.left_to_ci.iter().any(|known| known.is(step)));
                OfCi {
                    steps,
                    left_to_ci: left.len(),
                    not_read: found.not_read,
                    unread: None,
                }
            }
            Err(error) => OfCi {
                unread: Some(in_one_line(&format!("{error:#}"))),
                ..OfCi::default()
            },
        }
    }
}
