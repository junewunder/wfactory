use jiff::{SignedDuration, Timestamp};

use super::{Bound, MergedChange, MergedChanges, PerMergedChange, Spending, Whose};
use crate::figures::grouped;

const SHORT_COMMIT: usize = 9;

fn day(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d").to_string()
}

fn how_many(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn time_in_words(seconds: u64) -> String {
    let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
    format!("{:#}", SignedDuration::from_secs(seconds))
}

fn figures(used: &Spending, before: &str) -> [String; 5] {
    let tokens = |tokens: u64| format!("{before}{}", grouped(tokens));
    [
        tokens(used.tokens),
        tokens(used.each.input_tokens),
        tokens(used.each.cached_input_tokens),
        tokens(used.each.output_tokens),
        format!("{before}{}", time_in_words(used.seconds_without_long_gaps)),
    ]
}

fn before(at_least: bool, is_an_estimate: bool) -> &'static str {
    match (at_least, is_an_estimate) {
        (true, true) => "at least about ",
        (true, false) => "at least ",
        (false, true) => "about ",
        (false, false) => "",
    }
}

impl Bound {
    fn before(self) -> &'static str {
        match self {
            Bound::Exact => "",
            Bound::AtLeast => "at least ",
            Bound::Unsure => "around ",
        }
    }
}

impl Whose {
    fn sessions(self) -> &'static str {
        match self {
            Whose::People => "sessions someone opened",
            Whose::Lanes => "sessions of lanes",
            Whose::Both => "sessions someone opened and those of lanes",
        }
    }
}

impl PerMergedChange {
    fn human(&self) -> String {
        let before = self.bound.before();
        let tokens = |tokens: u64| format!("{before}{}", grouped(tokens));
        format!(
            "per merged change: {before}{} {}, {} tokens (in {}, cached {}, out {}) and {before}{}",
            self.sessions,
            if self.sessions == 1.0 {
                "session"
            } else {
                "sessions"
            },
            tokens(self.tokens),
            tokens(self.input_tokens),
            tokens(self.cached_input_tokens),
            tokens(self.output_tokens),
            time_in_words(self.seconds_without_long_gaps),
        )
    }
}

impl MergedChange {
    fn name(&self) -> String {
        self.title.clone().unwrap_or_else(|| {
            let number = self.pull_request.unwrap_or_default();
            format!("pull request #{number}, not fetched here yet")
        })
    }

    fn row(&self) -> Vec<String> {
        let commit = self
            .commit
            .as_deref()
            .map_or("-", |commit| commit.get(..SHORT_COMMIT).unwrap_or(commit));
        let figures = self.used.map_or_else(
            || std::array::from_fn(|_| String::from("unknown")),
            |used| figures(&used, before(used.each.at_least, self.is_an_estimate)),
        );
        let sessions = match self.sessions.len() {
            0 => String::from("not known"),
            sessions => sessions.to_string(),
        };
        [day(self.landed), commit.to_owned(), sessions]
            .into_iter()
            .chain(figures)
            .chain([self.name()])
            .collect()
    }
}

impl MergedChanges {
    fn headline(&self) -> String {
        let since = self.since.strftime("%Y-%m-%d %H:%M UTC").to_string();
        self.per_merged_change.as_ref().map_or_else(
            || {
                format!(
                    "no change merged on {} since {since} by the {}, so nothing can be given per merged change",
                    self.of,
                    self.by.sessions()
                )
            },
            |per_change| {
                format!(
                    "{}\n\nEverything the {} spent since {since}, divided by {} on {}",
                    per_change.human(),
                    self.by.sessions(),
                    how_many(self.changes.len(), "change merged", "changes merged"),
                    self.of,
                )
            },
        )
    }

    fn table_of_changes(&self, limit: usize) -> String {
        let header = [
            "MERGED", "COMMIT", "SESSIONS", "TOKENS", "IN", "CACHED", "OUT", "TIME", "CHANGE",
        ];
        let mut rows = vec![header.map(String::from).to_vec()];
        rows.extend(self.changes.iter().take(limit).map(MergedChange::row));
        format!(
            "{}{}",
            wf::table(&rows),
            facts::and_more(self.changes.len(), limit)
        )
    }

    fn table_of_outcomes(&self) -> String {
        let header = [
            "SESSIONS",
            "TOKENS",
            "IN",
            "CACHED",
            "OUT",
            "TIME",
            "WHAT CAME OF THEM",
        ];
        let mut rows = vec![header.map(String::from).to_vec()];
        let of = &self.by_outcome;
        for (name, spent) in [
            ("led to a merged change", &of.led_to_a_change),
            (
                "edited, and no merged change came of it",
                &of.edited_and_led_to_none,
            ),
            (
                "edited only before the period, so what came of it is not looked for",
                &of.edited_only_before_the_period,
            ),
            ("edited nothing", &of.edited_nothing),
            ("everything spent", &self.spent),
        ] {
            let figures = figures(spent, before(spent.each.at_least, false));
            let sessions = std::iter::once(spent.sessions.to_string());
            rows.push(sessions.chain(figures).chain([name.to_owned()]).collect());
        }
        wf::table(&rows)
    }

    fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.changes.iter().any(|change| change.is_an_estimate) {
            notes.push(String::from(
                "about: an estimate. A session that led to several changes is split evenly between them, and counts once in everything spent",
            ));
        }
        let unknown = (self.changes.iter())
            .filter(|change| change.sessions.is_empty())
            .count();
        if unknown > 0 {
            notes.push(format!(
                "{} no session that can be found here: counted as merged, and what was spent on it is missing",
                how_many(unknown, "change has", "changes have")
            ));
        }
        if self.sessions_not_read > 0 {
            notes.push(format!(
                "{} of the period could not be read, as the transcript was deleted, was forgotten on request or is in a folder not read here, which --transcripts DIR adds: what was spent there is missing",
                how_many(self.sessions_not_read, "session", "sessions")
            ));
        }
        if self.sessions_that_ended_before_the_period > 0 {
            notes.push(format!(
                "{} that led to these changes ended before the period: counted with the change, and not in everything spent",
                how_many(
                    self.sessions_that_ended_before_the_period,
                    "session",
                    "sessions"
                )
            ));
        }
        if self.changes_only_others_made > 0 {
            notes.push(format!(
                "{} left out: made only by {}. --by both has them",
                how_many(self.changes_only_others_made, "change", "changes"),
                match self.by {
                    Whose::Lanes => Whose::People.sessions(),
                    Whose::People | Whose::Both => Whose::Lanes.sessions(),
                }
            ));
        }
        if let Some(why) = &self.github_not_read {
            notes.push(format!(
                "GitHub could not be read, so these changes are from git alone, as last fetched. Changes merged since are missing, and sessions that made one may be listed as leading to none, so a figure per change can be too high. {why}"
            ));
        }
        if self.history_is_cut_short {
            notes.push(String::from(
                "This clone is shallow, so changes before its first commit are missing and a figure per change can be too high: git fetch --unshallow gets them",
            ));
        }
        notes
    }

    pub fn human(&self, limit: usize) -> String {
        let mut words = vec![self.headline()];
        if !self.changes.is_empty() {
            words.push(self.table_of_changes(limit));
        }
        words.push(self.table_of_outcomes());
        let notes = self.notes();
        if !notes.is_empty() {
            words.push(notes.join("\n"));
        }
        words.join("\n\n")
    }
}
