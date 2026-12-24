use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use lane::Gh;
use serde::Deserialize;
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Hand, UnitId, UnitName, json};

use crate::journal::{self, Choice, Worked};
use crate::manifest::{AsWritten, Manifest};
use crate::materialize::ID;
use crate::referred::{LeftOut, Referred, Taken};
use crate::split::{Split, assigned_split, refuse_goals_split_among};
use crate::trial::ASSIGNMENT;

const UNIT: &str = "unit";
const ATTEMPT: &str = "attempt";
const BASE: &str = "base";
const GOAL: &str = "goal";
const SPLIT: &str = "split";

#[derive(Debug, Clone, Copy)]
pub struct Cut<'a> {
    pub unit: &'a str,
    pub only: Option<UnitId>,
    pub id: &'a str,
    pub attempt: u32,
    pub base: Option<&'a str>,
    pub goal: Option<&'a str>,
    pub split: Option<Split>,
}

#[derive(Debug)]
pub struct CutCase {
    pub at: PathBuf,
    pub title: String,
    pub goal: String,
    pub base: String,
    pub landed: Option<String>,
    pub split: Split,
    pub kept: Vec<u64>,
    pub left_out: Vec<LeftOut>,
    pub choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct GatheredIssue {
    title: String,
    #[serde(deserialize_with = "Option::deserialize")]
    parent: Option<Parent>,
    #[serde(rename = "reasonForRequestNotWorkToDo")]
    about_its_parent: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Parent {
    number: u64,
    url: String,
}

pub(crate) fn command() -> Command {
    Command::new("cut")
        .about("Write a case's file from what the journal holds of a unit a lane worked")
        .long_about(format!("Write cases/<id>.toml in the checkout for one attempt of a unit, reading the journal and changing nothing in it, and GitHub for the texts below. The title and the goal come from the issue the attempt gathered as {ASSIGNMENT}: the goal is the key of the issue's parent, or the unit's own key when it has none. A unit that is no GitHub issue and gathered none gives its own title and key. The base is where the attempt started, and the landed revision is the commit that reached the branch, never the one a session handed in. A unit that has not landed gets a file with no landed revision.\n\nThe case holds each file as the attempt's first session was given it. A file gathered again later keeps that first session's content, and one gathered only later is left out. The answer names each such file and which gather was kept.\n\nWhen the gathered issue refers to other issues or pull requests of its repository, in its title, body or comments or as its parent, sub-issue or blocker or an issue it blocks, the table referred keeps the title and body of each as they stood when the attempt began to gather. A session of a trial reads them with github_read. What those texts refer to in turn is not followed, and no comment is kept. A text is left out, and named with the reason, when that earlier form cannot be known, when another account wrote it, and when it is a pull request of the unit itself or one that was open then and closes the case's issue, since it may be what solved the case. Committing the file publishes the texts with it.\n\nIt refuses, writing nothing, an id that is taken, an attempt with no finished gather or that did not start afresh from its base, one whose first session's content cannot be told, and a split that would put cases of one goal on both sides. When GitHub does not answer, it writes nothing either."))
        .arg(
            Arg::new(UNIT)
                .value_name("UNIT")
                .required(true)
                .value_parser(value_parser!(UnitName))
                .help("The unit, which must have a key: its id, its key, OWNER/REPO#N or issue:N"),
        )
        .arg(
            Arg::new(ID)
                .long(ID)
                .required(true)
                .help("The new case's id: lowercase letters, digits and dashes, starting with a letter or digit"),
        )
        .arg(
            Arg::new(ATTEMPT)
                .long(ATTEMPT)
                .value_name("N")
                .default_value("1")
                .value_parser(value_parser!(u32))
                .help("The attempt whose assignment the case replays"),
        )
        .arg(
            Arg::new(BASE)
                .long(BASE)
                .value_name("COMMIT")
                .help("The full id of the commit the attempt started from; needed only to tell apart units that used one key, when the unit is not named by its id"),
        )
        .arg(
            Arg::new(GOAL)
                .long(GOAL)
                .value_name("KEY")
                .help("The goal's key, in place of the one the gathered issue gives; needed when the journal does not say which issue is the parent"),
        )
        .arg(
            Arg::new(SPLIT)
                .long(SPLIT)
                .value_parser(value_parser!(Split))
                .help("The side the case is on, in place of the one the goal's hash gives; cases of one goal share it"),
        )
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let text = |name| matches.get_one::<String>(name).map(String::as_str);
    let id = text(ID).context("cut needs --id")?;
    let name = matches
        .get_one::<UnitName>(UNIT)
        .context("cut needs a unit")?;
    let named = hand.unit_named(name)?;
    let (unit, _) = hand.tracker().show(named)?;
    let key = unit.key.with_context(|| {
        format!(
            "\"{}\" (unit {named}) has no key, and a case names its unit by one",
            unit.title
        )
    })?;
    let asked = Cut {
        unit: &key,
        only: name.id(),
        id,
        attempt: *matches
            .get_one::<u32>(ATTEMPT)
            .context("cut needs --attempt")?,
        base: text(BASE),
        goal: text(GOAL),
        split: matches.get_one::<Split>(SPLIT).copied(),
    };
    let made = cut(hand.root()?, hand.state_dir(), hand.gh(), &asked)?;
    let landing = match &made.landed {
        Some(landed) => format!("landed as {landed}"),
        None => String::from(
            "with no landed revision, because its unit has not landed: once it has, remove the file and cut the case again",
        ),
    };
    let left_out: String = made
        .left_out
        .iter()
        .map(|LeftOut { number, why }| format!("\nleft out #{number}: {why}"))
        .collect();
    hand.show(
        &format!(
            "{} ({id}) is at {}, {}, {landing}{}\nkept the text of {} issues and pull requests its issue refers to{left_out}",
            made.title,
            made.at.display(),
            made.split.name(),
            made.choices
                .iter()
                .map(|choice| format!("\n{}", choice.in_words()))
                .collect::<String>(),
            made.kept.len(),
        ),
        &json!({
            "id": id,
            "title": made.title,
            "path": made.at,
            "goal": made.goal,
            "split": made.split.name(),
            "base": made.base,
            "landed": made.landed,
            "kept": made.kept,
            "left_out": made.left_out,
            "gathered_again_or_later": made.choices,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

pub fn cut(root: &Path, state_dir: &Path, gh: &Gh, asked: &Cut<'_>) -> anyhow::Result<CutCase> {
    let Cut {
        unit, id, attempt, ..
    } = *asked;
    let span = tracing::info_span!("case", case = id, key = unit, attempt);
    let _entered = span.enter();
    let made = write(root, state_dir, gh, asked)
        .with_context(|| format!("cannot cut the case {id} from the unit {unit}"))?;
    tracing::info!(
        name: "case.cut",
        case = id,
        title = made.title,
        goal = made.goal,
        split = made.split.name(),
        base = made.base,
        landed = made.landed,
        kept = made.kept.len(),
        left_out = made.left_out.len(),
        "case.cut"
    );
    Ok(made)
}

fn write(root: &Path, state_dir: &Path, gh: &Gh, asked: &Cut<'_>) -> anyhow::Result<CutCase> {
    let at = Manifest::unused_path(root, asked.id)?;
    let Worked {
        unit_title,
        base,
        files,
        landed,
        took,
        own_branch,
        own_pull_requests,
        choices,
    } = journal::worked(state_dir, asked)?;
    let issue: Option<GatheredIssue> = files
        .get(ASSIGNMENT)
        .map(|text| serde_json::from_str(text))
        .transpose()
        .with_context(|| format!("the gathered {ASSIGNMENT} does not describe an issue"))?;
    let goal = match asked.goal {
        Some(goal) => goal.to_owned(),
        None => goal_of(asked.unit, issue.as_ref())?,
    };
    let mut written = AsWritten {
        title: issue.map_or(unit_title, |issue| issue.title),
        synthetic: false,
        unit: Some(asked.unit.to_owned()),
        attempt: Some(asked.attempt),
        base: Some(base.clone()),
        landed: landed.clone(),
        split: asked.split.unwrap_or_else(|| assigned_split(&goal)),
        goal,
        gate: None,
        owner_choice: None,
        test_paths: None,
        also_told: None,
        referred: None,
        fingerprint: None,
        sealed_check: None,
        recorded_answer: None,
    };
    let manifest = Manifest::described_by(asked.id, &written.to_toml()?)?;
    manifest.refuse_goal_that_is_no_key(asked.id)?;
    manifest.refuse_short_revisions()?;
    let cases = Manifest::read_all(root)?;
    refuse_goals_split_among(
        cases
            .iter()
            .map(|(id, case)| (id.as_str(), case))
            .chain(std::iter::once((asked.id, &manifest))),
    )?;
    written.referred = match (lane::issue_of_key(asked.unit), files.get(ASSIGNMENT)) {
        (Some(issue), Some(gathered)) => Referred::at_the_take(
            root,
            gh,
            &Taken {
                issue: &issue,
                gathered,
                took,
                landed: landed.as_deref(),
                own_branch: &own_branch,
                own_pull_requests: &own_pull_requests,
            },
        )?,
        _ => None,
    };
    let text = written.to_toml()?;
    Manifest::described_by(asked.id, &text)?;
    Manifest::write_new(&at, &text)?;
    let (kept, left_out) = written.referred.map(Referred::numbers).unwrap_or_default();
    Ok(CutCase {
        at,
        title: manifest.title,
        goal: manifest.goal,
        base,
        landed,
        split: manifest.split,
        kept,
        left_out,
        choices,
    })
}

fn goal_of(unit: &str, issue: Option<&GatheredIssue>) -> anyhow::Result<String> {
    match issue {
        Some(GatheredIssue {
            parent: Some(parent),
            ..
        }) => parent.key(),
        Some(GatheredIssue {
            about_its_parent: Some(_),
            ..
        }) => bail!(
            "its issue has a parent the attempt was not told the number of, so the journal does not say which goal it serves: give the parent's key with --{GOAL}"
        ),
        None if lane::issue_of_key(unit).is_some() => bail!(
            "the attempt gathered no {ASSIGNMENT}, so the journal does not say whether its issue has a parent: give the parent's key, or the unit's own when it has none, with --{GOAL}"
        ),
        Some(_) | None => Ok(unit.to_owned()),
    }
}

impl Parent {
    fn key(&self) -> anyhow::Result<String> {
        let Parent { number, url } = self;
        let repo = url
            .strip_suffix(&format!("/issues/{number}"))
            .and_then(|repo| repo.split_once("://"))
            .and_then(|(_, at)| at.split_once('/'))
            .map(|(_, repo)| repo)
            .filter(|repo| {
                matches!(repo.split('/').collect::<Vec<_>>()[..], [owner, name] if !owner.is_empty() && !name.is_empty())
            })
            .with_context(|| {
                format!("the url of its issue's parent is {url:?}, which names no issue {number} of a repository: give the parent's key with --{GOAL}")
            })?;
        Ok(wf::issue_key(repo, *number))
    }
}
