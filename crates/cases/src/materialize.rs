use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail, ensure};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Hand, json};

use crate::fingerprint::{Fingerprint, same_as_journaled};
use crate::given::{Field, Given};
use crate::journal::{Assignment, Journaled};
use crate::manifest::{Manifest, Origin, Past, Written};
use crate::split::Use;
use crate::{GIVEN_FILE, git, journal, pack, validate};
use os::remove_tree;

pub const CASES_DIR: &str = "cases";
pub const ASSIGNMENT_DIR: &str = "assignment";
pub const REPO_DIR: &str = "repo";

pub(crate) const ID: &str = "id";
pub(crate) const RECORD: &str = "record";
pub(crate) const FROM: &str = "from";

#[derive(Clone, Copy)]
enum Inputs<'a> {
    Journaled,
    JournaledToRecord,
    Carried(&'a Path),
}

impl Inputs<'_> {
    fn records(self) -> bool {
        matches!(self, Inputs::JournaledToRecord)
    }

    fn holder(self, origin: &Origin) -> String {
        match (self, origin) {
            (Inputs::Carried(from), _) => from.display().to_string(),
            (_, Origin::Past(_)) => String::from("the journal"),
            (_, Origin::Synthetic(_)) => String::from("the checkout"),
        }
    }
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
        .long_about("Write the case cases/<id>.toml names to cases/<id>/ under the state directory: assignment/ holds the files as the attempt's first session was given them, given.json says what its first session was given, and repo/ is a git repository of its own at the base revision, without the landed one. In given.json a field the journal does not hold is unknown, with the reason. It refuses, writing nothing, when the journal or git cannot give exactly that.\n\nA file gathered only after that session began is left out, and one gathered again keeps what that session was given. The exception is a case whose file already records a fingerprint that covers every file the whole attempt gathered, later ones too: it keeps them, so it stays the case that was recorded. --record takes them out and records the case without them.\n\nThe case's fingerprint covers the names and bytes of the files in assignment/ with the texts the case's file keeps of what its issue refers to, the journaled fields of given.json with a synthetic case's gate, the tree of the base, and the sealed check's command, results and files. With --record it is written to the case's file as a table fingerprint, with a digest for each part. Without, a case that differs from the recorded one is refused and the part named; a file with no fingerprint has nothing to compare.\n\nA case that is there already gets a fresh repo/, so what a session committed there is gone. It is refused when a file under assignment/ or a journaled field of given.json was edited; --record writes both again from the journal. Other files in the folder stay.\n\nWith --from, the gathered files and given.json come from a directory case pack wrote, so the journal need not hold the attempt. The case's file must record a fingerprint, and the carried inputs must match it. When the journal holds the case's unit, it must agree with the directory too.\n\nThe file has title, unit (the unit's key), goal (the key of the issue's parent, or the unit's own key when the issue has none), attempt, base and landed (full commit ids; landed is absent while the unit has not landed), split (development or held-out) and, for case check, a table sealed_check, which case seal can write from the landed tests. A case of past work may have also_told: what its sealed check asks of the work and the assignment left open, such as the name of a field or the words of a message. It is added at the end of the issue's body under a heading of its own, so say no more there than the names themselves, and add it before case seal. A table recorded_answer holds what the operator answers the one question a trial's worker may ask: note, the operator's words, and option, the key chosen if the question offers options. A table referred, which case cut writes, holds as_of, the time of the take, kept, the title and body of each issue and pull request the case's issue refers to, and left_out, each that could not be kept, with why. A trial's session reads the kept texts with github_read. None of the three is written with the case. Cases of one goal share a split. case cut writes the file from the journal.\n\nA case written by hand has synthetic = true in place of unit, attempt, base and landed, and no journal is read for it. Its files are in cases/<id>/ of the checkout: assignment/ holds the gathered files, base/ the tree the work starts from, which becomes the only commit of repo/, and sealed/ the files of its sealed check, which are never copied to the case. Only files git tracks or would add are read. Any word can be its goal. Its gate is the command, a list of words, that tells a trial's worker its candidate is ready: it runs at the top of the work tree in place of the factory's own gate, and trial run refuses a synthetic case without one. It is apart from the sealed check, which alone gives the verdict. A table owner_choice marks an assignment that holds a choice the operator had to make or hand over: kind is unresolved while nobody has made it, answered when the assignment has the operator's answer, and delegated when it leaves the choice to the worker. options names each way it could go, at least two. The mark is never copied to the case, and the fingerprint leaves it out. A trial's work tree has the case's id in its path, so an id should not tell the kind.")
        .arg(id())
        .arg(Use::arg())
        .arg(
            Arg::new(RECORD)
                .long(RECORD)
                .action(ArgAction::SetTrue)
                .help("Write the case's fingerprint to its file, in place of any recorded there, instead of comparing with it. Files gathered after the first session began are left out, even if the recorded one covers them"),
        )
        .arg(
            Arg::new(FROM)
                .long(FROM)
                .value_name("DIR")
                .value_parser(value_parser!(PathBuf))
                .conflicts_with(RECORD)
                .help("Take the inputs from this directory, written by case pack, if they match the fingerprint in the case's file"),
        )
}

