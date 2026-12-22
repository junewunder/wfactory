use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, ensure};
use wf::clap::{Arg, ArgAction, ArgMatches, Command};
use wf::{Hand, json};

use crate::fingerprint::{Fingerprint, same_as_journaled};
use crate::given::{Field, Given};
use crate::journal::Assignment;
use crate::manifest::{Manifest, Written};
use crate::removal::remove;
use crate::split::Use;
use crate::{GIVEN_FILE, git, journal};

pub const CASES_DIR: &str = "cases";
pub const ASSIGNMENT_DIR: &str = "assignment";
pub const REPO_DIR: &str = "repo";

pub(crate) const ID: &str = "id";
const RECORD: &str = "record";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Recorded {
    Compare,
    Write,
}

#[derive(Debug)]
pub struct Materialized {
    pub at: PathBuf,
    pub title: String,
    pub split: &'static str,
    pub files: Vec<String>,
    pub fingerprint: String,
    pub recorded: bool,
}

pub(crate) fn command() -> Command {
    Command::new("materialize")
        .about("Write a case under the state directory: the files its worker was given, what its session was offered and a repository at its base revision")
        .long_about("Write the case cases/<id>.toml names to cases/<id>/ under the state directory: assignment/ holds each file the attempt gathered, as the journal has it, given.json says what its first session was given, and repo/ is a git repository of its own at the base revision, without the landed one. In given.json a field the journal does not hold is unknown, with the reason. It refuses, writing nothing, when the journal or git cannot give exactly that.\n\nThe case's fingerprint covers the names and bytes of the gathered files, the journaled fields of given.json, the tree of the base, and the sealed check's command, results and files. With --record it is written to the case's file as a table fingerprint, with a digest for each part. Without, a case that differs from the recorded one is refused and the part named; a file with no fingerprint has nothing to compare.\n\nA case that is there already gets a fresh repo/, so what a session committed there is gone. It is refused when a file under assignment/ or a journaled field of given.json was edited; --record writes both again from the journal. Other files in the folder stay.\n\nThe file has title, unit (the unit's key), goal (the key of the issue's parent, or the unit's own key when the issue has none), attempt, base and landed (full commit ids; landed is absent while the unit has not landed), split (development or held-out) and, for case check, a table sealed_check, which case seal can write from the landed tests. A table recorded_answer holds what the owner answers the one question a trial's worker may ask: note, the owner's words, and option, the key chosen if the question offers options. Neither table is written with the case. Cases of one goal share a split. case cut writes the file from the journal.")
        .arg(id())
        .arg(Use::arg())
        .arg(
            Arg::new(RECORD)
                .long(RECORD)
                .action(ArgAction::SetTrue)
                .help("Write the case's fingerprint to its file, in place of any recorded there, instead of comparing with it"),
        )
}

