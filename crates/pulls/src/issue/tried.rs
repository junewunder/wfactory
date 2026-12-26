pub mod branches;
pub mod pull_requests;
pub mod units;

use lane::Gh;
use serde::Serialize;
use wf::Checkout;

use crate::issue::link::{Asked, Link};
use crate::issue::tried::branches::Branches;
use crate::issue::tried::pull_requests::PullRequests;
use crate::issue::tried::units::UnitTried;
use crate::rules::Known;
use crate::text::one_line;

const MOST_LISTED: usize = 6;
pub const LEAST_OF_A_TEXT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tries {
    pub pull_requests: Known<PullRequests>,
    pub branches: Branches,
    pub units: Known<Vec<UnitTried>>,
}

pub struct Text {
    pub source: String,
    pub text: String,
    pub how: String,
    pub least: usize,
}

fn known<T>(read: anyhow::Result<T>) -> Known<T> {
    match read {
        Ok(read) => Known::Read(read),
        Err(error) => Known::NotRead(one_line(&format!("{error:#}"))),
    }
}

fn listed<T>(what: &str, all: &[T], line: impl Fn(&T) -> String) -> Vec<String> {
    let shown = all.iter().take(MOST_LISTED).map(line);
    let rest = all.len().saturating_sub(MOST_LISTED);
    std::iter::once(format!("{what}:"))
        .chain(shown)
        .chain((rest > 0).then(|| format!("- and {rest} more, older")))
        .collect()
}

impl Tries {
    pub fn read(
        checkout: &Checkout<'_>,
        gh: &Gh,
        at: &Link,
        asked: &Asked,
        issue_is_open: bool,
    ) -> Tries {
        let units = known(units::read(checkout, at));
        let pull_requests = known(pull_requests::read(checkout, gh, at, issue_is_open));
        let of_units = match &units {
            Known::Read(units) => units
                .iter()
                .filter_map(|unit| unit.branch.clone())
                .collect(),
            Known::NotRead(_) => Vec::new(),
        };
        let heads = match &pull_requests {
            Known::Read(read) => read.heads.as_slice(),
            Known::NotRead(_) => &[],
        };
        let branches = Branches::read(checkout, at, asked, of_units, heads);
        Tries {
            pull_requests,
            branches,
            units,
        }
    }

    pub fn own_words(&self) -> Vec<String> {
        let mut lines = vec![String::from("Earlier tries, none of them judged here:")];
        match &self.pull_requests {
            Known::Read(read) => lines.extend(read.own_words()),
            Known::NotRead(why) => {
                lines.push(format!("Pull requests that name it: unread ({why})"));
            }
        }
        lines.extend(self.branches.own_words());
        match &self.units {
            Known::Read(units) if units.is_empty() => {
                lines.push(String::from("Units for it: none in this machine's store"));
            }
            Known::Read(units) => lines.extend(listed(
                "Units for it in this machine's store",
                units,
                UnitTried::human,
            )),
            Known::NotRead(why) => {
                lines.push(format!(
                    "Units for it in this machine's store: unread ({why})"
                ));
            }
        }
        lines
    }

    pub fn titles(&self) -> Vec<(&str, &str)> {
        match &self.pull_requests {
            Known::Read(read) => read.titles(),
            Known::NotRead(_) => Vec::new(),
        }
    }

    pub fn texts(&self) -> Vec<Text> {
        let mut texts = match &self.pull_requests {
            Known::Read(read) => read.texts(),
            Known::NotRead(_) => Vec::new(),
        };
        if let Known::Read(units) = &self.units {
            texts.extend(units.iter().take(MOST_LISTED).filter_map(UnitTried::text));
        }
        texts.extend(self.branches.text());
        texts
    }
}
