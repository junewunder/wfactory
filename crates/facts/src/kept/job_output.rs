use std::path::{Path, PathBuf};

use anyhow::Context;

use super::launches::Launches;
use super::whose::Whose;
use super::{Goes, Held, Place, open};

pub const JOB_OUTPUT: Place = Place {
    name: "job-output",
    path: lane::JOBS_DIR,
    holds: "what each other job that has ended printed: the checks and commands wf ran for a unit, a job a session started, and job start from any shell",
    typed_by_a_person: false,
    count,
    remove,
};

fn outputs(state_dir: &Path) -> anyhow::Result<Vec<(PathBuf, Vec<Held>)>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let folder = state_dir.join(lane::JOBS_DIR);
    let whose = Whose::read(&opened)?;
    let mut outputs = Vec::new();
    for (job, of) in Launches::read(&opened, &whose)?.ended() {
        let path = jobs::output_in(&folder, jobs::JobId(job));
        let mut held = Vec::new();
        for (unit, sessions) in of {
            held.extend(Held::of_file(&path, sessions.clone(), *unit)?);
        }
        for counted_already in held.iter_mut().skip(1) {
            counted_already.bytes = 0;
        }
        if !held.is_empty() {
            outputs.push((path, held));
        }
    }
    Ok(outputs)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let outputs = outputs(state_dir)?;
    Ok(outputs.into_iter().flat_map(|(_, held)| held).collect())
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    for (path, held) in outputs(state_dir)? {
        if held.iter().any(goes) {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
    }
    Ok(())
}
