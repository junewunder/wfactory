use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wf::anyhow::{self, bail};
use wf::{Cx, Ensured, Hand, IssueRef, NewUnit, Outcome, Stop, Unit, UnitId, Workspace, json};

use super::kept::{Graded, KeptGrade, Readings, Understood};
use super::{
    COMMAND, LANE, answer, ask, changed_by_session, ensure_outside_a_session, finished_readings,
    handed_in,
};
use crate::arm::fill;
use crate::intake::reading::{GRADE_FORMAT, Grade, Reading, Reference};

pub const KIND: &str = "reading-grade";
pub const NAME: &str = "grade";
const REFERENCE: &str = "reference.md";
const READING: &str = "reading.json";
const SHUFFLED: &str = "readings_shuffled";
const KEPT: &str = "grade_kept";
const ASKS_FOR_A_GRADE: &str = "Someone was given an assignment and wrote down what they understood of it. `{reading}` holds what they wrote, and `{reference}` everything they were given. Grade the first against the second. Go by these two files alone, not by the code, GitHub or what you would have understood yourself. Do none of the assignment and change no file, or your grade counts for nothing. Ask the owner nothing.

{format}

When you submit, the outcome is done and the report is that JSON object alone.";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    issue: IssueRef,
    readings: UnitId,
}

#[derive(Debug, Serialize, Deserialize)]
struct Shuffled {
    reference: String,
    readings: Vec<ToGrade>,
    invalid: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct ToGrade {
    reader: u32,
    reading: Reading,
}

pub fn queue(of: UnitId, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    ensure_outside_a_session(&format!(
        "{COMMAND} {NAME} would spend one more for each reading"
    ))?;
    let (readings, issue) = finished_readings(of, hand)?;
    let kept = readings.kept().map_err(anyhow::Error::msg)?;
    let valid = kept
        .iter()
        .filter(|kept| kept.result.why_invalid().is_none())
        .count();
    if valid == 0 {
        bail!("none of unit {of}'s readings is valid, so there is nothing to grade");
    }
    let reference = readings.reference().map_err(anyhow::Error::msg)?;
    let title = format!(
        "Grade the readings of {}",
        titled(&reference, issue.number)?
    );
    let now = hand.now();
    let ensured = hand.tracker().ensure(
        &format!("{KIND}:{of}"),
        &NewUnit {
            title: &title,
            kind: KIND,
            payload: Some(&serde_json::to_value(Asked {
                issue,
                readings: of,
            })?),
            ..NewUnit::default()
        },
        now,
    )?;
    match ensured {
        Ensured::Added(unit) => hand.show(
            &format!("queued \"{title}\" (unit {unit}): a lane of the kind {LANE} takes it"),
            &json!({ "unit": unit, "readings": valid }),
        ),
        Ensured::Exists(unit) => bail!(
            "\"{}\" (unit {}) already grades them and is {}: wait for it, or drop it to grade them anew",
            unit.title,
            unit.id,
            unit.state
        ),
    }
}

pub fn titled(reference: &str, number: u64) -> anyhow::Result<String> {
    let title = Reference::title_in(reference)
        .ok_or_else(|| anyhow::anyhow!("the kept reference does not name the issue's title"))?;
    Ok(format!("{title} (#{number})"))
}

pub fn grade(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Asked {
        issue,
        readings: of,
    } = unit.payload()?;
    let workspace = cx.workspace_at_tip()?;
    let readings = Readings::of_unit(cx.state_dir(), of);
    let seed = cx.unit();
    let Shuffled {
        reference,
        readings: shuffled,
        invalid,
    } = cx.observe(&workspace, SHUFFLED, |_| {
        readings.drop_grades()?;
        shuffled(&readings, seed)
    })?;
    let mut graded = 0;
    for one in &shuffled {
        let span = tracing::info_span!(
            "grade",
            unit = cx.unit().0,
            attempt = cx.attempt(),
            issue = issue.key(),
            readings = of.0,
            reader = one.reader
        );
        let _entered = span.enter();
        let kept = one_grade(cx, &workspace, &reference, one)?;
        cx.observe(&workspace, KEPT, |_| readings.keep_grade(&kept))?;
        graded += usize::from(kept.result.why_invalid().is_none());
    }
    Ok(Outcome::Finished {
        note: format!(
            "{graded} of {} valid readings graded, {invalid} invalid and skipped: {COMMAND} {} {of} counts them",
            shuffled.len(),
            super::show::NAME
        ),
    })
}

fn shuffled(readings: &Readings, seed: UnitId) -> Result<Shuffled, String> {
    let kept = readings.kept()?;
    let all = kept.len();
    let mut valid: Vec<ToGrade> = kept
        .into_iter()
        .filter_map(|kept| match kept.result {
            Understood::Reading(reading) => Some(ToGrade {
                reader: kept.reader,
                reading,
            }),
            Understood::Invalid(_) => None,
        })
        .collect();
    valid.sort_by_cached_key(|one| place(seed, one.reader));
    Ok(Shuffled {
        reference: readings.reference()?,
        invalid: all - valid.len(),
        readings: valid,
    })
}

fn place(seed: UnitId, reader: u32) -> [u8; 32] {
    Sha256::new()
        .chain_update(seed.0.to_le_bytes())
        .chain_update(reader.to_le_bytes())
        .finalize()
        .into()
}

fn one_grade(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    reference: &str,
    ToGrade { reader, reading }: &ToGrade,
) -> Result<KeptGrade, Stop> {
    let given = cx.gather(workspace, REFERENCE, |_| {
        Ok::<_, String>(reference.to_owned())
    })?;
    let text = format!("{:#}", json!(reading));
    let understood = cx.gather(workspace, READING, |_| Ok::<_, String>(text.clone()))?;
    let prompt = fill(
        ASKS_FOR_A_GRADE,
        &[
            ("reading", &understood.relative_path().display().to_string()),
            ("reference", &given.relative_path().display().to_string()),
            ("format", GRADE_FORMAT),
        ],
    );
    let said = cx.session(workspace, &ask(prompt, vec![understood, given]))?;
    let changed = changed_by_session(cx, workspace, &[(REFERENCE, reference), (READING, &text)])?;
    let result = handed_in(&said, &changed, "grade")
        .and_then(|report| Grade::from_answer(report, reading))
        .map_or_else(Graded::Invalid, Graded::Grade);
    tracing::info!(
        name: "grade.ended",
        unit = cx.unit().0,
        attempt = cx.attempt(),
        reader,
        said = said.name(),
        valid = result.why_invalid().is_none(),
        why = result.why_invalid(),
        "grade.ended"
    );
    Ok(KeptGrade {
        reader: *reader,
        unit: cx.unit(),
        attempt: cx.attempt(),
        session: said.session().map(|session| session.id().to_owned()),
        result,
        answer: answer(&said).map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_of_grading_follows_from_the_unit_and_is_not_the_readers_order() {
        let order = |seed: i64| {
            let mut readers: Vec<u32> = (1..=20).collect();
            readers.sort_by_cached_key(|&reader| place(UnitId(seed), reader));
            readers
        };
        assert_eq!(order(2), order(2));
        assert_ne!(order(2), order(3));
        assert!(!order(2).is_sorted());
    }
}
