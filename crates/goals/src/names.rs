use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::ops::Range;

use experiments::Record;
use lane::issue_of_key;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use tracker::Question;
use wf::{Unit, UnitId, anyhow};

use crate::free_text::{FreeText, Places};
use crate::grouped::goal_in_the_same_repo;
use crate::listing::Listing;
use crate::work::Work;

pub(crate) const BY_ANOTHER_ACCOUNT: &str = "An issue another account wrote";
const ISSUE_ELSEWHERE: &str = "An issue in another repo";
const CITATION: &str = r"(?:(?:github:)?(?P<repo>[\w.-]+/[\w.-]+))?#(?P<issue>\d+)\b|\b(?i:unit) #?(?P<unit>\d+)\b|\bq:(?P<question>[a-z0-9-]+)|\b(?P<experiment>E-\d{3,})\b";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Name {
    title: FreeText,
    id: String,
}

impl Name {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
}

pub(crate) fn titled(title: Option<&FreeText>, id: &str) -> String {
    let title = title.map_or(BY_ANOTHER_ACCOUNT, FreeText::as_str);
    format!("{title} ({id})")
}

impl Display for Name {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&titled(Some(&self.title), &self.id))
    }
}

struct Titled {
    title: String,
    filed_as: Option<String>,
}

impl Titled {
    fn plain(title: Option<&str>, places: &Places) -> Titled {
        Titled {
            title: places.first_line_without_paths(title.unwrap_or(BY_ANOTHER_ACCOUNT)),
            filed_as: None,
        }
    }

    fn of_unit(unit: &Unit, places: &Places) -> Titled {
        let filed = places.first_line_without_paths(&unit.title);
        let own_issue = unit.key.as_deref().and_then(issue_of_key);
        let without_its_issue = own_issue
            .and_then(|issue| filed.strip_prefix(&format!("{} ", issue_id(issue.number))))
            .map(str::to_owned);
        match without_its_issue {
            Some(title) => Titled {
                title,
                filed_as: Some(filed),
            },
            None => Titled {
                title: filed,
                filed_as: None,
            },
        }
    }

    fn told_again_in(&self, after: &str) -> Option<usize> {
        [Some(&self.title), self.filed_as.as_ref()]
            .into_iter()
            .flatten()
            .flat_map(|title| {
                [
                    format!(" {title}"),
                    format!(": {title}"),
                    format!(" ({title})"),
                    format!(" {title:?}"),
                ]
            })
            .filter(|again| {
                after
                    .strip_prefix(again.as_str())
                    .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
            })
            .map(|again| again.len())
            .max()
    }
}

struct Cited {
    at: Range<usize>,
    id: String,
    in_a_title: &'static str,
    untitled: &'static str,
}

pub(crate) struct Names<'a> {
    places: &'a Places,
    repo: String,
    citation: Regex,
    titles: BTreeMap<String, Titled>,
}

fn may_be_in_a_file_name(c: char) -> bool {
    c.is_alphanumeric() || "._-~%+@/".contains(c)
}

fn is_in_a_path(text: &str, at: &Range<usize>) -> bool {
    let start = text[..at.start]
        .trim_end_matches(may_be_in_a_file_name)
        .len();
    let after = &text[at.end..];
    let end = text.len() - after.trim_start_matches(may_be_in_a_file_name).len();
    text[start..end].trim_end_matches('.').contains(['/', '.'])
}

fn unit_id(unit: UnitId) -> String {
    format!("unit {unit}")
}

pub(crate) fn issue_id(number: u64) -> String {
    format!("#{number}")
}

