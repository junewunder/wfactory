use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};

pub const FILE: &str = "xtask-test-passes.json";
const COUNTS_FOR: SignedDuration = SignedDuration::from_hours(6);

pub struct Passes {
    file: PathBuf,
    by_test: BTreeMap<String, BTreeMap<String, Timestamp>>,
}

impl Passes {
    pub fn kept_in(folder: &Path) -> Passes {
        Passes::kept_as(folder.join(FILE))
    }

    pub fn kept_as(file: PathBuf) -> Passes {
        let by_test = std::fs::read(&file)
            .ok()
            .and_then(|kept| serde_json::from_slice(&kept).ok())
            .unwrap_or_default();
        Passes { file, by_test }
    }

    pub fn still_counts(&self, test: &str, key: &str, now: Timestamp) -> Option<Timestamp> {
        let passed_at = *self.by_test.get(test)?.get(key)?;
        counts(passed_at, now).then_some(passed_at)
    }

    pub fn add(&mut self, test: String, key: String, now: Timestamp) {
        self.by_test.entry(test).or_default().insert(key, now);
    }

    pub fn remove_all_of(&mut self, test: &str) {
        self.by_test.remove(test);
    }

    pub fn write(mut self, now: Timestamp) -> std::io::Result<()> {
        self.by_test.retain(|_, passes| {
            passes.retain(|_, passed_at| counts(*passed_at, now));
            !passes.is_empty()
        });
        let written = self.replace_the_file();
        if written.is_err() {
            let _ = std::fs::remove_file(&self.file);
        }
        written
    }

    fn replace_the_file(&self) -> std::io::Result<()> {
        let folder = self.file.parent().unwrap_or(Path::new("."));
        let written = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&written, &self.by_test)?;
        written.persist(&self.file)?;
        Ok(())
    }
}

fn counts(passed_at: Timestamp, now: Timestamp) -> bool {
    let age = now.duration_since(passed_at);
    !age.is_negative() && age < COUNTS_FOR
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: i64) -> Timestamp {
        Timestamp::from_second(1_000_000_000 + hour * 3600).unwrap()
    }

    #[test]
    fn a_pass_counts_for_less_than_six_hours_and_never_before_it_was_made() {
        let folder = tempfile::tempdir().unwrap();
        let mut passes = Passes::kept_in(folder.path());
        passes.add("t".into(), "key".into(), at(0));
        passes.write(at(0)).unwrap();
        let counts_at = |hour| {
            Passes::kept_in(folder.path())
                .still_counts("t", "key", at(hour))
                .is_some()
        };
        assert_eq!([-1, 0, 5, 6].map(counts_at), [false, true, true, false]);
        Passes::kept_in(folder.path()).write(at(6)).unwrap();
        let left = std::fs::read_to_string(folder.path().join(FILE)).unwrap();
        assert_eq!(left, "{}", "a pass too old to count is not kept");
    }

    #[test]
    fn a_file_cut_short_holds_no_pass() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(FILE), "{\"t\":{\"key\":").unwrap();
        let passes = Passes::kept_in(folder.path());
        assert_eq!(passes.still_counts("t", "key", at(0)), None);
    }
}
