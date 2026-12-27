use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, anyhow, ensure};
use serde::Serialize;
use serde_json::Value;
use wf::Hand;
use wf::clap::{ArgMatches, Command};

use crate::facts::{Fact, historical, marked, prerequisites, sealed_check};
use crate::fingerprint::Fingerprint;
use crate::given::Field;
use crate::journal::{self, Assignment};
use crate::manifest::{Manifest, Origin, Past};
use crate::materialize::{ID, RECORD, id, refuse_drift, started_at_its_base};
use crate::split::Use;
use crate::trial::ASSIGNMENT;
use crate::{CASES_DIR, GIVEN_FILE, Linked, Split, also_told, pack};

const SYNTHETIC: &str = "synthetic";
const UNKNOWN: &str = "unknown";

#[derive(Serialize)]
struct Summary {
    title: String,
    id: String,
    issue: Option<String>,
    base: Option<String>,
    landed: Option<String>,
    split: Split,
    goal: String,
    fingerprint: String,
    gathered: Vec<Gathered>,
    comments: Option<usize>,
    can_establish: CanEstablish,
    #[serde(skip_serializing_if = "Option::is_none")]
    offered: Option<Offered>,
}

#[derive(Serialize)]
struct Gathered {
    name: String,
    bytes: usize,
}

#[derive(Serialize)]
struct CanEstablish {
    sealed_check: Fact,
    owner_decision: Fact,
    prerequisites: Fact<String>,
}

#[derive(Serialize)]
struct Offered {
    checks: Option<Vec<String>>,
    jobs: Option<Vec<String>>,
}

pub(crate) fn command() -> Command {
    Command::new("export")
        .about("Print a summary of a case that is safe to publish, such as in an experiment's record")
        .long_about("Print a summary of a case made of these fields and no others: its title, id, issue, base and landed revisions, split, goal and fingerprint, the name and size of each gathered file, the number of comments its worker was given, and what the case can establish, as case list says it. A development case also has the names of the checks and jobs its first session was offered. A held-out case has none of those, and of its sealed check only whether there is one.\n\nThe issue is its public URL, or synthetic. In JSON a field is null when it has no value or the value is not known. No prompt, assignment text, comment, session, report or path of this machine is printed, and no file is written.\n\nThe inputs come from the journal, or from the materialized case when the journal does not hold the unit. A case that differs from the fingerprint in its file is refused. No --use is asked for, since the case is not opened: when a held-out case is refused, the reason is left out.")
        .arg(id())
}

pub(crate) fn run(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let (root, state_dir) = (hand.root()?, hand.state_dir());
    let (manifest, _) = Manifest::as_written(root, id).map_err(|_| {
        anyhow!("cannot export {id:?}: check that {CASES_DIR}/<id>.toml exists for that id and describes a case")
    })?;
    let span = tracing::info_span!(
        "case",
        case = id,
        key = manifest.unit(),
        attempt = manifest.past().map(|past| past.attempt)
    );
    let _entered = span.enter();
    let title = manifest.title_on_one_line();
    let summary = Summary::of(root, state_dir, id, &manifest).map_err(|why| {
        match manifest.split {
            Split::Development => why.context(format!("cannot export {title} ({id})")),
            Split::HeldOut => anyhow!(
                "cannot export {title} ({id}), and it is held out, so the reason is not printed: case materialize {id} --use {} gives it",
                Use::Evaluation.name()
            ),
        }
    })?;
    tracing::info!(
        name: "case.exported",
        case = id,
        split = manifest.split.name(),
        fingerprint = summary.fingerprint,
        "case.exported"
    );
    hand.show(&summary.in_words(), &serde_json::to_value(&summary)?)?;
    Ok(ExitCode::SUCCESS)
}

