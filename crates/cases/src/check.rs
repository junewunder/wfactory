use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, ExitStatus};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use proof::HeldSignals;
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Hand, Judged, json};

use crate::fingerprint::Fingerprint;
use crate::git::{self, FileAt};
use crate::manifest::{Manifest, Origin, SealedCheck};
use crate::materialize::{ID, id};
use crate::removal::remove;
use crate::split::Use;

pub(crate) const NO_VERDICT: u8 = 75;
pub(crate) const FAIL: u8 = 1;
const REPO: &str = "repo";
const CANDIDATE: &str = "candidate";
pub(crate) const OWNER_MAY_RUN: u32 = 0o100;

pub struct Candidate<'a> {
    pub repo: &'a Path,
    pub revision: &'a str,
}

#[derive(Debug)]
pub struct Checked {
    pub title: String,
    pub judged: Judged,
    pub fingerprint: Result<String, String>,
    pub differs_from_recorded: Vec<&'static str>,
}

pub(crate) struct AsFound {
    fingerprint: Result<String, String>,
    differs_from_recorded: Vec<&'static str>,
}

impl AsFound {
    pub(crate) fn now(root: &Path, state_dir: &Path, manifest: &Manifest) -> AsFound {
        match Fingerprint::of_case(root, state_dir, manifest) {
            Ok(now) => AsFound {
                differs_from_recorded: manifest
                    .fingerprint
                    .as_ref()
                    .map(|recorded| now.parts_that_differ(recorded))
                    .unwrap_or_default(),
                fingerprint: Ok(now.whole),
            },
            Err(error) => AsFound {
                fingerprint: Err(format!("{error:#}")),
                differs_from_recorded: Vec::new(),
            },
        }
    }
}

pub(crate) struct Ended {
    pub(crate) judged: Judged,
    pub(crate) output: Option<File>,
}

pub(crate) struct Sealed<'a> {
    pub(crate) path: &'a str,
    pub(crate) file: FileAt,
}

