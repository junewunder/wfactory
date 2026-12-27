use std::cell::OnceCell;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, ensure};
use serde::Serialize;
use wf::Hand;
use wf::clap::{ArgMatches, Command};

use crate::facts::{Fact, historical, marked, prerequisites, sealed_check};
use crate::journal;
use crate::manifest::{Manifest, Origin};
use crate::{CASES_DIR, GIVEN_FILE, Linked, Split, git};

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

impl Case {
    fn line(&self) -> String {
        format!(
            "{} ({})  {}  {}  materialized {}  sealed check {}  operator decision {}  prerequisites {}",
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
        .about("List tracked cases with their split, origin, local materialization, sealed check, operator decision and prerequisites")
        .after_help("A sealed check counts when the manifest names one. An operator decision counts when any session of the attempt asked the operator or ended with needs, or when a synthetic case's manifest marks a choice as unresolved or as answered by the operator. One it marks as delegated to the worker is no operator decision. The options stay in the manifest. Without the journal for that attempt this is unknown. Prerequisites come from the gathered issue. An incomplete list counts more than it shows. An empty list rules out prerequisites only when the gathering says it left out no linked issues. Held-out cases are listed without showing assignments or sealed file names.")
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
            title: manifest.title_on_one_line(),
            id: id.to_owned(),
            split: manifest.split,
            origin,
            materialized,
            sealed_check: sealed_check(&manifest),
            owner_decision,
            prerequisites: prerequisites(linked),
        });
    }
    Ok(cases)
}
