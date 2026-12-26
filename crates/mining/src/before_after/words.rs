use std::collections::BTreeMap;

use facts::harness::{Change, short};

use super::weigh::{
    Alike, CannotTell, Counts, Differs, FEWEST_ON_EACH_SIDE, NotCounted, Other, Value, Verdict,
    Weighed,
};
use super::{Looked, Report};
use crate::change::percent;
use crate::offered::counted;

const MOST_KINDS: usize = 4;
const BEFORE: &str = "before";

fn listed(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

pub(super) fn after(change: Change) -> &'static str {
    match change {
        Change::Added | Change::StoodBefore => "with it",
        Change::Changed => "since it changed",
        Change::Removed => "without it",
    }
}

impl Value {
    fn in_words(self, counts: Counts) -> String {
        let Some(value) = self.value else {
            return String::from("no session");
        };
        match counts {
            Counts::SessionsWithIt => format!(
                "{value:.0} of {} ({})",
                counted(self.sessions, "session"),
                percent(value / self.sessions as f64)
            ),
            Counts::MedianOfASession => {
                format!("median {value:.0} in {}", counted(self.sessions, "session"))
            }
        }
    }
}

fn sides(before: usize, after: usize, with: &str) -> String {
    format!("{before} {BEFORE}, {after} {with}")
}

impl CannotTell {
    pub(super) fn in_words(&self, with: &str) -> String {
        match self {
            CannotTell::TooFewSessions { before, after } => format!(
                "too few sessions: {}, and each side needs {FEWEST_ON_EACH_SIDE}",
                sides(*before, *after, with)
            ),
            CannotTell::TooFewOfOneModel { before, after } => format!(
                "too few sessions of a model that ran on both sides: {}, and each side needs {FEWEST_ON_EACH_SIDE} that can be compared",
                sides(*before, *after, with)
            ),
            CannotTell::ChangedToo { what } => {
                let what: Vec<&str> = what.iter().map(|other| other.in_words()).collect();
                format!("{} changed too", listed(&what))
            }
        }
    }
}

fn kinds(counted: &BTreeMap<String, usize>) -> String {
    let mut most: Vec<(&String, &usize)> = counted.iter().collect();
    most.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    let mut words: Vec<String> = most
        .iter()
        .take(MOST_KINDS)
        .map(|(kind, count)| format!("{kind} ({count})"))
        .collect();
    let left = most.len().saturating_sub(MOST_KINDS);
    if left > 0 {
        words.push(format!("{left} more"));
    }
    words.join(", ")
}

impl Differs {
    fn in_words(&self, with: &str) -> String {
        format!(
            "  {} by sessions: {BEFORE} {}; {with} {}",
            self.what.as_str(),
            kinds(&self.before),
            kinds(&self.after)
        )
    }
}

impl Alike {
    fn in_words(&self, counts: Counts, with: &str) -> String {
        let what: Vec<&str> = self.what.values().map(String::as_str).collect();
        format!(
            "    {}: {BEFORE} {}; {with} {}",
            what.join(", "),
            self.before.in_words(counts),
            self.after.in_words(counts)
        )
    }
}

impl NotCounted {
    fn in_words(&self, with: &str) -> String {
        format!(
            "  not counted, {}: {}",
            sides(self.before, self.after, with),
            self.why
        )
    }
}

impl Weighed {
    fn verdict_in_words(&self, with: &str) -> String {
        let chance = self.chance_if_unchanged.map_or_else(String::new, |chance| {
            format!(
                " (chance of so large a difference if nothing had changed: {})",
                percent(chance)
            )
        });
        match &self.verdict {
            Verdict::Better => format!("better{chance}"),
            Verdict::Worse => format!("worse{chance}"),
            Verdict::CannotTell(why) => format!("cannot tell: {}", why.in_words(with)),
            Verdict::NoClearDifference => match self.sessions_that_would_show_it {
                Some(needed) => format!(
                    "no clear difference: about {needed} sessions, split as these {} are, would show one of this size{chance}",
                    self.before.sessions + self.after.sessions
                ),
                None => String::from("no clear difference: the two sides are the same"),
            },
        }
    }

    fn in_words(&self, with: &str) -> Vec<String> {
        let mut lines = vec![
            format!("  {BEFORE}: {}", self.before.in_words(self.counts)),
            format!("  {with}: {}", self.after.in_words(self.counts)),
        ];
        if !self.alike.is_empty() {
            let within: Vec<&str> = self
                .compared_within_each
                .iter()
                .map(|other| other.as_str())
                .collect();
            lines.push(format!("  compared within each {}:", listed(&within)));
            let alike = self.alike.iter();
            lines.extend(alike.map(|alike| alike.in_words(self.counts, with)));
        }
        lines.extend(self.differs.iter().map(|differs| differs.in_words(with)));
        lines.extend(self.not_counted.iter().map(|not| not.in_words(with)));
        lines.extend(self.not_known.iter().map(|not| {
            let what = match not.what {
                Other::Size => "number of edits",
                what => what.as_str(),
            };
            format!(
                "  counted though the {what} is unknown: {}",
                counted(not.sessions, "session")
            )
        }));
        lines.push(format!("  verdict: {}", self.verdict_in_words(with)));
        lines
    }
}

impl Looked {
    fn in_words(&self, with: &str) -> String {
        let mut lines = vec![self.measure.clone()];
        lines.extend(self.weighed.in_words(with));
        lines.join("\n")
    }
}

impl Report {
    pub fn in_words(&self) -> String {
        let with = after(self.change);
        let changed = match self.change {
            Change::Added | Change::StoodBefore => "added",
            Change::Changed => "changed",
            Change::Removed => "removed",
        };
        let mut lines = vec![
            format!(
                "{} ({}), {changed} {:.0} by {} on {}",
                self.piece,
                self.kind,
                self.at,
                short(&self.commit),
                self.branch
            ),
            format!(
                "{} since {:.0}: {}, {} on neither side",
                counted(self.sessions, "session"),
                self.since,
                sides(self.sessions_before, self.sessions_after, with),
                self.sessions - self.sessions_before - self.sessions_after
            ),
        ];
        lines.extend(
            self.on_neither_side
                .iter()
                .map(|(why, sessions)| format!("  {}: {why}", counted(*sessions, "session"))),
        );
        if self.sessions_derived_another_way > 0 {
            lines.push(format!(
                "{} with facts derived another way than the rest, which may not compare: the transcript was deleted since",
                counted(self.sessions_derived_another_way, "session")
            ));
        }
        if self.history_is_cut_short {
            lines.push(String::from("this clone is shallow, so what its first commit holds counts as added there: git fetch --unshallow gets the rest"));
        }
        let now = self.looked.len();
        let in_all = self.measures_looked_at;
        lines.push(match in_all {
            1 => String::from("measures looked at for this change, in all: 1"),
            _ => format!(
                "measures looked at for this change, in all: {in_all}, of them {now} now. The more are looked at, the likelier one differs by chance alone"
            ),
        });
        let mut blocks = vec![lines.join("\n")];
        blocks.extend(self.looked.iter().map(|looked| looked.in_words(with)));
        blocks.join("\n\n")
    }
}
