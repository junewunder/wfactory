#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::path::Path;

use serde::Deserialize;
use wf::anyhow::{self, Context, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{Factory, Gh, Hand, IssueRef, NOT_THE_FACTORYS_WORDS, UnitState, Value, issue_key, json};

use crate::intake::Assignment;
use crate::intake::readiness::{Answered, Quote, Review, on_one_line, review};

const MOST_ISSUES: usize = 5000;
const TITLE_LEFT_OUT: &str = "Title left out";
const NONE_LISTED: &str = "Every approved open issue has a unit.";

#[derive(Args)]
struct Readiness {
    #[arg(
        value_name = "ISSUE",
        required_unless_present = "listed",
        conflicts_with = "listed",
        help = "The issue's number, whether or not it is approved"
    )]
    issue: Option<NonZeroU64>,
    #[arg(
        long,
        help = "Review every approved open issue that has no unit, those that fall short of a question first"
    )]
    listed: bool,
}

#[derive(Deserialize)]
struct Approved {
    id: String,
    number: u64,
    title: String,
}

#[derive(Debug)]
struct Reviewed {
    name: String,
    url: String,
    review: Review,
}

#[derive(Debug)]
struct Unread {
    name: String,
    why: String,
}

#[derive(Debug, Default)]
struct Report {
    reviewed: Vec<Reviewed>,
    unread: Vec<Unread>,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Readiness::augment_args(
            Command::new("readiness")
                .about("Answer the readiness questions about one issue, or about every approved issue with no unit")
                .after_help("Prints each issue with one line per question: the answer, the question and the text that shows it. A yes is what a ready issue answers, except where the question asks for a choice nobody has answered: there it is a no. With --listed, issues that fall short of a question come first and those with only an unknown next. Questions about a defect are asked only of an issue that carries the label for one. The review is advice: the command succeeds whatever the answers, and fails only when an issue cannot be read."),
        ),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let asked = Readiness::from_arg_matches(matches)?;
    let root = hand.root()?.to_path_buf();
    let repo = (crate::QUEUE.repository)(&root).map_err(anyhow::Error::msg)?;
    let gh = crate::github();
    let report = match asked.issue {
        Some(number) => Report {
            reviewed: vec![one(&gh, &root, &repo, number.get())?],
            unread: Vec::new(),
        },
        None => {
            let with_a_unit = keys_with_a_unit(hand)?;
            listed(&gh, &root, &repo, &with_a_unit)?
        }
    };
    hand.show(&report.human(), &report.json())?;
    ensure!(
        report.unread.is_empty(),
        "cannot read {} of the approved issues: {}",
        report.unread.len(),
        report
            .unread
            .iter()
            .map(|it| it.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

fn one(gh: &Gh, root: &Path, repo: &str, number: u64) -> anyhow::Result<Reviewed> {
    let at = IssueRef {
        repo: repo.to_owned(),
        number,
    };
    let read = crate::read_issue(gh, root, &at)
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("cannot read the issue {}", at.key()))?;
    Reviewed::of(&read)
}

fn keys_with_a_unit(hand: &mut Hand<'_>) -> anyhow::Result<BTreeSet<String>> {
    Ok(hand
        .tracker()
        .list(None)?
        .into_iter()
        .filter(|unit| unit.state != UnitState::Dropped)
        .filter_map(|unit| unit.key)
        .collect())
}

fn listed(
    gh: &Gh,
    root: &Path,
    repo: &str,
    with_a_unit: &BTreeSet<String>,
) -> anyhow::Result<Report> {
    let mut approved = approved(gh, root, repo)?;
    approved.retain(|issue| !with_a_unit.contains(&issue_key(repo, issue.number)));
    let texts = approved
        .iter()
        .map(|issue| (issue.number, issue.id.as_str()));
    let trusted = gh.trusted_among(root, "issue", texts)?;
    let mut report = Report::default();
    for issue in &approved {
        if !trusted.text(&issue.id) {
            report.unread.push(Unread {
                name: named(TITLE_LEFT_OUT, issue.number),
                why: NOT_THE_FACTORYS_WORDS.to_owned(),
            });
            continue;
        }
        let at = IssueRef {
            repo: repo.to_owned(),
            number: issue.number,
        };
        match crate::read_issue(gh, root, &at) {
            Ok(read) => report.reviewed.push(Reviewed::of(&read)?),
            Err(why) => report.unread.push(Unread {
                name: named(&issue.title, issue.number),
                why,
            }),
        }
    }
    report.falling_short_first();
    Ok(report)
}

fn approved(gh: &Gh, root: &Path, repo: &str) -> anyhow::Result<Vec<Approved>> {
    let answer = gh.run(
        root,
        &[
            "issue",
            "list",
            "--repo",
            repo,
            "--state",
            "open",
            "--label",
            crate::QUEUE.label,
            "--limit",
            &MOST_ISSUES.to_string(),
            "--json",
            "id,number,title",
        ],
    )?;
    let mut approved: Vec<Approved> =
        serde_json::from_str(&answer).context("gh's answer is not a list of issues")?;
    ensure!(
        approved.len() < MOST_ISSUES,
        "{repo} has {MOST_ISSUES} approved issues or more, so some would go unseen: raise MOST_ISSUES in crates/harness/src/readiness_command.rs"
    );
    approved.sort_by_key(|issue| issue.number);
    Ok(approved)
}

fn named(title: &str, number: u64) -> String {
    format!("{title} (#{number})")
}

impl Reviewed {
    fn of(read: &Assignment) -> anyhow::Result<Reviewed> {
        Ok(Reviewed {
            name: named(&read.title, read.number),
            url: read.url.clone(),
            review: review(read, crate::READINESS)
                .map_err(|twice| anyhow::Error::msg(twice.to_string()))?,
        })
    }

    fn human(&self) -> String {
        std::iter::once(self.name.clone())
            .chain(self.review.answered.iter().map(|it| self.line(it)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn line(&self, answered: &Answered) -> String {
        let evidence: Vec<String> = answered
            .reading
            .evidence
            .iter()
            .map(|quote| self.quoted(quote))
            .collect();
        format!(
            "  {}: {} {}",
            answered.reading.answer.word(),
            answered.asks,
            evidence.join("; ")
        )
        .trim_end()
        .to_owned()
    }

    fn quoted(&self, quote: &Quote) -> String {
        let text = format!("{:?}", on_one_line(&quote.text));
        if quote.url == self.url {
            text
        } else {
            format!("{text} in {}", quote.url)
        }
    }

    fn json(&self) -> Value {
        let questions: Vec<Value> = self
            .review
            .answered
            .iter()
            .map(|it| {
                let evidence: Vec<Value> = it
                    .reading
                    .evidence
                    .iter()
                    .map(|quote| json!({"text": quote.text, "url": quote.url}))
                    .collect();
                json!({
                    "key": it.key,
                    "question": it.asks,
                    "answer": it.reading.answer.word(),
                    "ready_answer": it.ready.word(),
                    "evidence": evidence,
                })
            })
            .collect();
        json!({"issue": self.name, "url": self.url, "questions": questions})
    }
}

impl Report {
    fn falling_short_first(&mut self) {
        self.reviewed.sort_by_key(|it| it.review.standing());
    }

    fn human(&self) -> String {
        let unread = self
            .unread
            .iter()
            .map(|it| format!("{}\n  cannot be read: {}", it.name, it.why));
        let issues: Vec<String> = self
            .reviewed
            .iter()
            .map(Reviewed::human)
            .chain(unread)
            .collect();
        if issues.is_empty() {
            NONE_LISTED.to_owned()
        } else {
            issues.join("\n\n")
        }
    }

    fn json(&self) -> Value {
        let reviewed: Vec<Value> = self.reviewed.iter().map(Reviewed::json).collect();
        let unread: Vec<Value> = self
            .unread
            .iter()
            .map(|it| json!({"issue": it.name, "why": it.why}))
            .collect();
        json!({"issues": reviewed, "unread": unread})
    }
}
