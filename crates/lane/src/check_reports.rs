use std::path::Path;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::base_commits::start_of;
use crate::github_ask::{count_of, not_as_asked, on_one_line};
use crate::pull_request::{CheckState, Standing};
use crate::words::{Account, Judge, LEFT_OUT};
use crate::{Error, Gh};

const CHECKS_OF_A_COMMIT: &str = "query=query ChecksOfACommit($owner:String!,$name:String!,$commit:GitObjectID!,$endCursor:String){repository(owner:$owner,name:$name){object(oid:$commit){... on Commit{statusCheckRollup{contexts(first:100,after:$endCursor){nodes{... on CheckRun{name status conclusion startedAt detailsUrl checkSuite{workflowRun{workflow{name}}}} ... on StatusContext{context state targetUrl}} pageInfo{hasNextPage endCursor}}}}}}}";
const CHECKS_OF_A_PAGE: &str = "[.data.repository.object.statusCheckRollup.contexts.nodes[]? | .workflowName = .checkSuite.workflowRun.workflow.name]";

impl Gh {
    pub(crate) fn checks_of(&self, dir: &Path, commit: &str) -> Result<Vec<CheckState>, Error> {
        let args = [
            "api",
            "graphql",
            "--paginate",
            "-f",
            CHECKS_OF_A_COMMIT,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-f",
            &format!("commit={commit}"),
            "--jq",
            CHECKS_OF_A_PAGE,
        ];
        let shown = self.run(dir, &args)?;
        serde_json::Deserializer::from_str(&shown)
            .into_iter::<Vec<CheckState>>()
            .collect::<Result<Vec<_>, _>>()
            .map(|pages| pages.concat())
            .map_err(|error| Error::GhAnswer {
                asked: format!("the checks of {commit}"),
                answer: self.answer_in_an_error(&shown),
                why: error.to_string(),
            })
    }
}

const REPORTED_CHECKS: &str = "query=query ReportedChecks($owner:String!,$name:String!,$commit:GitObjectID!,$endCursor:String){viewer{login __typename} repository(owner:$owner,name:$name){object(oid:$commit){... on Commit{statusCheckRollup{contexts(first:100,after:$endCursor){nodes{... on CheckRun{databaseId name status conclusion startedAt detailsUrl checkSuite{app{slug}}} ... on StatusContext{context state description targetUrl creator{login __typename}}} pageInfo{hasNextPage endCursor}}}}}}}";
const NOTES_SHOWN: usize = 20;
const TITLE_CHARS: usize = 200;
const TEXT_CHARS: usize = 2000;
const NOTE_CHARS: usize = 400;
pub(crate) const A_RUN_LEFT_NOTHING: &str = "it left no title, summary, text or note on GitHub";

pub(crate) struct ReportsAt<'a> {
    gh: &'a Gh,
    dir: &'a Path,
    commit: &'a str,
    read: Option<Reported<'a>>,
}

struct Reported<'a> {
    judge: Judge<'a>,
    checks: Vec<ReportedCheck>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Report {
    Quoted(String),
    NotQuoted(String),
}

