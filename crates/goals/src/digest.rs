use serde::Serialize;

use crate::owner_needs::{Choice, OpenQuestion, ToRequeue, answer_command, counted};
use crate::progress::Furthest;
use crate::report::{GoalReport, Report};

const MOST_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Digest {
    pub text: String,
    pub options_left_out: bool,
    pub stuck_left_out: usize,
    pub goals_left_out: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Options {
    Shown,
    LeftOut,
}

impl Choice {
    fn digested(&self) -> String {
        let default = if self.default { " (the default)" } else { "" };
        format!("  {}: {}{default}", self.key, self.label)
    }
}

impl OpenQuestion {
    fn digested(&self, factory: &str, options: Options) -> Vec<String> {
        let answer = answer_command(factory, self.question.id());
        let command = if self.options.is_empty() {
            format!("  `{answer} --note \"\"`")
        } else {
            format!("  `{answer} OPTION --note \"Chosen\"`")
        };
        let mut lines = vec![format!("- {}", self.question)];
        if options == Options::Shown {
            lines.extend(self.options.iter().map(Choice::digested));
        }
        lines.push(command);
        lines
    }
}

impl ToRequeue {
    fn digested(&self) -> String {
        format!(
            "- {}: stuck. {}\n  `{}`",
            self.unit,
            self.why.brief(),
            self.command
        )
    }
}

impl GoalReport {
    fn digested(&self) -> String {
        let goal = &self.what_you_asked_for.goal;
        let works = &self.what_you_can_do_now;
        let uncertain = &self.what_remains_uncertain;
        let active = works
            .iter()
            .filter(|issue| issue.state == Furthest::Active)
            .count();
        let may_be_active = uncertain
            .issues
            .iter()
            .filter(|issue| issue.landed.is_some())
            .count();
        let landed = works.len() + may_be_active;
        let issues = works.len() + uncertain.issues.len();
        let noun = if issues == 1 { "issue" } else { "issues" };
        let unsure = match may_be_active {
            0 => String::new(),
            count => format!(", {count} may be active"),
        };
        let point = uncertain
            .points()
            .find(|(about, _)| *about != goal)
            .map(|(about, said)| format!("{about}: {said}"))
            .or_else(|| uncertain.points().next().map(|(_, said)| said))
            .map_or_else(
                || String::from("Nothing uncertain"),
                |point| format!("Uncertain: {point}"),
            );
        format!("- {goal}: {landed} of {issues} {noun} landed, {active} active{unsure}. {point}")
    }
}

impl Report {
    pub fn digest(&self, factory: &str) -> Digest {
        let stuck = self.needs_the_owner.stuck.iter().map(ToRequeue::digested);
        let goals = self.goals.iter().enumerate().map(|(nth, goal)| {
            let line = goal.digested();
            if nth == 0 {
                format!("\n{}\n{line}", self.goals_heading())
            } else {
                line
            }
        });
        let rest: Vec<String> = stuck.chain(goals).collect();
        self.fitted(factory, Options::Shown, &rest)
            .or_else(|| self.fitted(factory, Options::LeftOut, &rest))
            .unwrap_or_else(|| self.with_the_first(0, factory, Options::LeftOut, &rest))
    }

    fn fitted(&self, factory: &str, options: Options, rest: &[String]) -> Option<Digest> {
        let most = rest
            .iter()
            .scan(0, |chars, entry| {
                *chars += entry.chars().count();
                Some(*chars)
            })
            .take_while(|chars| *chars <= MOST_CHARS)
            .count();
        (0..=most)
            .rev()
            .map(|kept| self.with_the_first(kept, factory, options, rest))
            .find(|digest| digest.text.chars().count() <= MOST_CHARS)
    }

    fn with_the_first(
        &self,
        kept: usize,
        factory: &str,
        options: Options,
        rest: &[String],
    ) -> Digest {
        let needs = &self.needs_the_owner;
        let with_options = needs
            .questions
            .iter()
            .filter(|question| !question.options.is_empty())
            .count();
        let stuck_left_out = needs.stuck.len().saturating_sub(kept);
        let goals_left_out = rest.len() - kept - stuck_left_out;
        let options_left_out = options == Options::LeftOut && with_options > 0;
        let mut lines = vec![needs.heading()];
        lines.extend(
            needs
                .questions
                .iter()
                .flat_map(|question| question.digested(factory, options)),
        );
        lines.extend(rest.iter().take(kept).cloned());
        let left_out: Vec<String> = [
            options_left_out
                .then(|| counted(with_options, "question"))
                .flatten()
                .map(|questions| format!("the options of {questions}")),
            counted(stuck_left_out, "stuck unit"),
            counted(goals_left_out, "goal"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !left_out.is_empty() {
            lines.push(format!(
                "\nLeft out: {}. `{factory} goals report` shows everything",
                left_out.join(", ")
            ));
        }
        Digest {
            text: lines.join("\n"),
            options_left_out,
            stuck_left_out,
            goals_left_out,
        }
    }
}
