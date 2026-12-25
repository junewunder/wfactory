use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::whose::Whose;
use super::{Goes, Held, Place, open};

pub const PRINTED: Place = Place {
    name: "session-output",
    path: "jobs",
    holds: "everything a lane's session printed: what it said, its calls and their results",
    typed_by_a_person: false,
    count,
    remove,
};

fn outputs(state_dir: &Path) -> anyhow::Result<Vec<(PathBuf, Held)>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let folder = state_dir.join(lane::JOBS_DIR);
    let mut outputs = Vec::new();
    for (id, job) in Whose::read(&opened)?.jobs {
        let path = jobs::output_in(&folder, jobs::JobId(id));
        let bytes = match std::fs::metadata(&path) {
            Ok(about) => about.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot look at {}", path.display()));
            }
        };
        let held = Held {
            sessions: job.sessions.into_iter().collect(),
            unit: job.attempt.map(|(unit, _)| unit),
            first: Some(job.first),
            last: Some(job.last),
            bytes,
            shared_bytes: BTreeMap::new(),
            whole_file: Some(path.clone()),
        };
        outputs.push((path, held));
    }
    Ok(outputs)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let outputs = outputs(state_dir)?;
    Ok(outputs.into_iter().map(|(_, held)| held).collect())
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    for (path, held) in outputs(state_dir)? {
        if goes(&held) {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
    }
    Ok(())
}