pub(crate) fn id() -> Arg {
    Arg::new(ID)
        .required(true)
        .help("The case's id: the name of its file in cases/ without .toml")
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let (root, state_dir, purpose) = (hand.root()?, hand.state_dir(), Use::asked(matches)?);
    let made = match matches.get_one::<PathBuf>(FROM) {
        Some(from) => materialize_from(root, state_dir, id, from, purpose),
        None if matches.get_flag(RECORD) => record(root, state_dir, id, purpose),
        None => materialize(root, state_dir, id, purpose),
    }?;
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
    make(root, state_dir, &at, id, purpose, Inputs::JournaledToRecord)
}

pub fn materialize_from(
    root: &Path,
    state_dir: &Path,
    id: &str,
    from: &Path,
    purpose: Use,
) -> anyhow::Result<Materialized> {
    let at = state_dir.join(CASES_DIR).join(id);
    make(root, state_dir, &at, id, purpose, Inputs::Carried(from))
}

pub fn materialize_at(
    root: &Path,
    state_dir: &Path,
    at: &Path,
    id: &str,
    purpose: Use,
) -> anyhow::Result<Materialized> {
    make(root, state_dir, at, id, purpose, Inputs::Journaled)
}

fn make(
    root: &Path,
    state_dir: &Path,
    at: &Path,
    id: &str,
    purpose: Use,
    inputs: Inputs<'_>,
) -> anyhow::Result<Materialized> {
    let (manifest, written) = Manifest::open_as_written(root, id, purpose)?;
    let span = tracing::info_span!(
        "case",
        case = id,
        key = manifest.unit(),
        attempt = manifest.past().map(|past| past.attempt)
    );
    let _entered = span.enter();
    let made = write_whole(root, state_dir, at, &manifest, &written, inputs)
        .with_context(|| format!("cannot materialize {} ({id})", manifest.title))?;
    tracing::info!(
        name: "case.materialized",
        case = id,
        base = manifest.past().map(|past| past.base.as_str()),
        files = made.files.len(),
        fingerprint = made.fingerprint,
        records = inputs.records(),
        inputs = inputs.holder(&manifest.origin),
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
    inputs: Inputs<'_>,
) -> anyhow::Result<Materialized> {
    manifest.refuse_short_revisions()?;
    let parent = at
        .parent()
        .with_context(|| format!("{} is no place for a case", at.display()))?;
    let exists = is_there(at)?;
    let (mut assignment, fingerprint) = match (&manifest.origin, inputs) {
        (Origin::Past(past), Inputs::Carried(from)) => {
            pack::carried(root, state_dir, manifest, past, from)?
        }
        (Origin::Synthetic(synthetic), Inputs::Carried(_)) => bail!(
            "it is synthetic, so its inputs are in {} of the checkout: leave out --{FROM}",
            synthetic.folder().display()
        ),
        (origin, Inputs::Journaled | Inputs::JournaledToRecord) => {
            let assignment = match origin {
                Origin::Past(past) => {
                    let recorded = manifest.fingerprint.as_ref().filter(|_| !inputs.records());
                    started_at_its_base(root, state_dir, past, recorded)?
                }
                Origin::Synthetic(synthetic) => synthetic.assignment(root)?,
            };
            let fingerprint = Fingerprint::of(root, manifest, &assignment)?;
            (assignment, fingerprint)
        }
    };
    let landed = manifest.past().and_then(|past| past.landed.as_deref());
    if let Some(landed) = landed {
        git::refuse_missing(root, "landed revision", landed)?;
    }
    if !inputs.records() {
        refuse_drift(manifest, &fingerprint)?;
        if exists && !validate::is_all_there_is_in(at)? {
            refuse_edits(at, &assignment, &inputs.holder(&manifest.origin))?;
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
    write_inputs(&whole, &assignment)?;
    let repo = whole.join(REPO_DIR);
    match &manifest.origin {
        Origin::Past(past) => git::make_repository_of_its_own(root, &repo, &past.base)?,
        Origin::Synthetic(synthetic) => synthetic.make_repository(root, &repo)?,
    }
    if let Some(landed) = landed {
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
    if inputs.records() && manifest.fingerprint.as_ref() != Some(&fingerprint) {
        written.record(&fingerprint)?;
    }
    remove_tree(scratch.path())
        .with_context(|| format!("cannot remove {}: remove it", scratch.path().display()))?;
    Ok(Materialized {
        at: at.to_path_buf(),
        title: manifest.title.clone(),
        split: manifest.split.name(),
        files: assignment.files.into_keys().collect(),
        fingerprint: fingerprint.whole,
        recorded: inputs.records() || manifest.fingerprint.is_some(),
    })
}

pub(crate) fn started_at_its_base(
    root: &Path,
    state_dir: &Path,
    past: &Past,
    recorded: Option<&Fingerprint>,
) -> anyhow::Result<Assignment> {
    let Journaled { head, assignment } = journal::assignment(state_dir, past, recorded)?;
    git::refuse_missing(root, "base", &past.base)?;
    git::refuse_missing(root, "attempt's first commit", &head)?;
    ensure!(
        git::adds_no_work(root, &past.base, &head)?,
        "the attempt started at {head}, which holds work an earlier attempt left on the unit's branch: choose an attempt that started afresh"
    );
    Ok(assignment)
}

pub(crate) fn write_inputs(whole: &Path, assignment: &Assignment) -> anyhow::Result<()> {
    let files = whole.join(ASSIGNMENT_DIR);
    std::fs::create_dir_all(&files)
        .with_context(|| format!("cannot create {}", files.display()))?;
    for (name, content) in &assignment.files {
        let path = files.join(name);
        std::fs::write(&path, content)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    assignment.given.write(&whole.join(GIVEN_FILE))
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

pub(crate) fn refuse_drift(manifest: &Manifest, now: &Fingerprint) -> anyhow::Result<()> {
    let differs = manifest
        .fingerprint
        .as_ref()
        .map(|recorded| now.parts_that_differ(recorded))
        .unwrap_or_default();
    ensure!(
        differs.is_empty(),
        "it is not the case whose fingerprint its file records: differs in its {}. Put back what changed, or run case materialize --{RECORD} if the case is meant to be this one",
        differs.join(", ")
    );
    Ok(())
}

fn refuse_edits(at: &Path, assignment: &Assignment, holder: &str) -> anyhow::Result<()> {
    let edited = edited_files(&at.join(ASSIGNMENT_DIR), assignment)?;
    ensure!(
        edited.is_empty(),
        "its {ASSIGNMENT_DIR} in {} is not as {holder} and the case's file have it: {} was edited, added or removed, or the file's also_told was. Remove that folder to write the case afresh",
        at.display(),
        edited.join(", ")
    );
    ensure!(
        Given::read(&at.join(GIVEN_FILE))
            .is_ok_and(|held| same_as_journaled(&held, &assignment.given)),
        "its record of what its session was given, {GIVEN_FILE} in {}, is not as {holder} has it. Remove that folder to write the case afresh",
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

pub(crate) fn keep_the_sent_prompt(at: &Path, given: &mut Given) {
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
