#[cfg(test)]
pub mod tests;

use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};

use crate::intake::issues::{Issues, Writer};
use issue_reading::voice::{Named, SOURCE_LINE, named_in_mark, source_keys};
use jiff::tz::TimeZone;
use lane::issue_comments::Filing;
use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context, Result, bail, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{Factory, Gh, Hand, Issue, Timestamp, json};

const NAME: &str = "propose";
const LOCK_FILE: &str = "propose.lock";
const MOST_ISSUES: usize = 5000;
const FIELDS: &str = "number,title,body,state,labels,createdAt";
const CLOSE_SHARED: usize = 4;
const CLOSE_OF: usize = 5;

pub const PROPOSALS: Proposals = Proposals { a_day: 1 };

#[derive(Debug, Clone, Copy)]
pub struct Proposals {
    a_day: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    title: String,
    body: String,
    source_key: String,
    #[serde(default)]
    labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tried {
    pub ended: Ended,
    pub passed_over: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Filed { url: String },
    NoneLeft,
    AtTheCap { why: String },
}

#[derive(Deserialize)]
struct Existing {
    #[serde(flatten)]
    issue: Issue,
    #[serde(rename = "createdAt")]
    created_at: Timestamp,
}

#[derive(Args)]
struct Propose {
    #[arg(
        long,
        value_name = "FILE",
        help = "The draft, as a JSON object with title, body and source_key: a name for what the proposal came from, the same each time"
    )]
    from: PathBuf,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Propose::augment_args(
        Command::new(NAME)
            .about("File one drafted issue without wf-ready, for someone who may approve work for the project to accept or close")
            .after_help("In a terminal, files under the signed-in account and names it. Without a terminal, requires write access or keeps the draft in the state directory. The command unapproved lists the issues nobody has approved yet. Refuses a draft that asks for a label, one whose source key is on an issue already, open or closed, one whose title is close to an open issue's unless each title holds the source key of its own proposal, and any ordinary proposal once the UTC day's cap is reached. A draft kept by report_defect is exempt from the cap and does not use it up. With write access it gets the bug label. Two titles are close when at least four fifths of their distinct words are shared, whatever the order or case."),
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let Propose { from } = Propose::from_arg_matches(matches)?;
    let draft = Draft::read(&from)?;
    let root = hand.root()?;
    let repo = (crate::QUEUE.repository)(root).map_err(anyhow::Error::msg)?;
    let url = PROPOSALS.file(
        &crate::github(),
        root,
        &repo,
        hand.state_dir(),
        &draft,
        hand.now(),
    )?;
    hand.show(&format!("proposed {url}"), &json!({ "url": url }))
}

impl Draft {
    pub fn new(title: String, body: String, source_key: String) -> Draft {
        Draft {
            title,
            body,
            source_key,
            labels: Vec::new(),
        }
    }

    fn read(path: &Path) -> Result<Draft> {
        let text = std::fs::read(path)
            .with_context(|| format!("cannot read the draft {}", path.display()))?;
        serde_json::from_slice(&text).with_context(|| {
            format!(
                "{} is not a draft: write a JSON object with title, body and source_key",
                path.display()
            )
        })
    }

    fn check(&self) -> Result<()> {
        if let Some(label) = self.labels.first() {
            bail!(
                "the draft asks for the label {label}: remove it from the draft's labels. A proposal is filed with none so that someone who may approve work for the project can decide whether to admit it"
            );
        }
        ensure!(
            self.title.lines().count() == 1 && !words(&self.title).is_empty(),
            "the draft's title must be one line with a word in it"
        );
        let key = &self.source_key;
        ensure!(
            key.lines().count() == 1 && key.trim() == key,
            "the draft's source_key must be one line with no space around it"
        );
        ensure!(
            source_keys(&self.body).next().is_none(),
            "the draft's body has a line that starts with \"{SOURCE_LINE}\": remove it, since it would claim another source, and the draft's own is added when it is filed"
        );
        Ok(())
    }

    fn body(&self) -> String {
        format!(
            "{}\n\n{SOURCE_LINE}{}",
            self.body.trim_end(),
            self.source_key
        )
    }

    fn is_defect(&self) -> bool {
        defect_key(&self.body).as_deref() == Some(&self.source_key)
    }

    fn already_in(&self, existing: &[Existing]) -> Option<String> {
        if let Some(Existing { issue, .. }) = existing.iter().find(|it| {
            source_keys(&it.issue.body).any(|key| key == self.source_key)
                || defect_key(&it.issue.body).as_deref() == Some(&self.source_key)
        }) {
            return Some(format!(
                "issue #{} ({}) already carries the source key {}: a source is proposed once, even if the issue was closed",
                issue.number,
                issue.state.to_lowercase(),
                self.source_key
            ));
        }
        existing
            .iter()
            .map(|it| &it.issue)
            .find(|issue| {
                issue.is_open()
                    && close(&issue.title, &self.title)
                    && !self.is_told_apart_by_source_from(issue)
            })
            .map(|issue| {
                format!(
                    "the title is close to that of open issue #{}: add to that issue instead",
                    issue.number
                )
            })
    }