pub(crate) fn command() -> Command {
    Command::new("check")
        .about("Run a case's sealed check on a candidate revision: exits 0 on a pass, 1 on a fail, 75 on no verdict")
        .long_about("Check a candidate revision out into a fresh repository in the temporary directory, write the case's sealed files over it, run the sealed command there and remove it all. The command's output goes to stderr.\n\nExits 0 when the command exits 0, 1 when it exits otherwise or runs past its time limit, and 75 for no verdict: the candidate, a sealed file or the program is missing, the command was killed, it exited 75, 126 or 127, which say it could not run, a sealed file was no longer as written when the command ended, or a result the check names was never reported.\n\nThe case's fingerprint is printed beside the verdict, as the journal, git and the case's file give it now, with the parts that differ from the one recorded in the file. It is unknown, with the reason, when the journal does not hold the attempt; the verdict does not depend on it.\n\nThe case's file holds the check as a table sealed_check with command (a list of words, run at the top of the candidate), time_limit (such as \"5m\"), files (paths from the top of the factory's repository) and, to read them from another commit than the landed one, revision (a full commit id). The files of a synthetic case are read from cases/<id>/sealed/ in the checkout, so their paths start there and it has no revision. Exit 0 alone cannot tell that the sealed tests ran, so name the results a pass must show in a table sealed_check.results: names (a list), and passed and failed, each a regular expression matched against every line of the command's output, whose first group, or else whole match, is the name of a result that passed or failed. For cargo test, passed is '^test (\\S+) \\.\\.\\. ok$' and failed is '^test (\\S+) \\.\\.\\. FAILED$'. When the command exits 0, a named result reported as failed is a fail, and one never reported is no verdict. TMPDIR chooses the temporary directory, which must be outside both repositories.")
        .arg(id())
        .arg(Use::arg())
        .arg(
            Arg::new(REPO)
                .long(REPO)
                .value_name("PATH")
                .required(true)
                .value_parser(value_parser!(PathBuf))
                .help("The git repository that has the candidate, such as the case's repo/"),
        )
        .arg(
            Arg::new(CANDIDATE)
                .long(CANDIDATE)
                .value_name("REV")
                .required(true)
                .help("The commit, branch or tag of that repository to judge"),
        )
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let candidate = Candidate {
        repo: matches
            .get_one::<PathBuf>(REPO)
            .context("check needs --repo")?,
        revision: matches
            .get_one::<String>(CANDIDATE)
            .context("check needs --candidate")?,
    };
    let Checked {
        title,
        judged,
        fingerprint,
        differs_from_recorded,
    } = check(
        hand.root()?,
        hand.state_dir(),
        id,
        &candidate,
        Use::asked(matches)?,
    )?;
    let (code, verdict, why) = match &judged {
        Judged::Pass => (0, "pass", None),
        Judged::Fail { why, .. } => (FAIL, "fail", Some(why)),
        Judged::NoVerdict { why } => (NO_VERDICT, "no verdict", Some(why)),
    };
    let because = why.map(|why| format!(": {why}")).unwrap_or_default();
    let mut answer = json!({
        "id": id,
        "title": title,
        "candidate": candidate.revision,
        "fingerprint": fingerprint.as_ref().ok(),
        "fingerprint_unknown": fingerprint.as_ref().err(),
        "differs_from_recorded": differs_from_recorded,
    });
    if let (Some(fields), wf::Value::Object(judged)) =
        (answer.as_object_mut(), serde_json::to_value(&judged)?)
    {
        fields.extend(judged);
    }
    let fingerprint = match (fingerprint, &differs_from_recorded[..]) {
        (Err(why), _) => format!("unknown: {why}"),
        (Ok(fingerprint), []) => fingerprint,
        (Ok(fingerprint), parts) => format!(
            "{fingerprint}, not the one its file records: differs in its {}",
            parts.join(", ")
        ),
    };
    hand.show(
        &format!("{title} ({id}): {verdict}{because}\nfingerprint {fingerprint}"),
        &answer,
    )?;
    Ok(ExitCode::from(code))
}

pub fn check(
    root: &Path,
    state_dir: &Path,
    id: &str,
    candidate: &Candidate<'_>,
    purpose: Use,
) -> anyhow::Result<Checked> {
    let manifest = Manifest::open(root, id, purpose)?;
    let span = tracing::info_span!("case", case = id, key = manifest.unit());
    let _entered = span.enter();
    let as_found = AsFound::now(root, state_dir, &manifest);
    let judged = HeldSignals::hold()
        .map(|mut signals| judge(root, id, &manifest, &as_found, candidate, &mut signals))
        .unwrap_or_else(no_verdict);
    Ok(Checked {
        title: manifest.title,
        judged,
        fingerprint: as_found.fingerprint,
        differs_from_recorded: as_found.differs_from_recorded,
    })
}

pub(crate) fn no_verdict(error: anyhow::Error) -> Judged {
    Judged::NoVerdict {
        why: format!("{error:#}"),
    }
}

pub(crate) fn judge(
    root: &Path,
    id: &str,
    manifest: &Manifest,
    as_found: &AsFound,
    candidate: &Candidate<'_>,
    signals: &mut HeldSignals,
) -> Judged {
    let judged = run_sealed(root, manifest, candidate, signals).unwrap_or_else(no_verdict);
    tracing::info!(
        name: "case.checked",
        case = id,
        repo = %candidate.repo.display(),
        candidate = candidate.revision,
        judged = ?judged,
        fingerprint = ?as_found.fingerprint,
        differs_from_recorded = ?as_found.differs_from_recorded,
        "case.checked"
    );
    judged
}

