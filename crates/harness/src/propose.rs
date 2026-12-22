#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use serde::Deserialize;
use wf::anyhow::{self, Context, Result, bail, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{Factory, Gh, Hand, Issue, Timestamp, json};

const NAME: &str = "propose";
pub const PROPOSED: &str = "proposed";
const SOURCE_LINE: &str = "Proposed by wfactory from the source key: ";
const LOCK_FILE: &str = "propose.lock";
const MOST_ISSUES: usize = 5000;
const FIELDS: &str = "number,title,body,state,labels,createdAt";
const CLOSE_SHARED: usize = 4;
const CLOSE_OF: usize = 5;

pub const PROPOSALS: Proposals = Proposals {
    on: false,
    a_day: 1,
};

#[derive(Debug, Clone, Copy)]
pub struct Proposals {
    on: bool,
    a_day: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    title: String,
    body: String,
    source_key: String,
    #[serde(default)]
    labels: Vec<String>,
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
            .about("File one drafted issue labelled proposed, for the owner to admit or close")
            .after_help("Refuses a draft that asks for any other label, one whose source key is on an issue already, open or closed, one whose title is close to an open issue's, and any draft once the day's cap is reached. A day is a UTC day. Two titles are close when at least four fifths of their distinct words are shared, whatever the order or case."),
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

pub fn source_keys(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .filter_map(|line| line.strip_prefix(SOURCE_LINE).map(str::trim))
}

impl Draft {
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
        if let Some(label) = self.labels.iter().find(|label| *label != PROPOSED) {
            bail!(
                "the draft asks for the label {label}: a proposal gets {PROPOSED} and no other, and only the owner admits work, so remove it from the draft's labels"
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
        ensure!(
            self.on,
            "proposing is off: the owner's decision on whether the factory may file issues that propose its own work (#642) keeps it off until the first complete loop (#657) has run once"
        );
        draft.check()?;
        let lock = state_dir.join(LOCK_FILE);
        let _one_at_a_time = File::create(&lock)
            .and_then(|file| file.lock().map(|()| file))
            .with_context(|| format!("cannot lock {}", lock.display()))?;
        self.room_for(draft, &existing(gh, root, repo)?, now)?;
        let url = gh.run(
            root,
            &[
                "issue",
                "create",
                "--repo",
                repo,
                "--title",
                &draft.title,
                "--body",
                &draft.body(),
                "--label",
                PROPOSED,
            ],
        )?;
        tracing::info!(
            name: "issue.proposed",
            url,
            source_key = draft.source_key,
            "issue.proposed"
        );
        Ok(url)
    }

    fn room_for(self, draft: &Draft, existing: &[Existing], now: Timestamp) -> Result<()> {
        if let Some(Existing { issue, .. }) = existing
            .iter()
            .find(|it| source_keys(&it.issue.body).any(|key| key == draft.source_key))
        {
            bail!(
                "issue #{} ({}) already carries the source key {}: a source is proposed once, even if the owner closed it",
                issue.number,
                issue.state.to_lowercase(),
                draft.source_key
            );
        }
        if let Some(Existing { issue, .. }) = existing
            .iter()
            .find(|it| it.issue.is_open() && close(&it.issue.title, &draft.title))
        {
            bail!(
                "the title is close to that of open issue #{}: add to that issue instead",
                issue.number
            );
        }
        let today = existing
            .iter()
            .filter(|it| it.issue.has_label(PROPOSED) && utc_day(it.created_at) == utc_day(now))
            .count();
        ensure!(
            today < self.a_day,
            "the cap of {} proposed a day is reached, with {today} filed today (UTC): try again tomorrow",
            self.a_day
        );
        Ok(())
    }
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

fn close(one: &str, other: &str) -> bool {
    let (one, other) = (words(one), words(other));
    let shared = one.intersection(&other).count();
    let all = one.union(&other).count();
    all > 0 && shared * CLOSE_OF >= all * CLOSE_SHARED
}
