use lane::Trusted;
use serde::{Deserialize, Serialize};

use crate::change::moved_on::OfDescription;
use crate::reading::{Account, Check, Read, Review, Thread};
use crate::text::one_line;

pub const SOMEONE: &str = "someone";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "who", rename_all = "snake_case")]
pub enum Turn {
    Author { name: Option<String> },
    Reviewer { names: Vec<String> },
    Check { name: Option<String> },
}

impl Turn {
    pub(crate) fn human(&self) -> String {
        match self {
            Turn::Author { name: Some(name) } => format!("the author, {name}"),
            Turn::Author { name: None } => String::from("the author"),
            Turn::Reviewer { names } if names.is_empty() => String::from("a reviewer"),
            Turn::Reviewer { names } if names.len() == 1 => {
                format!("the reviewer {}", names.join(""))
            }
            Turn::Reviewer { names } => format!("one of the reviewers {}", names.join(", ")),
            Turn::Check { name: Some(name) } => format!("the check {name}"),
            Turn::Check { name: None } => String::from("a check"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    Draft,
    Conflict,
    Behind,
    Check,
    ChangesAsked,
    Review,
    Thread,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    #[serde(skip)]
    pub(crate) id: String,
    pub way: Way,
    pub turn: Turn,
    pub what: String,
    pub url: Option<String>,
}

impl Line {
    pub(crate) fn human(&self) -> String {
        let url = self.url.as_ref().map(|url| format!(" {url}"));
        format!(
            "- {}: {}{}",
            self.turn.human(),
            self.what,
            url.unwrap_or_default()
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub titles: usize,
    pub check_and_file_names: usize,
    pub threads: usize,
}

impl LeftOut {
    pub(crate) fn human(&self) -> Option<String> {
        let counted: Vec<String> = [
            (self.titles, "title"),
            (self.check_and_file_names, "name of a check or file"),
            (self.threads, "text of a thread"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} × {what}"))
        .collect();
        (!counted.is_empty()).then(|| {
            format!(
                "Left out, since accounts this factory does not read wrote it: {}",
                counted.join(", ")
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    pub state: String,
    pub head: String,
    pub in_the_way: Vec<Line>,
    pub not_in_the_way: Vec<Line>,
    pub not_known: Vec<String>,
    pub description: Option<OfDescription>,
    pub left_out: LeftOut,
}

impl Shown {
    pub fn is_open(&self) -> bool {
        self.state == "OPEN"
    }

    pub fn is_clear(&self) -> bool {
        self.in_the_way.is_empty() && self.not_known.is_empty()
    }

    pub fn failed_required_checks(&self) -> impl Iterator<Item = &Line> {
        self.in_the_way
            .iter()
            .filter(|line| line.way == Way::Check && matches!(line.turn, Turn::Author { .. }))
    }

    pub fn human(&self) -> String {
        let title = self.title.as_ref().map(|title| format!(" ({title})"));
        let heading = format!("#{}{}", self.number, title.unwrap_or_default());
        let says = match (
            self.state.as_str(),
            self.in_the_way.len(),
            self.not_known.is_empty(),
        ) {
            ("OPEN", 0, true) => String::from("nothing keeps it from merging"),
            ("OPEN", 0, false) => {
                String::from("nothing found that keeps it from merging, but not all is known")
            }
            ("OPEN", 1, _) => String::from("1 thing keeps it from merging"),
            ("OPEN", many, _) => format!("{many} things keep it from merging"),
            (state, _, _) => format!("it is {} already", state.to_lowercase()),
        };
        let mut lines = vec![format!("{heading}: {says}. {}", self.url)];
        lines.extend(self.in_the_way.iter().map(Line::human));
        if !self.not_in_the_way.is_empty() {
            lines.push(String::from("Not in the way:"));
            lines.extend(self.not_in_the_way.iter().map(Line::human));
        }
        if !self.not_known.is_empty() {
            lines.push(String::from("Not known:"));
            lines.extend(self.not_known.iter().map(|what| format!("- {what}")));
        }
        lines.extend(self.description.as_ref().map(OfDescription::human));
        lines.extend(self.left_out.human());
        lines.join("\n")
    }
}

enum Went {
    Well,
    StillRuns(String),
    NeedsAPerson(String),
}

fn in_words(githubs: &str) -> String {
    githubs.to_lowercase().replace('_', " ")
}

fn went(check: &Check) -> Went {
    match check {
        Check::StatusContext { state, .. } => match state.as_str() {
            "SUCCESS" => Went::Well,
            "FAILURE" | "ERROR" => Went::NeedsAPerson(String::from("failed")),
            _ => Went::StillRuns(in_words(state)),
        },
        Check::CheckRun {
            status, conclusion, ..
        } => match (status.as_str(), conclusion.as_deref().unwrap_or_default()) {
            ("COMPLETED", "SUCCESS" | "NEUTRAL" | "SKIPPED") => Went::Well,
            ("COMPLETED", "FAILURE") => Went::NeedsAPerson(String::from("failed")),
            ("COMPLETED", "ACTION_REQUIRED") => {
                Went::NeedsAPerson(String::from("waits until a person approves its run"))
            }
            ("COMPLETED", ended @ ("CANCELLED" | "STALE")) => Went::NeedsAPerson(format!(
                "ended without a result ({}), so it has to run again",
                in_words(ended)
            )),
            ("COMPLETED", ended) => Went::NeedsAPerson(format!("failed ({})", in_words(ended))),
            (runs, _) => Went::StillRuns(in_words(runs)),
        },
    }
}

fn login(account: Option<&Account>) -> Option<&str> {
    account.map(|account| account.login.as_str())
}

struct Judging<'r> {
    read: &'r Read,
    trusted: &'r Trusted,
    names_are_read: bool,
    shown: Shown,
}

impl Judging<'_> {
    fn author(&self) -> Turn {
        Turn::Author {
            name: login(self.read.facts.author.as_ref()).map(str::to_owned),
        }
    }

    fn in_the_way(&mut self, way: Way, turn: Turn, what: impl Into<String>, url: Option<&str>) {
        self.shown.in_the_way.push(Line {
            id: url.unwrap_or(&self.read.facts.head_ref_oid).to_owned(),
            way,
            turn,
            what: what.into(),
            url: url.map(str::to_owned),
        });
    }

    fn mergeable(&mut self) {
        let facts = &self.read.facts;
        let base = &facts.base_ref_name;
        if facts.is_draft {
            self.in_the_way(
                Way::Draft,
                self.author(),
                "it is a draft: mark it ready",
                None,
            );
        }
        match facts.mergeable.as_str() {
            "CONFLICTING" => self.in_the_way(
                Way::Conflict,
                self.author(),
                format!("it conflicts with {base}"),
                None,
            ),
            "MERGEABLE" => {}
            _ => self.shown.not_known.push(format!(
                "GitHub has not worked out yet whether it conflicts with {base}: ask again in a moment"
            )),
        }
        if facts.merge_state_status == "BEHIND" {
            self.in_the_way(
                Way::Behind,
                self.author(),
                format!("it is behind {base}, which takes only up-to-date branches"),
                None,
            );
        }
    }

    fn check(&mut self, check: &Check) {
        let went = went(check);
        if matches!(went, Went::Well) {
            return;
        }
        let required = check.is_required();
        let name = (required || self.names_are_read).then(|| one_line(check.name()));
        if name.is_none() {
            self.shown.left_out.check_and_file_names += 1;
        }
        let named = name.as_ref().map_or_else(
            || String::from("a check"),
            |name| format!("the check {name}"),
        );
        let (turn, what) = match went {
            Went::StillRuns(how) => (Turn::Check { name }, format!("still runs ({how})")),
            Went::NeedsAPerson(what) => (self.author(), format!("{named} {what}")),
            Went::Well => return,
        };
        let line = Line {
            id: check.id().to_owned(),
            way: Way::Check,
            turn,
            what,
            url: check
                .url()
                .filter(|url| self.names_are_read && !url.is_empty())
                .map(one_line),
        };
        match required {
            true => self.shown.in_the_way.push(line),
            false => self.shown.not_in_the_way.push(line),
        }
    }

    fn checks(&mut self, required: &anyhow::Result<Vec<String>>) {
        for check in self.read.latest_checks() {
            self.check(check);
        }
        let required = match required {
            Ok(required) => required,
            Err(error) => {
                self.shown.not_known.push(format!(
                    "which checks {} requires could not be read, so one that never reported is missing here: {error:#}",
                    self.read.facts.base_ref_name
                ));
                return;
            }
        };
        if self.read.checks.is_unfinished() {
            return;
        }
        let reported = |name: &String| {
            let checks = &self.read.checks.items;
            checks.iter().any(|check| check.name() == name)
        };
        for name in required.iter().filter(|name| !reported(name)) {
            self.in_the_way(
                Way::Check,
                Turn::Check {
                    name: Some(name.clone()),
                },
                "is required and has not reported on the newest commit",
                None,
            );
        }
    }

    fn changes_asked(&mut self, review: &Review) {
        let reviewer = login(review.author.as_ref()).unwrap_or(SOMEONE);
        let asked_again = self
            .read
            .asked
            .items
            .iter()
            .any(|asked| asked.name() == Some(reviewer));
        let on_an_older_commit = review
            .commit
            .as_ref()
            .is_some_and(|commit| commit.oid != self.read.facts.head_ref_oid);
        let (turn, what) = if review.author.is_some() && (asked_again || on_an_older_commit) {
            let since = match on_an_older_commit {
                true => "commits were pushed since",
                false => "a new review was requested since",
            };
            (
                Turn::Reviewer {
                    names: vec![reviewer.to_owned()],
                },
                format!("asked for changes, and {since}: review it again"),
            )
        } else {
            (self.author(), format!("{reviewer} asked for changes"))
        };
        self.in_the_way(Way::ChangesAsked, turn, what, Some(&review.url));
    }

    fn reviews(&mut self) {
        let read = self.read;
        let asking = read.reviews.items.iter();
        for review in asking.filter(|review| review.state == "CHANGES_REQUESTED") {
            self.changes_asked(review);
        }
        if read.facts.review_decision.as_deref() != Some("REVIEW_REQUIRED") {
            return;
        }
        let base = &read.facts.base_ref_name;
        let names: Vec<String> = read
            .asked
            .items
            .iter()
            .filter_map(|asked| asked.name().map(str::to_owned))
            .collect();
        let (turn, what) = if read.asked.has_none() {
            (
                self.author(),
                format!("{base} requires an approving review, and no reviewer is asked: ask one"),
            )
        } else {
            let unnamed = match names.is_empty() {
                true => ", asked of someone whose name could not be read",
                false => "",
            };
            (
                Turn::Reviewer { names },
                format!("{base} requires an approving review{unnamed}"),
            )
        };
        self.in_the_way(Way::Review, turn, what, None);
    }

    fn place_of(&mut self, thread: &Thread) -> String {
        if !self.names_are_read {
            self.shown.left_out.check_and_file_names += 1;
            return String::new();
        }
        let line = thread.line.map(|line| format!(":{line}"));
        let path = one_line(&thread.path);
        format!(" at {path}{}", line.unwrap_or_default())
    }

    fn thread(&mut self, thread: &Thread) {
        let opening = thread.opening.one();
        let opener = opening.and_then(|opening| opening.author.as_ref());
        let latest = thread.latest.one();
        let latest = login(latest.and_then(|latest| latest.author.as_ref()));
        let author = login(self.read.facts.author.as_ref());
        let place = self.place_of(thread);
        let outdated = match thread.is_outdated {
            true => ", on lines changed since",
            false => "",
        };
        let quote = opening
            .filter(|opening| self.trusted.comment(&opening.id))
            .map(|opening| format!(": \"{}\"", one_line(&opening.body)));
        if quote.is_none() {
            self.shown.left_out.threads += 1;
        }
        let quote = quote.unwrap_or_default();
        let answered = latest.is_some() && latest == author;
        let (turn, what) = match opener {
            Some(opener)
                if answered && !opener.is_an_app() && Some(opener.login.as_str()) != author =>
            {
                (
                    Turn::Reviewer {
                        names: vec![opener.login.clone()],
                    },
                    format!(
                        "the author answered the open thread{place}{outdated}: resolve it or reply{quote}"
                    ),
                )
            }
            _ => (
                self.author(),
                format!(
                    "open thread by {}{place}{outdated}{quote}",
                    login(opener).unwrap_or(SOMEONE)
                ),
            ),
        };
        self.in_the_way(
            Way::Thread,
            turn,
            what,
            opening.map(|opening| opening.url.as_str()),
        );
    }

    fn unexplained(&mut self) {
        if self.read.facts.merge_state_status == "BLOCKED" && self.shown.in_the_way.is_empty() {
            self.shown.not_known.push(format!(
                "GitHub blocks the merge for a reason not listed here, such as another rule of {} or what this account may do",
                self.read.facts.base_ref_name
            ));
        }
    }
}

pub fn judge(read: &Read, required: &anyhow::Result<Vec<String>>, trusted: &Trusted) -> Shown {
    let facts = &read.facts;
    let names_are_read = trusted.text(&facts.id);
    let mut judging = Judging {
        read,
        trusted,
        names_are_read,
        shown: Shown {
            number: facts.number,
            url: facts.url.clone(),
            title: names_are_read.then(|| one_line(&facts.title)),
            state: facts.state.clone(),
            head: facts.head_ref_oid.clone(),
            in_the_way: Vec::new(),
            not_in_the_way: Vec::new(),
            not_known: Vec::new(),
            description: None,
            left_out: LeftOut {
                titles: usize::from(!names_are_read),
                ..LeftOut::default()
            },
        },
    };
    if read.is_open() {
        judging.mergeable();
        judging.checks(required);
        judging.reviews();
        for thread in read.open_threads() {
            judging.thread(thread);
        }
        judging.shown.not_known.extend(read.cut());
        judging.unexplained();
    }
    judging.shown
}
