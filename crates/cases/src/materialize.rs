use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, ensure};
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Hand, json};

use crate::manifest::Manifest;
use crate::split::Use;
use crate::{GIVEN_FILE, git, journal};

pub const CASES_DIR: &str = "cases";
pub const ASSIGNMENT_DIR: &str = "assignment";
pub const REPO_DIR: &str = "repo";

pub(crate) const ID: &str = "id";

#[derive(Debug)]
pub struct Materialized {
    pub at: PathBuf,
    pub title: String,
    pub split: &'static str,
    pub files: Vec<String>,
}

pub(crate) fn command() -> Command {
    Command::new("materialize")
        .about("Write a case under the state directory: the files its worker was given, what its session was offered and a repository at its base revision")
        .long_about("Write the case cases/<id>.toml names to cases/<id>/ under the state directory: assignment/ holds each file the attempt gathered, as the journal has it, given.json says what its first session was given, and repo/ is a git repository of its own at the base revision, without the landed one. In given.json a field the journal does not hold is unknown, with the reason. It refuses, writing nothing, when the journal or git cannot give exactly that.\n\nThe file has title, unit (the unit's key), goal (the key of the issue's parent, or the unit's own key when the issue has none), attempt, base and landed (full commit ids; landed is absent while the unit has not landed), split (development or held-out) and, for case check, a table sealed_check, which case seal can write from the landed tests. A table recorded_answer holds what the owner answers the one question a trial's worker may ask: note, the owner's words, and option, the key chosen if the question offers options. Neither table is written with the case. Cases of one goal share a split. case cut writes the file from the journal.")
        .arg(id())
        .arg(Use::arg())
}

pub(crate) fn id() -> Arg {
    Arg::new(ID)
        .required(true)
        .help("The case's id: the name of its file in cases/ without .toml")
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let made = materialize(hand.root()?, hand.state_dir(), id, Use::asked(matches)?)?;
    hand.show(
        &format!("{} ({id}) is at {}", made.title, made.at.display()),
        &json!({
            "id": id,
            "title": made.title,
            "split": made.split,
            "path": made.at,
            "assignment": made.files,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

pub fn materialize(
    root: &Path,
    state_dir: &Path,
    id: &str,
    purpose: Use,
) -> anyhow::Result<Materialized> {
    let at = state_dir.join(CASES_DIR).join(id);
    materialize_at(root, state_dir, &at, id, purpose)
}

pub fn materialize_at(
    root: &Path,
    state_dir: &Path,
    at: &Path,
    id: &str,
    purpose: Use,
) -> anyhow::Result<Materialized> {
    let manifest = Manifest::open(root, id, purpose)?;
    let span = tracing::info_span!(
        "case",
        case = id,
        key = manifest.unit,
        attempt = manifest.attempt
    );
    let _entered = span.enter();
    let made = write_whole(root, state_dir, at, &manifest)
        .with_context(|| format!("cannot materialize {} ({id})", manifest.title))?;
    tracing::info!(
        name: "case.materialized",
        case = id,
        base = manifest.base,
        files = made.files.len(),
        path = %made.at.display(),
        "case.materialized"
    );
    Ok(made)
}

fn write_whole(
    root: &Path,
    state_dir: &Path,
    at: &Path,
    manifest: &Manifest,
) -> anyhow::Result<Materialized> {
    manifest.refuse_short_revisions()?;
    let parent = at
        .parent()
        .with_context(|| format!("{} is no place for a case", at.display()))?;
    ensure!(
        at.symlink_metadata().is_err(),
        "{} already exists: remove it to materialize the case again",
        at.display()
    );
    let assignment = journal::assignment(state_dir, manifest)?;
    git::refuse_missing(root, "base", &manifest.base)?;
    if let Some(landed) = &manifest.landed {
        git::refuse_missing(root, "landed revision", landed)?;
    }
    git::refuse_missing(root, "attempt's first commit", &assignment.head)?;
    ensure!(
        git::adds_no_work(root, &manifest.base, &assignment.head)?,
        "the attempt started at {}, which holds work an earlier attempt left on the unit's branch: choose an attempt that started afresh",
        assignment.head
    );
    let scratch = tempfile::Builder::new()
        .prefix(".case-")
        .tempdir_in(state_dir)
        .with_context(|| format!("cannot write in {}", state_dir.display()))?;
    let whole = scratch.path().join("case");
    let given = whole.join(ASSIGNMENT_DIR);
    std::fs::create_dir_all(&given)
        .with_context(|| format!("cannot create {}", given.display()))?;
    for (name, content) in &assignment.files {
        let path = given.join(name);
        std::fs::write(&path, content)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    assignment.given.write(&whole.join(GIVEN_FILE))?;
    let repo = whole.join(REPO_DIR);
    git::make_repository_of_its_own(root, &repo, &manifest.base)?;
    if let Some(landed) = &manifest.landed {
        ensure!(
            !git::can_read(&repo, landed)?,
            "its landed revision {} is in the history of its base, so a repository at the base gives the answer away: correct the revisions in its file",
            landed
        );
    }
    std::fs::create_dir_all(parent)
        .with_context(|| format!("cannot create {}", parent.display()))?;
    std::fs::rename(&whole, at).with_context(|| format!("cannot move it to {}", at.display()))?;
    Ok(Materialized {
        at: at.to_path_buf(),
        title: manifest.title.clone(),
        split: manifest.split.name(),
        files: assignment.files.into_keys().collect(),
    })
}