pub(crate) fn id() -> Arg {
    Arg::new(ID)
        .required(true)
        .help("The case's id: the name of its file in cases/ without .toml")
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let materialize = match matches.get_flag(RECORD) {
        true => record,
        false => materialize,
    };
    let made = materialize(hand.root()?, hand.state_dir(), id, Use::asked(matches)?)?;
    let unrecorded = match made.recorded {
        true => "",
        false => ", which its file does not record: pass --record to compare with it later",
    };
    hand.show(
        &format!(
            "{} ({id}) is at {}\nfingerprint {}{unrecorded}",
            made.title,
            made.at.display(),
            made.fingerprint
        ),
        &json!({
            "id": id,
            "title": made.title,
            "split": made.split,
            "path": made.at,
            "assignment": made.files,
            "fingerprint": made.fingerprint,
            "recorded": made.recorded,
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

pub fn record(
    root: &Path,
    state_dir: &Path,
    id: &str,
    purpose: Use,
) -> anyhow::Result<Materialized> {
    let at = state_dir.join(CASES_DIR).join(id);
    make(root, state_dir, &at, id, purpose, Recorded::Write)
}

pub fn materialize_at(
    root: &Path,
    state_dir: &Path,
    at: &Path,
    id: &str,
    purpose: Use,
) -> anyhow::Result<Materialized> {
    make(root, state_dir, at, id, purpose, Recorded::Compare)
}

fn make(
    root: &Path,
    state_dir: &Path,
    at: &Path,
    id: &str,
    purpose: Use,
    recorded: Recorded,
) -> anyhow::Result<Materialized> {
    let (manifest, written) = Manifest::open_as_written(root, id, purpose)?;
    let span = tracing::info_span!(
        "case",
        case = id,
        key = manifest.unit,
        attempt = manifest.attempt
    );
    let _entered = span.enter();
    let made = write_whole(root, state_dir, at, &manifest, &written, recorded)
        .with_context(|| format!("cannot materialize {} ({id})", manifest.title))?;
    tracing::info!(
        name: "case.materialized",
        case = id,
        base = manifest.base,
        files = made.files.len(),
        fingerprint = made.fingerprint,
        records = recorded == Recorded::Write,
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
    written: &Written,
    recorded: Recorded,
) -> anyhow::Result<Materialized> {
    manifest.refuse_short_revisions()?;
    let parent = at
        .parent()
        .with_context(|| format!("{} is no place for a case", at.display()))?;
    let exists = is_there(at)?;
    let mut assignment = journal::assignment(state_dir, manifest)?;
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
    let fingerprint = Fingerprint::of(root, manifest, &assignment)?;
    if recorded == Recorded::Compare {
        refuse_drift(manifest, &fingerprint)?;
        if exists {
            refuse_edits(at, &assignment)?;
        }
    }
    if exists {
        keep_the_sent_prompt(at, &mut assignment.given);
    }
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
    if exists {
        replace_in(at, &whole, &scratch.path().join("replaced"))?;
    } else {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
        std::fs::rename(&whole, at)
            .with_context(|| format!("cannot move it to {}", at.display()))?;
    }
    if recorded == Recorded::Write && manifest.fingerprint.as_ref() != Some(&fingerprint) {
        written.record(&fingerprint)?;
    }
    remove(scratch.path())
        .with_context(|| format!("cannot remove {}: remove it", scratch.path().display()))?;
    Ok(Materialized {
        at: at.to_path_buf(),
        title: manifest.title.clone(),
        split: manifest.split.name(),
        files: assignment.files.into_keys().collect(),
        fingerprint: fingerprint.whole,
        recorded: recorded == Recorded::Write || manifest.fingerprint.is_some(),
    })
}

fn is_there(at: &Path) -> anyhow::Result<bool> {
    match at.symlink_metadata() {
        Ok(found) => {
            ensure!(
                found.is_dir(),
                "{} is not a directory: remove it to materialize the case",
                at.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot look at {}", at.display())),
    }
}

fn refuse_drift(manifest: &Manifest, now: &Fingerprint) -> anyhow::Result<()> {
    let differs = manifest
        .fingerprint
        .as_ref()
        .map(|recorded| now.parts_that_differ(recorded))
        .unwrap_or_default();
    ensure!(
        differs.is_empty(),
        "it is not the case whose fingerprint its file records: differs in its {}. Put back what changed, or pass --{RECORD} if the case is meant to be this one",
        differs.join(", ")
    );
    Ok(())
}

fn refuse_edits(at: &Path, assignment: &Assignment) -> anyhow::Result<()> {
    let edited = edited_files(&at.join(ASSIGNMENT_DIR), assignment)?;
    ensure!(
        edited.is_empty(),
        "its {ASSIGNMENT_DIR} in {} is not as the journal has it: {} was edited, added or removed. Remove that folder to write the case afresh",
        at.display(),
        edited.join(", ")
    );
    ensure!(
        Given::read(&at.join(GIVEN_FILE))
            .is_ok_and(|held| same_as_journaled(&held, &assignment.given)),
        "its record of what its session was given, {GIVEN_FILE} in {}, is not as the journal has it. Remove that folder to write the case afresh",
        at.display()
    );
    Ok(())
}

fn edited_files(dir: &Path, assignment: &Assignment) -> anyhow::Result<Vec<String>> {
    let cannot = || format!("cannot read {}", dir.display());
    let mut unseen: Vec<&String> = assignment.files.keys().collect();
    let mut edited = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        entries => Some(entries.with_context(cannot)?),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry.with_context(cannot)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        unseen.retain(|journaled| **journaled != name);
        let same = match assignment.files.get(&name) {
            Some(content) if entry.file_type().with_context(cannot)?.is_file() => {
                std::fs::read(entry.path()).with_context(cannot)? == content.as_bytes()
            }
            _ => false,
        };
        if !same {
            edited.push(name);
        }
    }
    edited.extend(unseen.into_iter().cloned());
    edited.sort();
    Ok(edited)
}

fn keep_the_sent_prompt(at: &Path, given: &mut Given) {
    if let (Field::Unknown(_), Ok(held)) = (&given.sent_prompt, Given::read(&at.join(GIVEN_FILE)))
        && same_as_journaled(&held, given)
    {
        given.sent_prompt = held.sent_prompt;
    }
}

fn replace_in(at: &Path, whole: &Path, replaced: &Path) -> anyhow::Result<()> {
    std::fs::create_dir(replaced)
        .with_context(|| format!("cannot create {}", replaced.display()))?;
    let mut done = Vec::new();
    for name in [ASSIGNMENT_DIR, GIVEN_FILE, REPO_DIR] {
        let (held, old) = (at.join(name), replaced.join(name));
        let moved = match std::fs::rename(&held, &old) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            moved => moved.map(|()| true),
        };
        let swapped = moved.and_then(|was_there| {
            std::fs::rename(whole.join(name), &held).inspect_err(|_| {
                if was_there {
                    let _ = std::fs::rename(&old, &held);
                }
            })?;
            Ok(was_there)
        });
        match swapped {
            Ok(was_there) => done.push((name, was_there)),
            Err(error) => {
                for (name, was_there) in done.into_iter().rev() {
                    let _ = std::fs::rename(at.join(name), whole.join(name));
                    if was_there {
                        let _ = std::fs::rename(replaced.join(name), at.join(name));
                    }
                }
                return Err(error).with_context(|| format!("cannot replace {}", held.display()));
            }
        }
    }
    Ok(())
}
