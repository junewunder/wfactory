use std::path::Path;

use wf::anyhow;

use crate::record::{Claim, Record};
use crate::snapshot::Snapshot;

#[derive(Debug, Clone)]
pub struct LandedRecord {
    pub path: String,
    pub commit: String,
}

impl LandedRecord {
    pub fn parse(text: &str) -> Result<LandedRecord, String> {
        text.rsplit_once('@')
            .map(|(path, commit)| LandedRecord {
                path: path.to_owned(),
                commit: commit.to_owned(),
            })
            .ok_or_else(|| {
                String::from(
                    "write it as PATH@COMMIT, such as questions/till.toml@ and the commit's whole id",
                )
            })
    }
}

#[derive(Debug, Default)]
pub struct Asked {
    pub asks: String,
    pub at: String,
    pub landed: Vec<LandedRecord>,
    pub unanswered: Vec<String>,
}

pub fn problems(root: &Path, record: &Record, asked: &Asked) -> anyhow::Result<Vec<String>> {
    let mut problems = Vec::new();
    if record.question != asked.asks {
        problems.push(format!(
            "`question` is {:?}, and this unit asks {:?}: copy it as it was asked",
            record.question, asked.asks
        ));
    }
    if record.commit != asked.at {
        problems.push(format!(
            "`commit` is {:?}, and this question is asked at {}: take the evidence from that commit",
            record.commit, asked.at
        ));
    }
    for smaller in &asked.landed {
        problems.extend(left_out(root, record, smaller)?);
        problems.extend(cited_elsewhere(record, smaller));
    }
    for path in &asked.unanswered {
        if !left_by(record, path) {
            problems.push(format!(
                "the record leaves out {path}, a smaller question that got no answer: say what stays unknown without it in an [[unknown]] with `left_by = {path:?}`"
            ));
        }
    }
    for path in record
        .unknown
        .iter()
        .filter_map(|unknown| unknown.left_by.as_ref())
    {
        let split_into = asked.landed.iter().map(|smaller| &smaller.path);
        if !split_into
            .chain(&asked.unanswered)
            .any(|asked| asked == path)
        {
            problems.push(format!(
                "an unknown is left by {path}, and this question was not split into that one: leave `left_by` out"
            ));
        }
    }
    Ok(problems)
}

fn left_by(record: &Record, path: &str) -> bool {
    record
        .unknown
        .iter()
        .any(|unknown| unknown.left_by.as_deref() == Some(path))
}

fn left_out(
    root: &Path,
    record: &Record,
    smaller: &LandedRecord,
) -> anyhow::Result<Option<String>> {
    let LandedRecord { path, commit } = smaller;
    let snapshot = Snapshot::at(root, commit)?.ok_or_else(|| {
        anyhow::anyhow!("{commit}, where {path} landed, is no commit in this repository: fetch it")
    })?;
    let landed = Record::at(&snapshot, path)?
        .map_err(|why| anyhow::anyhow!("cannot read a smaller question's record {why}"))?;
    let claims: Vec<&str> = landed.standing_claims().map(Claim::name).collect();
    Ok(if claims.is_empty() {
        (!left_by(record, path)).then(|| {
            format!(
                "the record leaves out {path}, which landed with unknowns only: carry them over in an [[unknown]] with `left_by = {path:?}`"
            )
        })
    } else {
        let cites = record.cited.iter().any(|claim| &claim.record == path);
        (!cites).then(|| {
            format!(
                "the record cites nothing from {path}, a smaller question that was answered: cite what it found with [[cited]], also where it contradicts another. It holds: {}",
                claims.join(", ")
            )
        })
    })
}

fn cited_elsewhere(record: &Record, smaller: &LandedRecord) -> Vec<String> {
    record
        .cited
        .iter()
        .filter(|claim| claim.record == smaller.path && claim.commit != smaller.commit)
        .map(|claim| {
            format!(
                "claim {:?} cites {} at {}, and it landed at {}: cite it there",
                claim.name, smaller.path, claim.commit, smaller.commit
            )
        })
        .collect()
}