fn run_sealed(
    root: &Path,
    manifest: &Manifest,
    candidate: &Candidate<'_>,
    signals: &mut HeldSignals,
) -> anyhow::Result<Judged> {
    manifest.refuse_short_revisions()?;
    let check = manifest
        .sealed_check
        .as_ref()
        .context("the case has no sealed check: derive one with case seal, or add a table sealed_check to its file")?;
    if let Some(results) = &check.results {
        results.refuse_no_names()?;
    }
    carry_out(root, manifest, check, candidate, signals).map(|ended| ended.judged)
}

pub(crate) fn carry_out(
    root: &Path,
    manifest: &Manifest,
    check: &SealedCheck,
    candidate: &Candidate<'_>,
    signals: &mut HeldSignals,
) -> anyhow::Result<Ended> {
    ensure!(
        !check.files.is_empty(),
        "its sealed_check names no files, so the candidate would be judged by its own: name the files it is judged by"
    );
    let limit = Duration::try_from(check.time_limit)
        .ok()
        .filter(|limit| !limit.is_zero())
        .context("its sealed_check has a time_limit that is not above zero")?;
    let sealed = sealed_files(root, manifest, check)?;
    let repo = candidate
        .repo
        .canonicalize()
        .with_context(|| format!("cannot find the repository {}", candidate.repo.display()))?;
    let commit = git::commit_named(&repo, candidate.revision)?;
    let outside = temporary_directory_outside(&[root, &repo])?;
    let scratch = tempfile::Builder::new()
        .prefix("case-check-")
        .tempdir_in(&outside)
        .with_context(|| format!("cannot write in {}", outside.display()))?;
    let tree = scratch.path().join(REPO);
    let ended = git::make_repository_of_its_own(&repo, &tree, &commit)
        .and_then(|()| {
            sealed.iter().try_for_each(|sealed| {
                write_over(&tree, sealed)
                    .with_context(|| format!("cannot write the sealed {}", sealed.path))
            })
        })
        .and_then(|()| ran_in(&tree, check, limit, signals))
        .and_then(|ended| {
            refuse_changed(&tree, &sealed)?;
            Ok(ended)
        });
    remove(scratch.path())
        .with_context(|| format!("cannot remove {}: remove it", scratch.path().display()))?;
    ended
}

pub(crate) fn sealed_files<'a>(
    root: &Path,
    manifest: &Manifest,
    check: &'a SealedCheck,
) -> anyhow::Result<Vec<Sealed<'a>>> {
    let past = match &manifest.origin {
        Origin::Past(past) => past,
        Origin::Synthetic(synthetic) => {
            let files = synthetic.sealed_files(root, &check.files)?;
            return Ok(check
                .files
                .iter()
                .zip(files)
                .map(|(path, file)| Sealed { path, file })
                .collect());
        }
    };
    let revision = match &check.revision {
        Some(revision) => revision,
        None => past.landed()?,
    };
    git::refuse_missing(root, "sealed files' revision", revision)?;
    check
        .files
        .iter()
        .map(|path| {
            let file = git::file_at(root, revision, path)
                .with_context(|| format!("cannot read the sealed {path}"))?;
            Ok(Sealed { path, file })
        })
        .collect()
}

pub(crate) fn temporary_directory_outside(repos: &[&Path]) -> anyhow::Result<PathBuf> {
    let asked = std::env::temp_dir();
    let at = asked
        .canonicalize()
        .with_context(|| format!("cannot find the temporary directory {}", asked.display()))?;
    for repo in repos {
        for directory in git::directories_of(repo)? {
            let directory = directory
                .canonicalize()
                .with_context(|| format!("cannot find {}", directory.display()))?;
            ensure!(
                !at.starts_with(&directory),
                "the temporary directory {} is inside the repository {}: set TMPDIR to one outside it",
                at.display(),
                directory.display()
            );
        }
    }
    Ok(at)
}