    fn is_told_apart_by_source_from(&self, issue: &Issue) -> bool {
        self.title.contains(&self.source_key)
            && !issue.title.contains(&self.source_key)
            && source_keys(&issue.body).any(|key| issue.title.contains(key))
    }

    fn create(&self, issues: &Writer<'_>) -> Result<String> {
        let label = self.is_defect().then_some(crate::DEFECT);
        let url = issues.create_draft(&self.title, &self.body(), label)?;
        tracing::info!(
            name: "issue.proposed",
            url,
            source_key = self.source_key,
            "issue.proposed"
        );
        Ok(url)
    }
}

fn defect_key(body: &str) -> Option<String> {
    match named_in_mark(body)? {
        named @ Named::Defect(key) if !key.is_empty() => Some(named.to_string()),
        _ => None,
    }
}

impl Existing {
    fn counts_toward_cap(&self) -> bool {
        let defect = defect_key(&self.issue.body);
        source_keys(&self.issue.body).any(|key| Some(key) != defect.as_deref())
    }
}

impl Proposals {
    pub fn file(
        self,
        gh: &Gh,
        root: &Path,
        repo: &str,
        state_dir: &Path,
        draft: &Draft,
        now: Timestamp,
    ) -> Result<String> {
        draft.check()?;
        let issues = Issues { gh, root, repo }.writing(Filing::Command, state_dir, draft)?;
        let _one_at_a_time = lock(state_dir)?;
        let existing = existing(gh, root, repo)?;
        if let Some(why) = draft
            .already_in(&existing)
            .or_else(|| self.why_full(draft, &existing, now))
        {
            bail!(why);
        }
        draft.create(&issues)
    }

    pub fn file_first_new(
        self,
        gh: &Gh,
        root: &Path,
        repo: &str,
        state_dir: &Path,
        mut drafts: impl Iterator<Item = Result<Draft>>,
        now: Timestamp,
    ) -> Result<Tried> {
        let _one_at_a_time = lock(state_dir)?;
        let Some(first) = drafts.next().transpose()? else {
            return Ok(Tried {
                ended: Ended::NoneLeft,
                passed_over: Vec::new(),
            });
        };
        first.check()?;
        let issues = Issues { gh, root, repo }.writing(Filing::Automatic, state_dir, &first)?;
        let existing = existing(gh, root, repo)?;
        let mut passed_over = Vec::new();
        for draft in std::iter::once(Ok(first)).chain(drafts) {
            let draft = draft?;
            draft.check()?;
            if let Some(why) = draft.already_in(&existing) {
                passed_over.push(format!("{}: {why}", draft.source_key));
                continue;
            }
            let ended = match self.why_full(&draft, &existing, now) {
                Some(why) => Ended::AtTheCap { why },
                None => Ended::Filed {
                    url: draft.create(&issues)?,
                },
            };
            return Ok(Tried { ended, passed_over });
        }
        Ok(Tried {
            ended: Ended::NoneLeft,
            passed_over,
        })
    }

    fn why_full(self, draft: &Draft, existing: &[Existing], now: Timestamp) -> Option<String> {
        if draft.is_defect() {
            return None;
        }
        let today = existing
            .iter()
            .filter(|it| utc_day(it.created_at) == utc_day(now) && it.counts_toward_cap())
            .count();
        (today >= self.a_day).then(|| {
            format!(
                "the cap of {} proposed a day is reached, with {today} filed today (UTC): try again tomorrow",
                self.a_day
            )
        })
    }
}

fn lock(state_dir: &Path) -> Result<File> {
    let lock = state_dir.join(LOCK_FILE);
    File::create(&lock)
        .and_then(|file| file.lock().map(|()| file))
        .with_context(|| format!("cannot lock {}", lock.display()))
}

fn existing(gh: &Gh, root: &Path, repo: &str) -> Result<Vec<Existing>> {
    let answer = gh.run(
        root,
        &[
            "issue",
            "list",
            "--repo",
            repo,
            "--state",
            "all",
            "--limit",
            &MOST_ISSUES.to_string(),
            "--json",
            FIELDS,
        ],
    )?;
    let existing: Vec<Existing> =
        serde_json::from_str(&answer).context("gh's answer is not a list of issues")?;
    ensure!(
        existing.len() < MOST_ISSUES,
        "{repo} has {MOST_ISSUES} issues or more, so a duplicate could go unseen: raise MOST_ISSUES in crates/harness/src/propose.rs"
    );
    Ok(existing)
}

fn utc_day(at: Timestamp) -> jiff::civil::Date {
    TimeZone::UTC.to_datetime(at).date()
}

fn words(title: &str) -> BTreeSet<String> {
    title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub fn close(one: &str, other: &str) -> bool {
    let (one, other) = (words(one), words(other));
    let shared = one.intersection(&other).count();
    let all = one.union(&other).count();
    all > 0 && shared * CLOSE_OF >= all * CLOSE_SHARED
}