impl<'a> Names<'a> {
    pub(crate) fn read(
        listing: &Listing,
        work: &Work,
        units: &[Unit],
        questions: &[Question],
        experiments: &[Record],
        places: &'a Places,
    ) -> anyhow::Result<Names<'a>> {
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
        for question in questions {
            titles.insert(format!("q:{}", question.id), Some(&question.title));
            titles.insert(question.reference().to_string(), Some(&question.title));
        }
        for record in experiments {
            titles.insert(record.id().to_string(), Some(&record.name));
        }
        let units = units
            .iter()
            .map(|unit| (unit_id(unit.id), Titled::of_unit(unit, places)));
        Ok(Names {
            places,
            repo: listing.repo.clone(),
            citation: Regex::new(CITATION)?,
            titles: titles
                .into_iter()
                .map(|(id, title)| (id, Titled::plain(title, places)))
                .chain(units)
                .collect(),
        })
    }

    fn cited(&self, at: Range<usize>, found: &Captures<'_>) -> Cited {
        let part = |name| found.name(name).map(|part| part.as_str());
        if let Some(unit) = part("unit") {
            return Cited {
                at,
                id: format!("unit {unit}"),
                in_a_title: "another unit",
                untitled: "A unit not on record here",
            };
        }
        if let Some(question) = part("question") {
            return Cited {
                at,
                id: format!("q:{question}"),
                in_a_title: "another question",
                untitled: "A question not on record here",
            };
        }
        if let Some(experiment) = part("experiment") {
            return Cited {
                at,
                id: experiment.to_owned(),
                in_a_title: "another experiment",
                untitled: "An experiment not on record here",
            };
        }
        let number = part("issue").unwrap_or_default();
        let elsewhere = part("repo").filter(|repo| !repo.eq_ignore_ascii_case(&self.repo));
        Cited {
            at,
            id: format!("{}#{number}", elsewhere.unwrap_or_default()),
            in_a_title: "another issue",
            untitled: match elsewhere {
                Some(_) => ISSUE_ELSEWHERE,
                None => "An issue or pull request not in the list",
            },
        }
    }

    fn citations(&self, text: &str) -> Vec<Cited> {
        self.citation
            .captures_iter(text)
            .filter(|found| {
                found
                    .name("experiment")
                    .is_none_or(|id| !is_in_a_path(text, &id.range()))
            })
            .filter_map(|found| Some(self.cited(found.get(0)?.range(), &found)))
            .collect()
    }

    fn without_citations(&self, title: &str) -> String {
        let mut said = String::new();
        let mut read = 0;
        for cited in self.citations(title) {
            said.push_str(&title[read..cited.at.start]);
            let after = &title[cited.at.end..];
            let titled = self.titles.get(&cited.id);
            if titled.is_some_and(|titled| titled.told_again_in(after).is_some()) {
                read = title.len() - after.trim_start_matches([':', ' ']).len();
            } else {
                said.push_str(cited.in_a_title);
                read = cited.at.end;
            }
        }
        said.push_str(&title[read..]);
        said
    }

    fn starts_a_filed_title(&self, text: &str, from: usize, later: &[Cited]) -> bool {
        later.iter().any(|unit| {
            let filed_as = self
                .titles
                .get(&unit.id)
                .and_then(|titled| titled.filed_as.as_deref());
            let before = text[from..unit.at.start].strip_suffix(" (");
            filed_as.is_some() && before.map(|before| before.trim_end_matches('"')) == filed_as
        })
    }

    pub(crate) fn prose(&self, text: &str) -> FreeText {
        let text = self.places.first_line_without_paths(text);
        let citations = self.citations(&text);
        let mut said = String::new();
        let mut read = 0;
        for (nth, cited) in citations.iter().enumerate() {
            let Range { start, end } = cited.at;
            if start < read {
                continue;
            }
            said.push_str(&text[read..start]);
            read = end;
            if self.starts_a_filed_title(&text, start, &citations[nth + 1..]) {
                read += " ".len();
                continue;
            }
            let titled = self.titles.get(&cited.id);
            let before = text[..start].trim_end_matches(['"', '(', ' ']);
            if titled.is_some_and(|titled| before.ends_with(&titled.title)) {
                said.push_str(&text[start..end]);
                continue;
            }
            let title = titled.map_or(cited.untitled, |titled| &titled.title);
            said.push_str(&format!("{} ({})", self.without_citations(title), cited.id));
            read += titled
                .and_then(|titled| titled.told_again_in(&text[end..]))
                .unwrap_or_default();
        }
        said.push_str(&text[read..]);
        FreeText::of(&said, self.places)
    }

    pub(crate) fn name(&self, title: Option<&str>, id: String) -> Name {
        Name {
            title: self.prose(title.unwrap_or(BY_ANOTHER_ACCOUNT)),
            id,
        }
    }

    pub(crate) fn unit(&self, unit: UnitId, title: &str) -> Name {
        let id = unit_id(unit);
        let title = self
            .titles
            .get(&id)
            .map_or(title, |titled| titled.title.as_str());
        self.name(Some(title), id)
    }

    pub(crate) fn question(&self, question: &Question) -> Name {
        self.name(Some(&question.title), question.reference().to_string())
    }
}
