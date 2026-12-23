use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, ensure};
use proof::HeldSignals;
use serde::Serialize;
use wf::clap::{ArgMatches, Command};
use wf::{Hand, Judged};

use crate::check::{self, AsFound, Candidate, FAIL, NO_VERDICT, judge, no_verdict};
use crate::git;
use crate::manifest::{Manifest, Origin};
use crate::materialize::{CASES_DIR, ID, id};
use crate::split::Use;

pub const VALIDITY_FILE: &str = "validity.json";

const RIGHT: &str = "right";
const WRONG: &str = "wrong";
const PATCH: &str = "patch";
const NO_REVISION: &str = "0000000000000000000000000000000000000000";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Expected {
    Pass,
    Fail,
    NoVerdict,
}

impl Expected {
    fn is_met_by(self, judged: &Judged) -> bool {
        self == verdict_of(judged)
    }

    fn in_words(self) -> &'static str {
        match self {
            Expected::Pass => "pass",
            Expected::Fail => "fail",
            Expected::NoVerdict => "no verdict",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Run {
    pub run: String,
    pub expected: Expected,
    pub agrees: bool,
    #[serde(flatten)]
    pub judged: Judged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Standing {
    Valid,
    Invalid { disagreed: Vec<String> },
    Unproven { lacks: Vec<&'static str> },
}

#[derive(Debug, Serialize)]
pub struct Validity {
    pub id: String,
    pub title: String,
    #[serde(flatten)]
    pub standing: Standing,
    pub runs: Vec<Run>,
}

struct Asked {
    run: String,
    expected: Expected,
    tree: Tree,
}

enum Tree {
    Base { patch: Option<PathBuf> },
    Revision(String),
}

pub(crate) fn command() -> Command {
    Command::new("validate")
        .about("Show that a case's sealed check passes other correct work and fails known wrong work: exits 0 when valid, 1 when invalid, 75 when unproven")
        .long_about("Run a case's sealed check, as case check does, on its base revision, which must fail, on its landed revision when it has one, which must pass, on each alternative, and on a revision that does not exist, which must give no verdict.\n\nThe alternatives are patches against the base revision, as git diff --binary writes them, beside the case's file: each cases/<id>/right/*.patch is another correct implementation and must pass, and each cases/<id>/wrong/*.patch is a known wrong one and must fail. A patch that does not apply gives no verdict, which disagrees with either. The base of a synthetic case is its directory base/, and it has no landed revision.\n\nThe case is valid when every run agrees, invalid when any does not, and unproven when all agree but it has no right or no wrong alternative. Prints each run and the result, and writes them to cases/<id>/validity.json under the state directory, over any earlier result. Exits 0 when valid, 1 when invalid and 75 when unproven or when it could not finish, which leaves an earlier result as it was.")
        .arg(id())
        .arg(Use::arg())
}

pub(crate) fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let validity = validate(hand.root()?, hand.state_dir(), id, Use::asked(matches)?)?;
    hand.show(&validity.in_words(), &serde_json::to_value(&validity)?)?;
    Ok(match validity.standing {
        Standing::Valid => ExitCode::SUCCESS,
        Standing::Invalid { .. } => ExitCode::from(FAIL),
        Standing::Unproven { .. } => ExitCode::from(NO_VERDICT),
    })
}

pub fn validate(root: &Path, state_dir: &Path, id: &str, purpose: Use) -> anyhow::Result<Validity> {
    let manifest = Manifest::open(root, id, purpose)?;
    let span = tracing::info_span!("case", case = id, key = manifest.unit());
    let _entered = span.enter();
    let validity = validity_of(root, state_dir, id, manifest)?;
    let path = validity.write(state_dir)?;
    tracing::info!(
        name: "case.validated",
        case = id,
        standing = ?validity.standing,
        path = %path.display(),
        "case.validated"
    );
    Ok(validity)
}

fn validity_of(
    root: &Path,
    state_dir: &Path,
    id: &str,
    manifest: Manifest,
) -> anyhow::Result<Validity> {
    manifest.refuse_short_revisions()?;
    let folder = root.join(CASES_DIR).join(id);
    let right = alternatives(&folder, RIGHT, Expected::Pass)?;
    let wrong = alternatives(&folder, WRONG, Expected::Fail)?;
    let lacks: Vec<&'static str> = [(RIGHT, &right), (WRONG, &wrong)]
        .into_iter()
        .filter(|(_, found)| found.is_empty())
        .map(|(side, _)| side)
        .collect();

    let as_found = AsFound::now(root, state_dir, &manifest);
    let mut signals = HeldSignals::hold()?;
    let mut runs = Vec::new();
    for asked in runs_of(&manifest, right.into_iter().chain(wrong)) {
        let judged = match &asked.tree {
            Tree::Revision(revision) => {
                let candidate = Candidate {
                    repo: root,
                    revision,
                };
                judge(root, id, &manifest, &as_found, &candidate, &mut signals)
            }
            Tree::Base { patch } => judge_base(
                root,
                id,
                &manifest,
                &as_found,
                patch.as_deref(),
                &mut signals,
            )
            .unwrap_or_else(no_verdict),
        };
        signals.refuse_once_told_to_stop()?;
        runs.push(Run {
            run: asked.run,
            expected: asked.expected,
            agrees: asked.expected.is_met_by(&judged),
            judged,
        });
    }
    Ok(Validity {
        id: id.to_owned(),
        title: manifest.title,
        standing: standing(&runs, lacks),
        runs,
    })
}

fn runs_of(manifest: &Manifest, alternatives: impl Iterator<Item = Asked>) -> Vec<Asked> {
    let base = Asked {
        run: String::from("base"),
        expected: Expected::Fail,
        tree: Tree::Base { patch: None },
    };
    let landed = manifest
        .past()
        .and_then(|past| past.landed.clone())
        .map(|landed| Asked {
            run: String::from("landed"),
            expected: Expected::Pass,
            tree: Tree::Revision(landed),
        });
    let missing = Asked {
        run: String::from("no such revision"),
        expected: Expected::NoVerdict,
        tree: Tree::Revision(NO_REVISION.to_owned()),
    };
    std::iter::once(base)
        .chain(landed)
        .chain([missing])
        .chain(alternatives)
        .collect()
}

fn alternatives(folder: &Path, side: &str, expected: Expected) -> anyhow::Result<Vec<Asked>> {
    let dir = folder.join(side);
    let cannot = || format!("cannot list {}", dir.display());
    let entries = match std::fs::read_dir(&dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(cannot)?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let patch = entry.with_context(cannot)?.path();
        ensure!(
            patch
                .extension()
                .is_some_and(|extension| extension == PATCH)
                && patch.is_file(),
            "{} is not a patch file: name an alternative <name>.{PATCH}, or move it out of {side}/",
            patch.display()
        );
        let name = patch.file_name().unwrap_or_default().to_string_lossy();
        let run = format!("{side}/{name}");
        let patch = patch
            .canonicalize()
            .with_context(|| format!("cannot find {}", patch.display()))?;
        found.push(Asked {
            run,
            expected,
            tree: Tree::Base { patch: Some(patch) },
        });
    }
    found.sort_by(|one, other| one.run.cmp(&other.run));
    Ok(found)
}

fn judge_base(
    root: &Path,
    id: &str,
    manifest: &Manifest,
    as_found: &AsFound,
    patch: Option<&Path>,
    signals: &mut HeldSignals,
) -> anyhow::Result<Judged> {
    let outside = check::temporary_directory_outside(&[root])?;
    let scratch = tempfile::Builder::new()
        .prefix("case-base-")
        .tempdir_in(&outside)
        .with_context(|| format!("cannot write in {}", outside.display()))?;
    let repo = scratch.path();
    let base = match &manifest.origin {
        Origin::Past(past) => {
            git::make_repository_of_its_own(root, repo, &past.base)?;
            past.base.clone()
        }
        Origin::Synthetic(synthetic) => {
            synthetic.make_repository(root, repo)?;
            git::commit_named(repo, "HEAD")?
        }
    };
    let revision = match patch {
        Some(patch) => git::commit_patch(repo, &base, patch)?,
        None => base,
    };
    let candidate = Candidate {
        repo,
        revision: &revision,
    };
    Ok(judge(root, id, manifest, as_found, &candidate, signals))
}

fn standing(runs: &[Run], lacks: Vec<&'static str>) -> Standing {
    let disagreed: Vec<String> = runs
        .iter()
        .filter(|run| !run.agrees)
        .map(|run| run.run.clone())
        .collect();
    if !disagreed.is_empty() {
        Standing::Invalid { disagreed }
    } else if !lacks.is_empty() {
        Standing::Unproven { lacks }
    } else {
        Standing::Valid
    }
}

fn verdict_of(judged: &Judged) -> Expected {
    match judged {
        Judged::Pass => Expected::Pass,
        Judged::Fail { .. } => Expected::Fail,
        Judged::NoVerdict { .. } => Expected::NoVerdict,
    }
}

impl Validity {
    fn in_words(&self) -> String {
        let runs = self.runs.iter().map(Run::in_words);
        let result = match &self.standing {
            Standing::Valid => String::from("valid"),
            Standing::Invalid { disagreed } => {
                format!("invalid: {} disagreed", disagreed.join(", "))
            }
            Standing::Unproven { lacks } => format!(
                "unproven: it has no {} alternative, so add a patch under {}",
                lacks.join(" and no "),
                lacks
                    .iter()
                    .map(|side| format!("{CASES_DIR}/{}/{side}/", self.id))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
        };
        runs.chain([format!("{} ({}): {result}", self.title, self.id)])
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn write(&self, state_dir: &Path) -> anyhow::Result<PathBuf> {
        let folder = state_dir.join(CASES_DIR).join(&self.id);
        let path = folder.join(VALIDITY_FILE);
        let cannot = || format!("cannot write {}", path.display());
        std::fs::create_dir_all(&folder).with_context(cannot)?;
        let mut file = tempfile::NamedTempFile::new_in(state_dir).with_context(cannot)?;
        serde_json::to_writer_pretty(&mut file, self).with_context(cannot)?;
        file.write_all(b"\n").with_context(cannot)?;
        file.persist(&path).with_context(cannot)?;
        Ok(path)
    }
}

impl Run {
    fn in_words(&self) -> String {
        let verdict = verdict_of(&self.judged).in_words();
        let why = match &self.judged {
            Judged::Pass => String::new(),
            Judged::Fail { why, .. } | Judged::NoVerdict { why } => format!(" ({why})"),
        };
        match self.agrees {
            true => format!("{}: {verdict}, as it must{why}", self.run),
            false => format!(
                "{}: {verdict}, but it must be {}{why}",
                self.run,
                self.expected.in_words()
            ),
        }
    }
}

pub(crate) fn is_all_there_is_in(folder: &Path) -> anyhow::Result<bool> {
    let cannot = || format!("cannot list {}", folder.display());
    let entries = match std::fs::read_dir(folder) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(false);
        }
        entries => entries.with_context(cannot)?,
    };
    let mut holds_it = false;
    for entry in entries {
        if entry.with_context(cannot)?.file_name() != VALIDITY_FILE {
            return Ok(false);
        }
        holds_it = true;
    }
    Ok(holds_it)
}
