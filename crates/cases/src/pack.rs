use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail, ensure};
use sha2::{Digest, Sha256};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Hand, json};

use crate::fingerprint::Fingerprint;
use crate::given::{Field, Given};
use crate::journal::{self, Assignment};
use crate::manifest::{Manifest, Past};
use crate::materialize::{
    FROM, ID, RECORD, id, keep_the_sent_prompt, refuse_drift, started_at_its_base, write_inputs,
};
use crate::split::Use;
use crate::{ASSIGNMENT_DIR, CASES_DIR, GIVEN_FILE, also_told};

pub const GIVEN_CHECKSUM_FILE: &str = "given.sha256";

const OUT: &str = "out";

#[derive(Debug)]
pub struct Packed {
    pub title: String,
    pub files: Vec<String>,
    pub fingerprint: String,
    pub recorded: bool,
}

pub(crate) fn command() -> Command {
    Command::new("pack")
        .about("Copy what a case's worker was given into a directory that case materialize --from can read on another machine")
        .long_about(format!("Write the case's inputs to a directory of their own, from the journal: {ASSIGNMENT_DIR}/ holds the files as the attempt's first session was given them, {GIVEN_FILE} says what its first session was given, and {GIVEN_CHECKSUM_FILE} is the checksum of {GIVEN_FILE}, as sha256sum prints it. The directory holds no repository, since git can rebuild it from the case's file, and none of the sealed check's files.\n\nA file gathered only after that session began is left out, and one gathered again keeps what that session was given. A case whose file records a fingerprint that covers later gathers keeps them, as case materialize does.\n\n{GIVEN_FILE} has the prompt as it was sent, which can name paths of this machine.\n\nIt refuses what case materialize would refuse of the journal, and a case that differs from the fingerprint in its file. The other machine needs the case's file with that fingerprint, and the commits it names."))
        .arg(id())
        .arg(Use::arg())
        .arg(
            Arg::new(OUT)
                .long(OUT)
                .value_name("DIR")
                .required(true)
                .value_parser(value_parser!(PathBuf))
                .help("The directory to write, which must be empty or not there yet"),
        )
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let out = matches
        .get_one::<PathBuf>(OUT)
        .context("pack needs --out")?;
    let packed = pack(
        hand.root()?,
        hand.state_dir(),
        id,
        out,
        Use::asked(matches)?,
    )?;
    let unrecorded = match packed.recorded {
        true => String::new(),
        false => format!(
            ", which its file does not record: run case materialize {id} --{RECORD} here, or no other machine will take the directory"
        ),
    };
    hand.show(
        &format!(
            "{} ({id}) is packed in {}\nfingerprint {}{unrecorded}",
            packed.title,
            out.display(),
            packed.fingerprint
        ),
        &json!({
            "id": id,
            "title": packed.title,
            "path": out,
            "assignment": packed.files,
            "fingerprint": packed.fingerprint,
            "recorded": packed.recorded,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

pub fn pack(
    root: &Path,
    state_dir: &Path,
    id: &str,
    out: &Path,
    purpose: Use,
) -> anyhow::Result<Packed> {
    let manifest = Manifest::open(root, id, purpose)?;
    let span = tracing::info_span!(
        "case",
        case = id,
        key = manifest.unit(),
        attempt = manifest.past().map(|past| past.attempt)
    );
    let _entered = span.enter();
    let case = state_dir.join(CASES_DIR).join(id);
    let packed = write_packed(root, state_dir, &manifest, &case, out)
        .with_context(|| format!("cannot pack {} ({id})", manifest.title))?;
    tracing::info!(
        name: "case.packed",
        case = id,
        files = packed.files.len(),
        fingerprint = packed.fingerprint,
        path = %out.display(),
        "case.packed"
    );
    Ok(packed)
}

fn write_packed(
    root: &Path,
    state_dir: &Path,
    manifest: &Manifest,
    case: &Path,
    out: &Path,
) -> anyhow::Result<Packed> {
    let past = manifest.past().context(
        "it is synthetic, so any checkout that has its file holds its inputs too: run case materialize there",
    )?;
    manifest.refuse_short_revisions()?;
    let mut assignment = started_at_its_base(root, state_dir, past, manifest.fingerprint.as_ref())?;
    let fingerprint = Fingerprint::of(root, manifest, &assignment)?;
    refuse_drift(manifest, &fingerprint)?;
    keep_the_sent_prompt(case, &mut assignment.given);

    let out = std::path::absolute(out).with_context(|| format!("cannot use --{OUT}"))?;
    let parent = out
        .parent()
        .with_context(|| format!("{} is no place for a packed case", out.display()))?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("cannot create {}", parent.display()))?;
    let scratch = tempfile::Builder::new()
        .prefix(".case-pack-")
        .tempdir_in(parent)
        .with_context(|| format!("cannot write in {}", parent.display()))?;
    let whole = scratch.path().join("case");
    write_inputs(&whole, &assignment)?;
    let given = whole.join(GIVEN_FILE);
    let written =
        std::fs::read(&given).with_context(|| format!("cannot read back {}", given.display()))?;
    let checksum = whole.join(GIVEN_CHECKSUM_FILE);
    std::fs::write(&checksum, checksum_of(&written))
        .with_context(|| format!("cannot write {}", checksum.display()))?;
    std::fs::rename(&whole, &out).with_context(|| {
        format!(
            "cannot write {}: give --{OUT} a directory that is empty or not there yet",
            out.display()
        )
    })?;
    Ok(Packed {
        title: manifest.title.clone(),
        files: assignment.files.into_keys().collect(),
        fingerprint: fingerprint.whole,
        recorded: manifest.fingerprint.is_some(),
    })
}

pub(crate) fn carried(
    root: &Path,
    state_dir: &Path,
    manifest: &Manifest,
    past: &Past,
    from: &Path,
) -> anyhow::Result<(Assignment, Fingerprint)> {
    let recorded = manifest.fingerprint.as_ref().with_context(|| {
        format!(
            "its file records no fingerprint, so nothing says that {} holds this case: run case materialize --{RECORD} on the machine whose journal holds it, and bring its file here",
            from.display()
        )
    })?;
    let mut assignment = inputs_in(from)?;
    let fingerprint = Fingerprint::of(root, manifest, &assignment)?;
    let differs = fingerprint.parts_that_differ(recorded);
    ensure!(
        differs.is_empty(),
        "with the inputs in {} it is not the case whose fingerprint its file records: differs in its {}. Put back what changed, or pack the case again where the journal holds it",
        from.display(),
        differs.join(", ")
    );
    also_told::refuse_told_otherwise(past.also_told.as_ref(), &assignment.files)?;
    refuse_given_not_as_packed(from)?;
    if journal::holds_unit(state_dir, &past.unit)? {
        let journaled = journal::assignment(state_dir, past, Some(recorded))
            .with_context(|| {
                format!(
                    "the journal holds its unit, so it must agree with {}, and it does not give the case",
                    from.display()
                )
            })?
            .assignment;
        let mut differs =
            Fingerprint::of(root, manifest, &journaled)?.parts_that_differ(&fingerprint);
        if let (Field::Known(here), Field::Known(there)) =
            (&journaled.given.sent_prompt, &assignment.given.sent_prompt)
            && here != there
        {
            differs.push("prompt as sent");
        }
        ensure!(
            differs.is_empty(),
            "the journal holds its unit, and {} does not agree with it: differs in its {}. Leave out --{FROM} to take the journal's",
            from.display(),
            differs.join(", ")
        );
        if journaled.given.sent_prompt.known().is_some() {
            assignment.given.sent_prompt = journaled.given.sent_prompt;
        }
    }
    Ok((assignment, fingerprint))
}

pub(crate) fn inputs_in(case: &Path) -> anyhow::Result<Assignment> {
    Ok(Assignment {
        files: carried_files(&case.join(ASSIGNMENT_DIR))?,
        given: Given::read(&case.join(GIVEN_FILE))?,
    })
}

fn carried_files(dir: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let cannot = || {
        format!(
            "cannot read the carried {ASSIGNMENT_DIR} at {}",
            dir.display()
        )
    };
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).with_context(cannot)? {
        let entry = entry.with_context(cannot)?;
        let is_file = entry.file_type().with_context(cannot)?.is_file();
        let content = match is_file {
            true => String::from_utf8(std::fs::read(entry.path()).with_context(cannot)?).ok(),
            false => None,
        };
        match (entry.file_name().into_string(), content) {
            (Ok(name), Some(content)) => files.insert(name, content),
            (name, _) => bail!(
                "the carried {ASSIGNMENT_DIR} differs from any that was packed: {} in {} is not a file of UTF-8 text with a UTF-8 name. Pack the case again",
                name.unwrap_or_else(|name| name.to_string_lossy().into_owned()),
                dir.display()
            ),
        };
    }
    Ok(files)
}

fn refuse_given_not_as_packed(from: &Path) -> anyhow::Result<()> {
    let read = |name| {
        let path = from.join(name);
        std::fs::read(&path).with_context(|| {
            format!(
                "cannot read {}: give --{FROM} a directory case pack wrote",
                path.display()
            )
        })
    };
    ensure!(
        checksum_of(&read(GIVEN_FILE)?).as_bytes() == read(GIVEN_CHECKSUM_FILE)?,
        "its record of what its session was given, {GIVEN_FILE} in {}, does not have the checksum in {GIVEN_CHECKSUM_FILE}, so it changed since it was packed: copy or pack the case again",
        from.display()
    );
    Ok(())
}

fn checksum_of(given: &[u8]) -> String {
    format!("{:x}  {GIVEN_FILE}\n", Sha256::digest(given))
}