impl Report {
    pub(crate) fn into_words(self) -> String {
        match self {
            Report::Quoted(words) | Report::NotQuoted(words) => words,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportedCheck {
    #[serde(flatten)]
    check: CheckState,
    database_id: Option<u64>,
    description: Option<String>,
    creator: Option<Account>,
    check_suite: Option<Suite>,
}

#[derive(Deserialize)]
struct Suite {
    app: Option<App>,
}

#[derive(Deserialize)]
struct App {
    slug: String,
}

impl ReportedCheck {
    fn is(&self, name: &str, link: Option<&str>) -> bool {
        self.check.standing() == Standing::Failed
            && self.check.named() == name
            && given(self.check.link().as_deref()) == link
    }

    fn writer(self) -> Option<Account> {
        self.creator.or_else(|| {
            self.check_suite
                .and_then(|suite| suite.app)
                .map(|app| Account::of_app(app.slug))
        })
    }
}

fn given(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

fn all_pages<T: DeserializeOwned>(gh: &Gh, asked: &str, answer: &str) -> Result<Vec<T>, Error> {
    serde_json::Deserializer::from_str(answer)
        .into_iter()
        .collect::<Result<_, _>>()
        .map_err(|error| not_as_asked(gh, asked, answer, &error))
}

impl<'a> Reported<'a> {
    fn read(gh: &'a Gh, dir: &'a Path, commit: &str) -> Result<Reported<'a>, Error> {
        let commit_asked = format!("commit={commit}");
        let args = [
            "api",
            "graphql",
            "--paginate",
            "-f",
            REPORTED_CHECKS,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-f",
            &commit_asked,
        ];
        let answer = gh.run(dir, &args)?;
        let asked = format!("the checks of {commit}");
        let mut pages: Vec<Value> = all_pages(gh, &asked, &answer)?;
        let viewer = pages
            .first()
            .map(|page| page["data"]["viewer"].clone())
            .unwrap_or_default();
        let mut checks = Vec::new();
        for page in &mut pages {
            let contexts =
                &mut page["data"]["repository"]["object"]["statusCheckRollup"]["contexts"];
            let nodes: Option<Vec<ReportedCheck>> =
                serde_json::from_value(contexts["nodes"].take())
                    .map_err(|error| not_as_asked(gh, &asked, &answer, &error))?;
            checks.extend(nodes.into_iter().flatten());
        }
        Ok(Reported {
            judge: gh.judge(dir, None, &viewer)?,
            checks,
        })
    }

    fn take(&mut self, name: &str, link: Option<&str>) -> Option<ReportedCheck> {
        let (at, _) = self
            .checks
            .iter()
            .enumerate()
            .filter(|(_, reported)| reported.is(name, link))
            .max_by_key(|(_, reported)| reported.check.started_at.as_deref())?;
        Some(self.checks.remove(at))
    }
}

impl<'a> ReportsAt<'a> {
    pub(crate) fn commit(gh: &'a Gh, dir: &'a Path, commit: &'a str) -> ReportsAt<'a> {
        ReportsAt {
            gh,
            dir,
            commit,
            read: None,
        }
    }

    pub(crate) fn of(&mut self, name: &str, link: Option<&str>) -> Result<Report, Error> {
        let (gh, dir) = (self.gh, self.dir);
        let link = given(link);
        let reported = match &mut self.read {
            Some(reported) => reported,
            unread => unread.insert(Reported::read(gh, dir, self.commit)?),
        };
        let Some(check) = reported.take(name, link) else {
            return Ok(Report::NotQuoted(format!(
                "GitHub no longer lists this failure on {}, so what it reported is not known{}",
                self.commit,
                its_page(link)
            )));
        };
        let (run, description) = (check.database_id, check.description.clone());
        let writer = check.writer();
        let heard = reported.judge.trusts_account(writer.as_ref())?;
        let words = match run {
            Some(run) => {
                let run = run.to_string();
                let left = LeftByRun::read(gh, dir, &run)?;
                match heard {
                    true => left.in_words(gh, dir)?,
                    false => left.counted(),
                }
            }
            None => given(description.as_deref()).map(|description| match heard {
                true => start_of(description, TEXT_CHARS),
                false => String::from("a description"),
            }),
        };
        Ok(match (words, heard) {
            (Some(words), true) => Report::Quoted(words),
            (Some(counted), false) => Report::NotQuoted(format!(
                "{LEFT_OUT}: {counted}, since {} wrote that, whose text the factory does not read",
                writer
                    .and_then(|writer| writer.name())
                    .unwrap_or_else(|| String::from("an account GitHub does not name"))
            )),
            (None, _) => {
                let nothing = match run {
                    Some(_) => A_RUN_LEFT_NOTHING,
                    None => "it left no description on GitHub",
                };
                Report::NotQuoted(format!("{nothing}{}", its_page(link)))
            }
        })
    }
}

fn its_page(link: Option<&str>) -> String {
    match link {
        Some(link) => format!("; its page is {link}"),
        None => String::from(", and it has no link"),
    }
}

pub(crate) fn left_by_job(gh: &Gh, dir: &Path, job: &str) -> Result<Option<String>, Error> {
    LeftByRun::read(gh, dir, job)?.in_words(gh, dir)
}

#[derive(Deserialize)]
struct CheckRun {
    output: Output,
}

#[derive(Deserialize)]
struct Output {
    title: Option<String>,
    summary: Option<String>,
    text: Option<String>,
    #[serde(default)]
    annotations_count: usize,
}

struct LeftByRun<'a> {
    run: &'a str,
    output: Output,
}

impl<'a> LeftByRun<'a> {
    fn read(gh: &Gh, dir: &Path, run: &'a str) -> Result<LeftByRun<'a>, Error> {
        let path = format!("repos/{{owner}}/{{repo}}/check-runs/{run}");
        let answer = gh.run(dir, &["api", &path])?;
        let CheckRun { output } = serde_json::from_str(&answer)
            .map_err(|error| not_as_asked(gh, &format!("check run {run}"), &answer, &error))?;
        Ok(LeftByRun { run, output })
    }

    fn counted(&self) -> Option<String> {
        let Output {
            title,
            summary,
            text,
            annotations_count,
        } = &self.output;
        let mut left: Vec<String> = [("title", title), ("summary", summary), ("text", text)]
            .into_iter()
            .filter(|(_, words)| given(words.as_deref()).is_some())
            .map(|(what, _)| format!("a {what}"))
            .collect();
        if *annotations_count > 0 {
            left.push(count_of(*annotations_count, "note"));
        }
        (!left.is_empty()).then(|| left.join(", "))
    }

    fn in_words(&self, gh: &Gh, dir: &Path) -> Result<Option<String>, Error> {
        let notes = match self.output.annotations_count {
            0 => Vec::new(),
            _ => self.notes(gh, dir)?,
        };
        let title = given(self.output.title.as_deref());
        let summary = given(self.output.summary.as_deref());
        let text = given(self.output.text.as_deref());
        let mut parts = Vec::new();
        parts.extend(title.map(|title| start_of(&on_one_line(title), TITLE_CHARS)));
        parts.extend(summary.map(|summary| start_of(summary, TEXT_CHARS)));
        parts.extend(notes_in_words(notes));
        parts.extend(
            text.map(|text| match parts.len() > usize::from(title.is_some()) {
                true => format!(
                    "It also left a text of {}, not shown here.",
                    count_of(text.chars().count(), "character")
                ),
                false => start_of(text, TEXT_CHARS),
            }),
        );
        Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
    }

    fn notes(&self, gh: &Gh, dir: &Path) -> Result<Vec<Note>, Error> {
        let run = self.run;
        let path = format!("repos/{{owner}}/{{repo}}/check-runs/{run}/annotations?per_page=100");
        let answer = gh.run(dir, &["api", &path, "--paginate"])?;
        let pages: Vec<Vec<Note>> =
            all_pages(gh, &format!("the notes of check run {run}"), &answer)?;
        Ok(pages.into_iter().flatten().collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Level {
    Failure,
    Warning,
    Notice,
    #[serde(other)]
    Unmarked,
}

impl Level {
    const ALL: [Level; 4] = [
        Level::Failure,
        Level::Warning,
        Level::Notice,
        Level::Unmarked,
    ];

    fn noun(self) -> &'static str {
        match self {
            Level::Failure => "failure",
            Level::Warning => "warning",
            Level::Notice => "notice",
            Level::Unmarked => "unmarked note",
        }
    }
}

#[derive(Deserialize)]
struct Note {
    path: Option<String>,
    start_line: Option<u64>,
    annotation_level: Option<Level>,
    title: Option<String>,
    message: Option<String>,
}

impl Note {
    fn level(&self) -> Level {
        self.annotation_level.unwrap_or(Level::Unmarked)
    }

    fn in_words(&self) -> String {
        let place = match (given(self.path.as_deref()), self.start_line) {
            (Some(path), Some(line)) => format!(" at {}:{line}", on_one_line(path)),
            (Some(path), None) => format!(" in {}", on_one_line(path)),
            (None, _) => String::new(),
        };
        let said: Vec<&str> = [&self.title, &self.message]
            .into_iter()
            .filter_map(|words| given(words.as_deref()))
            .collect();
        let said = start_of(&said.join(": "), NOTE_CHARS);
        let said: Vec<&str> = said.lines().collect();
        format!("- {}{place}: {}", self.level().noun(), said.join("\n  "))
    }
}

fn notes_in_words(mut notes: Vec<Note>) -> Option<String> {
    if notes.is_empty() {
        return None;
    }
    notes.sort_by_key(Note::level);
    let of_each_level: Vec<String> = Level::ALL
        .into_iter()
        .map(|level| {
            let of_it = notes.iter().filter(|note| note.level() == level);
            (level, of_it.count())
        })
        .filter(|(_, count)| *count > 0)
        .map(|(level, count)| count_of(count, level.noun()))
        .collect();
    let mut lines = vec![format!(
        "It left {}: {}.",
        count_of(notes.len(), "note"),
        of_each_level.join(", ")
    )];
    lines.extend(notes.iter().take(NOTES_SHOWN).map(Note::in_words));
    let left_out = notes.len().saturating_sub(NOTES_SHOWN);
    if left_out > 0 {
        lines.push(format!(
            "{} left out here.",
            count_of(left_out, "more note")
        ));
    }
    Some(lines.join("\n"))
}
