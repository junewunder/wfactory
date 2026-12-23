use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};

use regex::{Captures, Regex};
use serde::Serialize;
use tracker::Question;
use wf::{Unit, UnitId, anyhow};

use crate::grouped::goal_in_the_same_repo;
use crate::listing::Listing;
use crate::owner_view::one_line;
use crate::work::Work;

pub(crate) const BY_ANOTHER_ACCOUNT: &str = "An issue another account wrote";
const ISSUE_ELSEWHERE: &str = "An issue in another repo";
const CITATION: &str = r"(?:(?:github:)?(?P<repo>[\w.-]+/[\w.-]+))?#(?P<issue>\d+)\b|\b(?i:unit) #?(?P<unit>\d+)\b|\bq:(?P<question>[a-z0-9-]+)";
const MOST_BRIEF_CHARS: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Name {
    title: String,
    id: String,
}

impl Name {
    pub(crate) fn of(title: Option<&str>, id: String) -> Name {
        Name {
            title: title.unwrap_or(BY_ANOTHER_ACCOUNT).to_owned(),
            id,
        }
    }
}

impl Display for Name {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.title, self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Prose(String);

impl Prose {
    pub(crate) fn brief(&self) -> &str {
        let Some((limit, _)) = self.0.char_indices().nth(MOST_BRIEF_CHARS) else {
            return &self.0;
        };
        let end = self.0[..limit].rfind(' ').unwrap_or(self.0.len());
        &self.0[..end]
    }
}

impl Display for Prose {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

struct Cited {
    id: String,
    in_a_title: &'static str,
    untitled: &'static str,
}

pub(crate) struct Names {
    repo: String,
    citation: Regex,
    titles: BTreeMap<String, String>,
}

fn unit_id(unit: UnitId) -> String {
    format!("unit {unit}")
}

pub(crate) fn issue_id(number: u64) -> String {
    format!("#{number}")
}

impl Names {
    pub(crate) fn read(
        listing: &Listing,
        work: &Work,
        units: &[Unit],
        questions: &[Question],
    ) -> anyhow::Result<Names> {
        let mut titles = BTreeMap::new();
        for issue in &listing.issues {
            titles.insert(issue_id(issue.number), issue.title.as_deref());
        }
        for issue in &listing.issues {
            let Some(parent) = &issue.parent else {
                continue;
            };
            let own = (issue.number, issue.url.as_str());
            if let Some(goal) = goal_in_the_same_repo(own, Some((parent.number, &parent.url))) {
                titles
                    .entry(issue_id(goal))
                    .or_insert(parent.title.as_deref());
            }
        }
        for (issue, works) in work.by_issue() {
            let Some(title) = titles.get(&issue_id(issue.number)).copied() else {
                continue;
            };
            if issue.repo != listing.repo {
                continue;
            }
            for opened in works.iter().filter_map(|work| work.pull_request.as_ref()) {
                titles.entry(issue_id(opened.number)).or_insert(title);
            }
        }
        for unit in units {
            titles.insert(unit_id(unit.id), Some(&unit.title));
        }
        for question in questions {
            titles.insert(format!("q:{}", question.id), Some(&question.title));
            titles.insert(question.reference().to_string(), Some(&question.title));
        }
        Ok(Names {
            repo: listing.repo.clone(),
            citation: Regex::new(CITATION)?,
            titles: titles
                .into_iter()
                .map(|(id, title)| (id, one_line(title.unwrap_or(BY_ANOTHER_ACCOUNT))))
                .collect(),
        })
    }

    fn cited(&self, found: &Captures<'_>) -> Cited {
        let part = |name| found.name(name).map(|part| part.as_str());
        if let Some(unit) = part("unit") {
            return Cited {
                id: format!("unit {unit}"),
                in_a_title: "another unit",
                untitled: "A unit not on record here",
            };
        }
        if let Some(question) = part("question") {
            return Cited {
                id: format!("q:{question}"),
                in_a_title: "another question",
                untitled: "A question not on record here",
            };
        }
        let number = part("issue").unwrap_or_default();
        let elsewhere = part("repo").filter(|repo| !repo.eq_ignore_ascii_case(&self.repo));
        Cited {
            id: format!("{}#{number}", elsewhere.unwrap_or_default()),
            in_a_title: "another issue",
            untitled: match elsewhere {
                Some(_) => ISSUE_ELSEWHERE,
                None => "An issue or pull request not in the list",
            },
        }
    }

    fn without_citations(&self, title: &str) -> String {
        self.citation
            .replace_all(title, |found: &Captures<'_>| self.cited(found).in_a_title)
            .into_owned()
    }

    pub(crate) fn prose(&self, text: &str) -> Prose {
        let text = one_line(text);
        let mut said = String::new();
        let mut read = 0;
        for found in self.citation.captures_iter(&text) {
            let Some(whole) = found.get(0).filter(|whole| whole.start() >= read) else {
                continue;
            };
            said.push_str(&text[read..whole.start()]);
            read = whole.end();
            let cited = self.cited(&found);
            let title = self.titles.get(&cited.id).map(String::as_str);
            let before = text[..whole.start()].trim_end_matches(['"', '(', ' ']);
            if title.is_some_and(|title| before.ends_with(title)) {
                said.push_str(whole.as_str());
                continue;
            }
            let name = Name {
                title: self.without_citations(title.unwrap_or(cited.untitled)),
                id: cited.id,
            };
            said.push_str(&name.to_string());
            let quoted_after = title.map(|title| format!(" {title:?}"));
            if let Some(quoted) = quoted_after.filter(|quoted| text[read..].starts_with(quoted)) {
                read += quoted.len();
            }
        }
        said.push_str(&text[read..]);
        Prose(said)
    }

    pub(crate) fn name(&self, title: Option<&str>, id: String) -> Name {
        Name {
            title: self.prose(title.unwrap_or(BY_ANOTHER_ACCOUNT)).0,
            id,
        }
    }

    pub(crate) fn unit(&self, unit: UnitId, title: &str) -> Name {
        self.name(Some(title), unit_id(unit))
    }

    pub(crate) fn question(&self, question: &Question) -> Name {
        self.name(Some(&question.title), question.reference().to_string())
    }
}
