use std::cell::OnceCell;
use std::fmt;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, ensure};
use rusqlite::Connection;
use serde::Serialize;
use wf::Hand;
use wf::clap::{ArgMatches, Command};

use crate::journal::{self, Decision, Evidence};
use crate::manifest::{Manifest, Origin, Past};
use crate::owner_choice::{ChoiceKind, OwnerChoice};
use crate::{CASES_DIR, GIVEN_FILE, Linked, Listed, Split, git};

#[derive(Serialize)]
struct Case {
    title: String,
    id: String,
    split: Split,
    origin: &'static str,
    materialized: bool,
    sealed_check: Fact,
    owner_decision: Fact,
    prerequisites: Fact<String>,
}

#[derive(Serialize)]
#[serde(tag = "answer", content = "reason", rename_all = "lowercase")]
enum Fact<Reason = &'static str> {
    Yes(Reason),
    No(Reason),
    Unknown(Reason),
}

impl<Reason: fmt::Display> fmt::Display for Fact<Reason> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fact::Yes(why) => write!(f, "yes ({why})"),
            Fact::No(why) => write!(f, "no ({why})"),
            Fact::Unknown(why) => write!(f, "unknown ({why})"),
        }
    }
}

impl Case {
    fn line(&self) -> String {
        format!(
            "{} ({})  {}  {}  materialized {}  sealed check {}  owner decision {}  prerequisites {}",
            self.title,
            self.id,
            self.split.name(),
            self.origin,
            if self.materialized { "yes" } else { "no" },
            self.sealed_check,
            self.owner_decision,
            self.prerequisites,
        )
    }
}

pub(crate) fn command() -> Command {
    Command::new("list")
        .about("List tracked cases with their split, origin, local materialization, sealed check, owner decision and prerequisites")
        .after_help("A sealed check counts when the manifest names one. An owner decision counts when any session of the attempt asked the owner or ended with needs, or when a synthetic case's manifest marks a choice as unresolved or as answered by the owner. One it marks as delegated to the worker is no owner decision. The options stay in the manifest. Without the journal for that attempt this is unknown. Prerequisites come from the gathered issue. An incomplete list counts more than it shows. An empty list rules out prerequisites only when the gathering says it left out no linked issues. Held-out cases are listed without showing assignments or sealed file names.")
}

pub(crate) fn run(_: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let cases = list(hand.root()?, hand.state_dir())?;
    hand.show_rows(&cases, Case::line)?;
    Ok(ExitCode::SUCCESS)
}

fn list(root: &Path, state_dir: &Path) -> anyhow::Result<Vec<Case>> {
    let journal = OnceCell::new();
    let mut cases = Vec::new();
    for path in git::tracked_manifests(root)? {
        let id = Path::new(&path)
            .file_stem()
            .and_then(|s| s.to_str())
            .with_context(|| format!("expected {CASES_DIR}/<id>.toml, found {path:?}"))?;
        let (manifest, _) = Manifest::as_written(root, id)
            .map_err(|_| anyhow::anyhow!("cannot list {path}: check that it describes a case"))?;
        ensure!(
            !manifest.title.trim().is_empty(),
            "give {path} a title before listing it"
        );
        let span = tracing::info_span!(
            "case.list",
            case = id,
            attempt = manifest.past().map(|past| past.attempt)
        );
        let _entered = span.enter();
        let local = state_dir.join(CASES_DIR).join(id);
        let materialized = local.join(GIVEN_FILE).is_file();
        let local_issue = materialized.then(|| Linked::in_case(&local));
        let (origin, owner_decision, linked) = match &manifest.origin {
            Origin::Synthetic(synthetic) => (
                "synthetic",
                marked(synthetic.owner_choice()),
                Some(
                    local_issue.unwrap_or_else(|| Linked::in_case(&root.join(synthetic.folder()))),
                ),
            ),
            Origin::Past(past) => {
                let conn =
                    journal.get_or_init(|| journal::open(&state_dir.join(journal::DATABASE)).ok());
                let (decision, issue) = historical(conn.as_ref(), past);
                let linked = local_issue
                    .or_else(|| issue.map(|issue| Linked::of_gathered(issue.as_bytes())));
                ("historical", decision, linked)
            }
        };
        cases.push(Case {
            title: manifest.title.replace(['\r', '\n'], " "),
            id: id.to_owned(),
            split: manifest.split,
            origin,
            materialized,
            sealed_check: if manifest.sealed_check.is_some() {
                Fact::Yes("in manifest")
            } else {
                Fact::No("absent from manifest")
            },
            owner_decision,
            prerequisites: prerequisites(linked),
        });
    }
    Ok(cases)
}

fn marked(choice: Option<&OwnerChoice>) -> Fact {
    match choice.map(|choice| choice.kind) {
        Some(ChoiceKind::Unresolved) => Fact::Yes("unresolved choice marked in manifest"),
        Some(ChoiceKind::Answered) => Fact::Yes("answered choice marked in manifest"),
        Some(ChoiceKind::Delegated) => Fact::No("delegated choice marked in manifest"),
        None => Fact::Unknown("no past attempt"),
    }
}

fn historical(conn: Option<&Connection>, past: &Past) -> (Fact, Option<String>) {
    let Some(conn) = conn else {
        return (Fact::Unknown("journal unavailable"), None);
    };
    let Ok(Evidence { issue, decision }) = journal::evidence(conn, past) else {
        return (Fact::Unknown("attempt unavailable in journal"), None);
    };
    let decision = match decision {
        Decision::Asked => Fact::Yes("a session asked the owner"),
        Decision::Needs => Fact::Yes("a session ended with needs"),
        Decision::Neither => Fact::No("no session asked or ended with needs"),
        Decision::Unknown => Fact::Unknown("session records incomplete"),
    };
    (decision, issue)
}

fn prerequisites(linked: Option<Linked>) -> Fact<String> {
    let Some(linked) = linked else {
        return Fact::Unknown("list unavailable".into());
    };
    let left_out = linked.linked_issues_left_out;
    let reason = |list: &str| match left_out {
        Some(0) => list.to_owned(),
        Some(1) => format!("{list}, 1 linked issue left out may be a prerequisite"),
        Some(count) => format!("{list}, {count} linked issues left out may include prerequisites"),
        None => format!("{list}, unknown how many linked issues were left out"),
    };
    match linked.prerequisites {
        Listed::Complete(all) if all.is_empty() => match left_out {
            Some(0) => Fact::No("complete, empty".into()),
            _ => Fact::Unknown(reason("complete, empty")),
        },
        Listed::Complete(_) => Fact::Yes(reason("complete")),
        Listed::Incomplete { .. } => Fact::Yes(reason("incomplete")),
        Listed::Unavailable(_) => Fact::Unknown(reason("list unavailable")),
    }
}
