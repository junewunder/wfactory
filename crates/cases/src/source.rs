use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Hand, json};

use crate::also_told::AlsoTold;
use crate::check::NO_VERDICT;
use crate::manifest::Manifest;
use crate::materialize::{ID, id};
use crate::trial::ASSIGNMENT;
use crate::{ASSIGNMENT_DIR, CASES_DIR};

const LATER: &str = "later";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reading {
    number: u64,
    url: String,
    title: String,
    body: String,
    state: String,
    labels: Vec<String>,
    comments: Vec<Comment>,
    comments_left_out: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct Comment {
    url: String,
    body: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum Answer {
    Compared(Since),
    Unknown { reason: String },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Since {
    title: Text,
    body: Text,
    state: ThenAndNow<String>,
    labels: Labels,
    comments: Vec<CommentSince>,
    comments_left_out: ThenAndNow<Option<u64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Text {
    Same,
    Edited,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct ThenAndNow<T> {
    then: T,
    now: T,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Labels {
    added: Vec<String>,
    removed: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct CommentSince {
    url: String,
    since: Fate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Fate {
    Same,
    Edited,
    Deleted,
    DeletedOrLeftOut,
    Added,
    AddedOrLeftOutThen,
}

pub(crate) fn command() -> Command {
    Command::new("source")
        .about("Say which parts of a materialized case's issue were edited, deleted or added after its worker took it")
        .long_about("Compare the issue the case's worker was given, assignment/assignment.json of the materialized case, with a later reading of the same issue in the same JSON shape. No GitHub call is made.\n\nThe title and the body are the same or edited. Each comment, matched by its url, is the same, edited, deleted since or added since. A reading leaves out comments by accounts the factory does not read and counts them, so when the later one left any out, or does not say, a comment missing from it is deleted or left out. In the same way one that is new to it is added or left out at the take. The state and the labels are given as they changed. The texts themselves are not printed.\n\nWhen the later file cannot be read, is not such a reading or is of another issue, the answer is unknown, with the reason, and the exit code is 75. A case that is not materialized, or holds no gathered issue, is refused: a later reading alone says nothing about the earlier wording.")
        .arg(id())
        .arg(
            Arg::new(LATER)
                .long(LATER)
                .value_name("FILE")
                .required(true)
                .value_parser(value_parser!(PathBuf))
                .help("A later reading of the issue, in the JSON shape of the case's assignment.json"),
        )
}

pub(crate) fn run(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let later = matches
        .get_one::<PathBuf>(LATER)
        .context("name a later reading with --later")?;
    let (manifest, _) = Manifest::as_written(hand.root()?, id)?;
    let span = tracing::info_span!(
        "case",
        case = id,
        key = manifest.unit(),
        attempt = manifest.past().map(|past| past.attempt)
    );
    let _entered = span.enter();
    let gathered = gathered(&hand.state_dir().join(CASES_DIR).join(id), id)
        .with_context(|| format!("cannot compare the issue of {} ({id})", manifest.title))?;
    let also_told = manifest.past().and_then(|past| past.also_told.as_ref());
    let answer = since(&gathered, std::fs::read(later), later, also_told);
    let (code, unknown) = match &answer {
        Answer::Compared(_) => (ExitCode::SUCCESS, None),
        Answer::Unknown { reason } => (ExitCode::from(NO_VERDICT), Some(reason)),
    };
    tracing::info!(
        name: "case.source_compared",
        case = id,
        later = %later.display(),
        unknown,
        "case.source_compared"
    );
    hand.show(
        &format!("# {} ({id})\n\n{}", manifest.title, answer.in_words()),
        &json!({ "id": id, "title": manifest.title, "issue": answer }),
    )?;
    Ok(code)
}

fn gathered(case: &Path, id: &str) -> anyhow::Result<Reading> {
    let path = case.join(ASSIGNMENT_DIR).join(ASSIGNMENT);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound && case.exists() => bail!(
            "{} holds no gathered {ASSIGNMENT}, and a later reading alone says nothing about the earlier wording",
            case.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => bail!(
            "it is not materialized, and a later reading alone says nothing about the earlier wording: run case materialize {id} first"
        ),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };
    Reading::of(&bytes).map_err(|why| {
        anyhow::anyhow!(
            "{} does not say how the issue read at the take: {why}",
            path.display()
        )
    })
}

fn since(
    gathered: &Reading,
    later: std::io::Result<Vec<u8>>,
    path: &Path,
    also_told: Option<&AlsoTold>,
) -> Answer {
    let read = later
        .map_err(|error| error.to_string())
        .and_then(|bytes| Reading::of(&bytes))
        .map_err(|why| format!("cannot read an issue in {}: {why}", path.display()))
        .and_then(|later| gathered.refuse_another_issue(&later).map(|()| later));
    match read {
        Ok(mut later) => {
            if let Some(told) = also_told {
                later.body = told.ending(&later.body);
            }
            Answer::Compared(Since::between(gathered, &later))
        }
        Err(reason) => Answer::Unknown { reason },
    }
}

impl Reading {
    fn of(bytes: &[u8]) -> Result<Reading, String> {
        let reading: Reading =
            serde_json::from_slice(bytes).map_err(|error| format!("it is no reading: {error}"))?;
        let mut seen = BTreeSet::new();
        match reading
            .comments
            .iter()
            .find(|comment| !seen.insert(&comment.url))
        {
            Some(twice) => Err(format!(
                "it lists the comment {} twice, so comments cannot be matched by url",
                twice.url
            )),
            None => Ok(reading),
        }
    }

    fn comment(&self, url: &str) -> Option<&Comment> {
        self.comments.iter().find(|comment| comment.url == url)
    }

    fn refuse_another_issue(&self, later: &Reading) -> Result<(), String> {
        if (self.number, &self.url) == (later.number, &later.url) {
            return Ok(());
        }
        Err(format!(
            "the later reading is of another issue: number {} at {}, where the case's is number {} at {}",
            later.number, later.url, self.number, self.url
        ))
    }
}

impl Since {
    fn between(gathered: &Reading, later: &Reading) -> Since {
        Since {
            title: Text::between(&gathered.title, &later.title),
            body: Text::between(&gathered.body, &later.body),
            state: ThenAndNow {
                then: gathered.state.clone(),
                now: later.state.clone(),
            },
            labels: Labels {
                added: missing_from(&gathered.labels, &later.labels),
                removed: missing_from(&later.labels, &gathered.labels),
            },
            comments: comments_by_url(gathered, later),
            comments_left_out: ThenAndNow {
                then: gathered.comments_left_out,
                now: later.comments_left_out,
            },
        }
    }

    fn in_words(&self) -> String {
        let state = match &self.state {
            ThenAndNow { then, now } if then == now => format!("same: {now}"),
            ThenAndNow { then, now } => format!("changed: {then} at the take, {now} later"),
        };
        let comments = match self.comments.as_slice() {
            [] => String::from("none in either reading"),
            comments => comments
                .iter()
                .map(|comment| format!("- {}: {}", comment.url, comment.since.in_words()))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        let count =
            |left_out: Option<u64>| left_out.map_or(String::from("unknown"), |n| n.to_string());
        let left_out = format!(
            "{} at the take, {} later",
            count(self.comments_left_out.then),
            count(self.comments_left_out.now)
        );
        [
            ("title", self.title.in_words().to_owned()),
            ("body", self.body.in_words().to_owned()),
            ("state", state),
            ("labels", self.labels.in_words()),
            ("comments", comments),
            ("comments left out of the readings", left_out),
        ]
        .map(|(name, words)| format!("## {name}\n{words}\n"))
        .join("\n")
    }
}

fn comments_by_url(gathered: &Reading, later: &Reading) -> Vec<CommentSince> {
    let gone = match later.comments_left_out {
        Some(0) => Fate::Deleted,
        _ => Fate::DeletedOrLeftOut,
    };
    let new = match gathered.comments_left_out {
        Some(0) => Fate::Added,
        _ => Fate::AddedOrLeftOutThen,
    };
    let at_the_take = gathered.comments.iter().map(|comment| {
        let since = match later.comment(&comment.url) {
            Some(now) if now.body == comment.body => Fate::Same,
            Some(_) => Fate::Edited,
            None => gone,
        };
        (comment, since)
    });
    let only_later = later
        .comments
        .iter()
        .filter(|comment| gathered.comment(&comment.url).is_none())
        .map(|comment| (comment, new));
    at_the_take
        .chain(only_later)
        .map(|(comment, since)| CommentSince {
            url: comment.url.clone(),
            since,
        })
        .collect()
}

fn missing_from(there: &[String], labels: &[String]) -> Vec<String> {
    labels
        .iter()
        .filter(|label| !there.contains(label))
        .cloned()
        .collect()
}

impl Answer {
    fn in_words(&self) -> String {
        match self {
            Answer::Compared(since) => since.in_words(),
            Answer::Unknown { reason } => format!("unknown: {reason}"),
        }
    }
}

impl Text {
    fn between(then: &str, now: &str) -> Text {
        if then == now {
            Text::Same
        } else {
            Text::Edited
        }
    }

    fn in_words(self) -> &'static str {
        match self {
            Text::Same => "same",
            Text::Edited => "edited",
        }
    }
}

impl Labels {
    fn in_words(&self) -> String {
        let changes: Vec<String> = [("added", &self.added), ("removed", &self.removed)]
            .into_iter()
            .filter(|(_, labels)| !labels.is_empty())
            .map(|(change, labels)| format!("{change} since: {}", labels.join(", ")))
            .collect();
        if changes.is_empty() {
            String::from("same")
        } else {
            changes.join("\n")
        }
    }
}

impl Fate {
    fn in_words(self) -> &'static str {
        match self {
            Fate::Same => "same",
            Fate::Edited => "edited",
            Fate::Deleted => "deleted since",
            Fate::DeletedOrLeftOut => "deleted since, or left out of the later reading",
            Fate::Added => "added since",
            Fate::AddedOrLeftOutThen => "added since, or left out at the take",
        }
    }
}

#[cfg(test)]
mod tests;
