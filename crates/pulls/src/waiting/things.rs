use lane::{Remark, RemarkPlace};
use serde::{Deserialize, Serialize};

use crate::judged::{Line, SOMEONE, Shown, Turn, Way};
use crate::reading::Read;
use crate::text::one_line;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    CheckFailed,
    Conflict,
    Remark,
    ChangesAsked,
    OnlyYoursIsLeft,
    ReadyToMerge,
    Merged,
    Closed,
}

impl What {
    pub fn needs_all_known(self) -> bool {
        matches!(
            self,
            What::Conflict | What::OnlyYoursIsLeft | What::ReadyToMerge
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thing {
    pub what: What,
    pub id: String,
    pub says: String,
    pub url: Option<String>,
    pub first_seen_in_look: i64,
    pub not_confirmed_since: bool,
}

impl Thing {
    fn new(what: What, id: impl Into<String>, says: impl Into<String>) -> Thing {
        Thing {
            what,
            id: id.into(),
            says: says.into(),
            url: None,
            first_seen_in_look: 0,
            not_confirmed_since: false,
        }
    }

    fn of_line(what: What, line: &Line) -> Thing {
        Thing {
            url: line.url.clone(),
            ..Thing::new(what, format!("{:?} {}", line.way, line.id), &line.what)
        }
    }

    fn of_remark(remark: &Remark) -> Thing {
        let author = remark.author.as_ref();
        let author = author.map_or(SOMEONE, |author| author.login.as_str());
        let place = match &remark.place {
            RemarkPlace::Thread(thread) => {
                let line = thread.line.map(|line| format!(":{line}"));
                thread
                    .path_if_its_names_are_read
                    .as_ref()
                    .map(|path| format!(" at {}{}", one_line(path), line.unwrap_or_default()))
            }
            RemarkPlace::Review | RemarkPlace::PlainComment => None,
        };
        let says = format!(
            "remark by {author}{}: \"{}\"",
            place.unwrap_or_default(),
            one_line(&remark.text)
        );
        Thing {
            url: Some(remark.url.clone()),
            ..Thing::new(What::Remark, &remark.id, says)
        }
    }

    pub fn is_same(&self, other: &Thing) -> bool {
        self.what == other.what && self.id == other.id
    }

    pub fn human(&self) -> String {
        let since = match self.not_confirmed_since {
            true => " (at an earlier look: GitHub does not say now whether it still holds)",
            false => "",
        };
        let url = self.url.as_ref().map(|url| format!(" {url}"));
        format!("- {}{since}{}", self.says, url.unwrap_or_default())
    }
}

fn is_the_authors(line: &Line) -> bool {
    matches!(line.turn, Turn::Author { .. })
}

pub fn others_turns(shown: &Shown) -> Vec<String> {
    let running = shown
        .not_in_the_way
        .iter()
        .filter(|line| matches!(line.turn, Turn::Check { .. }));
    let in_the_way = shown.in_the_way.iter().filter(|line| !is_the_authors(line));
    in_the_way.chain(running).map(Line::human).collect()
}

fn of_the_state(shown: &Shown, read: &Read) -> Vec<Thing> {
    let (what, says) = match shown.state.as_str() {
        "OPEN" => return Vec::new(),
        "MERGED" => (What::Merged, "it was merged"),
        _ => (What::Closed, "it was closed without a merge"),
    };
    vec![Thing::new(what, &read.facts.head_ref_oid, says)]
}

fn of_the_lines(shown: &Shown) -> impl Iterator<Item = Thing> {
    shown
        .in_the_way
        .iter()
        .map(|line| (line, ""))
        .chain(
            shown
                .not_in_the_way
                .iter()
                .map(|line| (line, ", which the branch does not require")),
        )
        .filter(|(line, _)| is_the_authors(line))
        .filter_map(|(line, more)| {
            let what = match line.way {
                Way::Check => What::CheckFailed,
                Way::Conflict => What::Conflict,
                Way::ChangesAsked => What::ChangesAsked,
                Way::Draft | Way::Behind | Way::Review | Way::Thread => return None,
            };
            let mut thing = Thing::of_line(what, line);
            thing.says.push_str(more);
            Some(thing)
        })
}

fn once_no_one_else_has_a_turn(shown: &Shown, read: &Read, heard: &[&Remark]) -> Vec<Thing> {
    if shown.in_the_way.is_empty() {
        let says = match shown.not_in_the_way.iter().any(is_the_authors) {
            true => {
                "nothing required keeps it from merging, but a check that is not required failed"
            }
            false => "it is ready to merge",
        };
        return vec![Thing::new(
            What::ReadyToMerge,
            &read.facts.head_ref_oid,
            says,
        )];
    }
    let is_told_as_a_remark = |line: &Line| {
        line.way == Way::Thread
            && heard
                .iter()
                .any(|remark| Some(&remark.url) == line.url.as_ref())
    };
    shown
        .in_the_way
        .iter()
        .filter(|line| {
            matches!(
                line.way,
                Way::Draft | Way::Behind | Way::Review | Way::Thread
            )
        })
        .filter(|line| !is_told_as_a_remark(line))
        .map(|line| {
            let thing = Thing::of_line(What::OnlyYoursIsLeft, line);
            Thing {
                says: format!("no one else has a turn: {}", thing.says),
                ..thing
            }
        })
        .collect()
}

pub fn things(
    read: &Read,
    shown: &Shown,
    heard: &[&Remark],
    checks_had_time_to_start: bool,
) -> Vec<Thing> {
    let by_others = heard.iter().filter(|remark| {
        let author = remark.author.as_ref().map(|author| author.login.as_str());
        let is_settled = remark
            .place
            .thread()
            .is_some_and(|thread| thread.is_resolved);
        author != Some(read.signed_in.as_str()) && !is_settled
    });
    let mut found = of_the_state(shown, read);
    found.extend(of_the_lines(shown));
    found.extend(by_others.map(|remark| Thing::of_remark(remark)));
    let no_one_else = others_turns(shown).is_empty() && shown.not_known.is_empty();
    if read.is_open() && no_one_else && checks_had_time_to_start {
        found.extend(once_no_one_else_has_a_turn(shown, read, heard));
    }
    found
}
