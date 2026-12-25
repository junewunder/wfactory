use std::collections::BTreeMap;
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use rusqlite::Connection;

use crate::{Error, JobId};

pub const OUTPUTS_CUT_EVENT: &str = "job.outputs_cut";
pub const CUT_KEEPS_BYTES: u64 = 4000;
pub const DEFAULT_OUTPUTS_KEPT: OutputsKept = OutputsKept {
    whole_for: SignedDuration::from_hours(14 * 24),
    at_most: 2 << 30,
};

const NOTE_AT_MOST: u64 = 200;
const CUT_NOTE_STARTS: &str = "wf took ";
const CUT_NOTE_GOES_ON: &str = " bytes out of the start of this output at ";
const BEING_CUT: &str = "being-cut";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputsKept {
    pub whole_for: SignedDuration,
    pub at_most: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutputsCut {
    pub files: usize,
    pub freed_bytes: u64,
}

struct Ended {
    at: Timestamp,
    id: JobId,
    bytes: u64,
}

pub fn cut_old_outputs(
    conn: &Connection,
    outputs: &Path,
    kept: &OutputsKept,
    is_needed: impl Fn(JobId, Option<&str>) -> bool,
    now: Timestamp,
) -> Result<OutputsCut, Error> {
    let mut cut = OutputsCut::default();
    let folder = match held_alone(outputs) {
        Ok(Some(folder)) => folder,
        Ok(None) => return Ok(cut),
        Err(why) => {
            not_cut(outputs, &why);
            return Ok(cut);
        }
    };
    let sizes = match sizes_in(outputs) {
        Ok(sizes) => sizes,
        Err(why) => {
            not_cut(outputs, &why);
            return Ok(cut);
        }
    };
    let mut total: u64 = 0;
    let mut may_be_cut = Vec::new();
    let mut statement = conn.prepare("SELECT id, ended_at, tag FROM job")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id = JobId(row.get(0)?);
        let Some(bytes) = sizes.get(&id).copied() else {
            continue;
        };
        total = total.saturating_add(bytes);
        let Some(ended_at) = row.get::<_, Option<i64>>(1)? else {
            continue;
        };
        let tag: Option<String> = row.get(2)?;
        if !is_worth_cutting(bytes) || is_needed(id, tag.as_deref()) {
            continue;
        }
        let at = Timestamp::from_millisecond(ended_at).map_err(|_| Error::Corrupt {
            id,
            column: "ended_at",
            value: ended_at.to_string(),
        })?;
        may_be_cut.push(Ended { at, id, bytes });
    }
    may_be_cut.sort_by_key(|ended| (ended.at, ended.id));
    let mut first_not_cut = None;
    for Ended { at, id, bytes } in may_be_cut {
        if now.duration_since(at) <= kept.whole_for && total <= kept.at_most {
            break;
        }
        let output = outputs.join(format!("{id}.out"));
        match cut_to_its_end(&output, &outputs.join(BEING_CUT), now) {
            Ok(left) => {
                let freed = bytes.saturating_sub(left);
                total = total.saturating_sub(freed);
                cut.files += 1;
                cut.freed_bytes += freed;
            }
            Err(why) if why.kind() == ErrorKind::NotFound => {
                total = total.saturating_sub(bytes);
            }
            Err(why) => {
                first_not_cut.get_or_insert((output, why));
            }
        }
    }
    drop(folder);
    if let Some((output, why)) = first_not_cut {
        not_cut(&output, &why);
    }
    if cut.files > 0 {
        tracing::info!(
            name: OUTPUTS_CUT_EVENT,
            files = cut.files,
            freed_bytes = cut.freed_bytes,
            "job.outputs_cut"
        );
    }
    Ok(cut)
}

fn is_worth_cutting(bytes: u64) -> bool {
    bytes > CUT_KEEPS_BYTES + NOTE_AT_MOST
}

fn held_alone(outputs: &Path) -> io::Result<Option<File>> {
    let folder = match File::open(outputs) {
        Ok(folder) => folder,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match folder.try_lock() {
        Ok(()) => Ok(Some(folder)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn sizes_in(outputs: &Path) -> io::Result<BTreeMap<JobId, u64>> {
    let mut sizes = BTreeMap::new();
    for entry in std::fs::read_dir(outputs)? {
        let entry = entry?;
        let Some(id) = job_of(&entry.file_name().to_string_lossy()) else {
            continue;
        };
        match entry.metadata() {
            Ok(output) if output.is_file() => {
                sizes.insert(id, output.len());
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(sizes)
}

fn job_of(file_name: &str) -> Option<JobId> {
    let id = JobId(file_name.strip_suffix(".out")?.parse().ok()?);
    (format!("{id}.out") == file_name).then_some(id)
}

fn cut_to_its_end(output: &Path, being_cut: &Path, now: Timestamp) -> io::Result<u64> {
    let mut whole = File::open(output)?;
    let found = whole.metadata()?;
    let taken_out = found.len().saturating_sub(CUT_KEEPS_BYTES);
    whole.seek(SeekFrom::Start(taken_out))?;
    let mut left = format!(
        "{CUT_NOTE_STARTS}{taken_out}{CUT_NOTE_GOES_ON}{now}, and its last {CUT_KEEPS_BYTES} bytes follow\n"
    )
    .into_bytes();
    whole.take(CUT_KEEPS_BYTES).read_to_end(&mut left)?;
    let mut end = File::create(being_cut)?;
    end.write_all(&left)?;
    end.set_permissions(found.permissions())?;
    std::fs::rename(being_cut, output)?;
    Ok(left.len() as u64)
}

pub fn is_cut_note(line: &str) -> bool {
    line.strip_prefix(CUT_NOTE_STARTS)
        .and_then(|rest| rest.split_once(CUT_NOTE_GOES_ON))
        .is_some_and(|(taken_out, _)| taken_out.parse::<u64>().is_ok())
}

fn not_cut(path: &Path, why: &io::Error) {
    tracing::warn!(
        name: "job.outputs_not_cut",
        path = %path.display(),
        why = %why,
        "job.outputs_not_cut"
    );
}

#[cfg(test)]
mod tests {
    use super::{CUT_KEEPS_BYTES, cut_to_its_end, is_cut_note, is_worth_cutting, job_of};
    use crate::JobId;

    #[test]
    fn what_a_cut_leaves_is_never_worth_cutting_again() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("1.out");
        let whole = std::fs::File::create(&output).unwrap();
        whole
            .set_len(1 << 50)
            .or_else(|_| whole.set_len(1 << 40))
            .unwrap();
        let latest = jiff::Timestamp::MAX;
        let left = cut_to_its_end(&output, &dir.path().join("cut"), latest).unwrap();
        assert!(left > CUT_KEEPS_BYTES);
        assert!(!is_worth_cutting(left), "{left}");
        let kept = std::fs::read(&output).unwrap();
        let first = String::from_utf8_lossy(&kept);
        assert!(is_cut_note(first.lines().next().unwrap()));
        assert!(!is_cut_note("wf took a look"));
    }

    #[test]
    fn only_the_name_wf_gives_an_output_names_its_job() {
        assert_eq!(job_of("12.out"), Some(JobId(12)));
        for other in [
            "012.out",
            "+12.out",
            "12.out.bak",
            "notes.out",
            "12",
            ".out",
        ] {
            assert_eq!(job_of(other), None, "{other}");
        }
    }
}