fn write_over(tree: &Path, sealed: &Sealed<'_>) -> anyhow::Result<()> {
    let path = tree.join(sealed.path);
    let mut directory = tree.to_path_buf();
    for part in Path::new(sealed.path).parent().into_iter().flatten() {
        directory.push(part);
        if !is_a_directory_itself(&directory)? {
            clear(&directory)?;
            std::fs::create_dir(&directory)?;
        }
    }
    clear(&path)?;
    let FileAt {
        content,
        executable,
    } = &sealed.file;
    if *executable {
        os::write_program(&path, content)?;
    } else {
        std::fs::write(&path, content)?;
    }
    Ok(())
}

fn refuse_changed(tree: &Path, sealed: &[Sealed<'_>]) -> anyhow::Result<()> {
    let mut changed = Vec::new();
    for sealed in sealed {
        let same = is_as_written(tree, sealed)
            .with_context(|| format!("cannot read back the sealed {}", sealed.path))?;
        if !same {
            changed.push(sealed.path);
        }
    }
    ensure!(
        changed.is_empty(),
        "the sealed {} changed while the command ran, so its answer may not be the sealed check's: see what in the candidate or the command writes there",
        changed.join(", ")
    );
    Ok(())
}

fn is_as_written(tree: &Path, sealed: &Sealed<'_>) -> std::io::Result<bool> {
    let mut directory = tree.to_path_buf();
    for part in Path::new(sealed.path).parent().into_iter().flatten() {
        directory.push(part);
        if !is_a_directory_itself(&directory)? {
            return Ok(false);
        }
    }
    let path = tree.join(sealed.path);
    let found = match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        found => found?,
    };
    let FileAt {
        content,
        executable,
    } = &sealed.file;
    Ok(found.is_file()
        && (found.permissions().mode() & OWNER_MAY_RUN != 0) == *executable
        && usize::try_from(found.len()) == Ok(content.len())
        && std::fs::read(&path)? == *content)
}

fn is_a_directory_itself(path: &Path) -> std::io::Result<bool> {
    match path.symlink_metadata() {
        Ok(found) => Ok(found.is_dir()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn clear(path: &Path) -> std::io::Result<()> {
    if is_a_directory_itself(path)? {
        return std::fs::remove_dir_all(path);
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn ran_in(
    tree: &Path,
    check: &SealedCheck,
    limit: Duration,
    signals: &mut HeldSignals,
) -> anyhow::Result<Ended> {
    let Some((program, args)) = check.command.split_first() else {
        bail!("its sealed_check has an empty command");
    };
    let program = match program.contains('/') {
        true => tree.join(program),
        false => PathBuf::from(program),
    };
    let mut asked = std::process::Command::new(program);
    asked.args(args).current_dir(tree);
    let (ran, mut output) = match &check.results {
        None => {
            asked.stdout(std::io::stderr());
            (proof::run_to_its_end(asked, Some(limit), signals)?, None)
        }
        Some(_) => {
            let mut output = tempfile::tempfile().context("cannot keep the command's output")?;
            let printed = |part: &[u8]| {
                std::io::stderr().write_all(part)?;
                output.write_all(part)
            };
            let ran = proof::relaying_output(asked, printed, |asked| {
                proof::run_to_its_end(asked, Some(limit), signals)
            })?;
            (ran, Some(output))
        }
    };
    let ended = match ran.timed_out {
        true => jobs::Ended::Stopped,
        false => ended_with(ran.status)?,
    };
    let judged = match (
        lane::verdict_of(&ended.into(), ran.timed_out, check.time_limit),
        &check.results,
        &mut output,
    ) {
        (Judged::Pass, Some(results), Some(output)) => results.judge_exit_0(output)?,
        (judged, _, _) => judged,
    };
    Ok(Ended { judged, output })
}

fn ended_with(status: ExitStatus) -> anyhow::Result<jobs::Ended> {
    use std::os::unix::process::ExitStatusExt;

    match (status.code(), status.signal()) {
        (Some(code), _) => Ok(jobs::Ended::Exited { code }),
        (None, Some(signal)) => Ok(jobs::Ended::Signaled { signal }),
        (None, None) => bail!("the command ended with {status}, which says nothing"),
    }
}
