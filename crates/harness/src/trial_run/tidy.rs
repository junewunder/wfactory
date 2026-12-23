use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use experiments::Trials;
use jobs::bytes_in_words;
use os::DiskWalk;
use wf::anyhow::{Context, Result, bail, ensure};
use wf::clap::{self, Args};
use wf::{Hand, json};

use super::{CASE_DIR, HANDED_IN, WORLD_DIR};

#[derive(Args)]
#[command(
    about = "Reduce every recorded trial to its evidence and print the disk space that freed",
    long_about = "Reduce every recorded trial to its evidence and print the disk space that freed, as trial run does once it has appended a record.\n\nWhat stays, at the path the record gives as evidence: the trial's own state and log, the prompts, the output of its sessions and jobs, the assignment and the commit handed in. That commit is in world/repo, a repository with no work tree, as refs/trial/handed-in, so case check --repo can judge it again. What goes: every work tree and all a build wrote.\n\nA trial without a record stays whole, and the count of those is printed. Exits 1 when a recorded trial could not be reduced, after trying the others."
)]
pub struct Tidy {}

impl Tidy {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        let _entered = tracing::info_span!("trial_tidy").entered();
        let worlds = worlds(hand.state_dir())?;
        let trials = Trials::of_state_dir(hand.state_dir()).all()?;
        let (mut freed, mut recorded, mut unrecorded) = (0, 0, 0);
        let mut failed = Vec::new();
        for place in worlds {
            let Some(trial) = trials
                .iter()
                .find(|trial| Path::new(&trial.evidence) == place)
            else {
                unrecorded += 1;
                continue;
            };
            recorded += 1;
            match reduce(&place, trial) {
                Ok(bytes) => freed += bytes,
                Err(error) => failed.push(format!("{}: {error:#}", place.display())),
            }
        }
        hand.show(
            &format!(
                "freed {} from trials with a record: {recorded}\nleft whole, without a record: {unrecorded}",
                bytes_in_words(freed)
            ),
            &json!({
                "freed_bytes": freed,
                "recorded": recorded,
                "without_a_record": unrecorded,
                "failed": failed,
            }),
        )?;
        if !failed.is_empty() {
            bail!(
                "could not reduce every recorded trial to its evidence:\n{}",
                failed.join("\n")
            );
        }
        Ok(())
    }
}

pub fn reduce(place: &Path, trial: &experiments::Trial) -> Result<u64> {
    let handed_in = trial.facts.get(HANDED_IN).and_then(|it| it.as_str());
    let reduced = freed_by(place, trial, handed_in);
    match &reduced {
        Ok(freed) => tracing::info!(
            name: "trial.tidied",
            case = trial.case,
            handed_in,
            freed,
            path = %place.display(),
            "trial.tidied"
        ),
        Err(error) => tracing::warn!(
            name: "trial.not_tidied",
            case = trial.case,
            why = format!("{error:#}"),
            path = %place.display(),
            "trial.not_tidied"
        ),
    }
    reduced
}

fn freed_by(place: &Path, trial: &experiments::Trial, handed_in: Option<&str>) -> Result<u64> {
    ensure!(
        handed_in.is_some() || trial.ending.how != HANDED_IN,
        "its record says a commit was handed in but not which: name it in the record's facts as {HANDED_IN}"
    );
    let _held_until_reduced = File::open(place)
        .and_then(|opened| opened.lock().map(|()| opened))
        .with_context(|| format!("cannot lock {}", place.display()))?;
    let before = DiskWalk::default().measure(place).bytes;
    cases::keep_only_evidence(&place.join(CASE_DIR), &place.join(WORLD_DIR), handed_in)?;
    Ok(before.saturating_sub(DiskWalk::default().measure(place).bytes))
}

fn worlds(state_dir: &Path) -> Result<Vec<PathBuf>> {
    let at = super::worlds_in(state_dir)?;
    let listed = || format!("cannot list {}", at.display());
    let entries = match std::fs::read_dir(&at) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(listed)?,
    };
    let mut worlds = Vec::new();
    for entry in entries {
        let entry = entry.with_context(listed)?;
        if entry.file_type().with_context(listed)?.is_dir() {
            worlds.push(entry.path());
        }
    }
    worlds.sort();
    Ok(worlds)
}