impl Summary {
    fn of(root: &Path, state_dir: &Path, id: &str, manifest: &Manifest) -> anyhow::Result<Summary> {
        manifest.refuse_short_revisions()?;
        let past = manifest.past();
        let assignment = match &manifest.origin {
            Origin::Synthetic(synthetic) => synthetic.assignment(root)?,
            Origin::Past(past) => past_assignment(root, state_dir, id, manifest, past)?,
        };
        let fingerprint = Fingerprint::of(root, manifest, &assignment)?;
        refuse_drift(manifest, &fingerprint)?;
        let Assignment { files, given } = assignment;
        let gathered_issue = files.get(ASSIGNMENT);
        let issue: Option<Value> =
            gathered_issue.and_then(|issue| serde_json::from_str(issue).ok());
        let owner_decision = match &manifest.origin {
            Origin::Synthetic(synthetic) => marked(synthetic.owner_choice()),
            Origin::Past(past) => {
                let conn = journal::open(&state_dir.join(journal::DATABASE)).ok();
                historical(conn.as_ref(), past).0
            }
        };
        Ok(Summary {
            title: manifest.title_on_one_line(),
            id: id.to_owned(),
            issue: match past {
                None => Some(SYNTHETIC.to_owned()),
                Some(_) => issue.as_ref().and_then(public_url),
            },
            base: past.map(|past| past.base.clone()),
            landed: past.and_then(|past| past.landed.clone()),
            split: manifest.split,
            goal: manifest.goal.clone(),
            fingerprint: fingerprint.whole,
            comments: issue
                .as_ref()
                .and_then(|issue| issue.get("comments")?.as_array())
                .map(Vec::len),
            can_establish: CanEstablish {
                sealed_check: sealed_check(manifest),
                owner_decision,
                prerequisites: prerequisites(
                    gathered_issue.map(|issue| Linked::of_gathered(issue.as_bytes())),
                ),
            },
            offered: match manifest.split {
                Split::Development => Some(Offered {
                    checks: names(&given.may_run),
                    jobs: names(&given.may_start),
                }),
                Split::HeldOut => None,
            },
            gathered: files
                .into_iter()
                .map(|(name, content)| Gathered {
                    name,
                    bytes: content.len(),
                })
                .collect(),
        })
    }

    fn in_words(&self) -> String {
        let or = |value: &Option<String>, none: &str| value.as_deref().unwrap_or(none).to_owned();
        let listed = |names: &Option<Vec<String>>| match names.as_deref() {
            None => UNKNOWN.to_owned(),
            Some([]) => String::from("none"),
            Some(names) => names.join(", "),
        };
        let gathered: Vec<String> = self
            .gathered
            .iter()
            .map(|file| format!("{} ({} bytes)", file.name, file.bytes))
            .collect();
        let CanEstablish {
            sealed_check,
            owner_decision,
            prerequisites,
        } = &self.can_establish;
        let mut lines = vec![
            ("issue", or(&self.issue, UNKNOWN)),
            ("split", self.split.name().to_owned()),
            ("goal", self.goal.clone()),
            ("base", or(&self.base, "none")),
            ("landed", or(&self.landed, "none")),
            ("fingerprint", self.fingerprint.clone()),
            ("gathered files", gathered.join(", ")),
            (
                "comments",
                self.comments
                    .map_or(UNKNOWN.to_owned(), |count| count.to_string()),
            ),
            ("sealed check", sealed_check.to_string()),
            ("operator decision", owner_decision.to_string()),
            ("prerequisites", prerequisites.to_string()),
        ];
        if let Some(Offered { checks, jobs }) = &self.offered {
            lines.push(("checks offered", listed(checks)));
            lines.push(("jobs offered", listed(jobs)));
        }
        let lines: Vec<String> = lines
            .into_iter()
            .map(|(name, value)| format!("- {name}: {value}"))
            .collect();
        format!("# {} ({})\n\n{}\n", self.title, self.id, lines.join("\n"))
    }
}

fn past_assignment(
    root: &Path,
    state_dir: &Path,
    id: &str,
    manifest: &Manifest,
    past: &Past,
) -> anyhow::Result<Assignment> {
    if journal::holds_unit(state_dir, &past.unit)? {
        return started_at_its_base(root, state_dir, past, manifest.fingerprint.as_ref());
    }
    let case = state_dir.join(CASES_DIR).join(id);
    ensure!(
        case.join(GIVEN_FILE).is_file(),
        "the journal does not hold its unit and it is not materialized: export it where the journal holds it, or bring it here with case pack and case materialize --from"
    );
    ensure!(
        manifest.fingerprint.is_some(),
        "the journal does not hold its unit, and its file records no fingerprint to compare the materialized case with: run case materialize --{RECORD} where the journal holds it, and bring its file here"
    );
    let assignment = pack::inputs_in(&case)?;
    also_told::refuse_told_otherwise(past.also_told.as_ref(), &assignment.files)?;
    Ok(assignment)
}

fn public_url(issue: &Value) -> Option<String> {
    let url = issue.get("url")?.as_str()?;
    let parts: Vec<&str> = url.strip_prefix("https://")?.split('/').collect();
    let [host, owner, repository, "issues", number] = parts[..] else {
        return None;
    };
    let is_plain = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    ([host, owner, repository].into_iter().all(is_plain)
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit()))
    .then(|| url.to_owned())
}

fn names(offered: &Field) -> Option<Vec<String>> {
    offered
        .known()?
        .as_array()?
        .iter()
        .map(|one| Some(one.get("name")?.as_str()?.to_owned()))
        .collect()
}
