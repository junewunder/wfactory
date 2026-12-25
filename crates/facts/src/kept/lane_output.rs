use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde_json::Value;

use super::whose::{JobOfASession, Whose};
use super::{Goes, Held, Opened, Place, open};
use crate::logged::from_micros;

pub const LANE_OUTPUT: Place = Place {
    name: "lane-output",
    path: lane::JOBS_DIR,
    holds: "what each lane that up started and that has ended printed while sessions ran, which an earlier wf build filled with their prompts and with what they handed in",
    typed_by_a_person: true,
    count,
    remove,
};

const STARTED_AND_ENDED: &str = "
SELECT name, at, json_extract(fields, '$.id'), json_extract(fields, '$.actor')
FROM event WHERE name IN ('job.launched', 'job.ended') ORDER BY id";

struct Ended {
    job: i64,
    from: jiff::Timestamp,
    to: jiff::Timestamp,
}

fn members_that_ended(opened: &Opened) -> anyhow::Result<Vec<Ended>> {
    let mut running = HashMap::new();
    let mut ended = Vec::new();
    for row in opened.reader.query(STARTED_AND_ENDED)?.rows {
        let [Value::String(name), at, job, actor] = row.as_slice() else {
            continue;
        };
        let Some(job) = job.as_i64() else { continue };
        let at = from_micros(at.as_i64().unwrap_or_default())?;
        if name == "job.launched" {
            if actor == lane::KEEPER_ACTOR {
                running.insert(job, at);
            }
        } else if let Some(from) = running.remove(&job) {
            ended.push(Ended { job, from, to: at });
        }
    }
    Ok(ended)
}

fn ran_meanwhile(member: &Ended, session: &JobOfASession) -> bool {
    session.first <= member.to && session.last >= member.from
}

fn outputs(state_dir: &Path) -> anyhow::Result<Vec<(PathBuf, Vec<Held>)>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let folder = state_dir.join(lane::JOBS_DIR);
    let whose = Whose::read(&opened)?;
    let mut outputs = Vec::new();
    for member in members_that_ended(&opened)? {
        let path = jobs::output_in(&folder, jobs::JobId(member.job));
        let mut bytes = match std::fs::metadata(&path) {
            Ok(about) => about.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot look at {}", path.display()));
            }
        };
        let held: Vec<Held> = whose
            .jobs
            .values()
            .filter(|session| ran_meanwhile(&member, session))
            .map(|session| Held {
                sessions: session.sessions.iter().cloned().collect(),
                unit: session.attempt.map(|(unit, _)| unit),
                first: Some(session.first),
                last: Some(session.last),
                bytes: std::mem::take(&mut bytes),
            })
            .collect();
        outputs.push((path, held));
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
