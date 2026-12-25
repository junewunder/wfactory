use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;

use wf::{Factory, Hand, SignedDuration, anyhow};

const NAME: &str = "branch-over-budget";
const EVERY: SignedDuration = SignedDuration::from_mins(5);
const READS_BACK: SignedDuration = SignedDuration::from_hours(24);
const OVER_AT_THE_BASE: &[u8] = b"over its budget at the base: ";

pub fn register(factory: Factory) -> Factory {
    factory.every(NAME, EVERY, read_new_outputs)
}

fn checks_of_a_unit() -> [Vec<String>; 2] {
    [
        crate::check().command,
        crate::chosen_tests::BY_XTASK.map(String::from).into(),
    ]
}

fn read_new_outputs(hand: &mut Hand<'_>) -> Result<(), String> {
    let since = hand.now() - READS_BACK;
    let outputs = hand
        .tracker()
        .outputs_not_read_for_budgets(&checks_of_a_unit(), since)
        .map_err(|error| format!("cannot list the outputs of checks: {error}"))?;
    let mut failed = Vec::new();
    for output in outputs {
        let kept = named_in_file(&output.path)
            .map_err(anyhow::Error::from)
            .and_then(|files| {
                let now = hand.now();
                Ok(hand
                    .tracker()
                    .keep_files_over_budget(output.job, &files, now)?)
            });
        if let Err(error) = kept {
            failed.push(format!(
                "cannot read the files over their budget of job {} from {}: {error}",
                output.job,
                output.path.display()
            ));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

fn named_in_file(path: &Path) -> std::io::Result<BTreeMap<String, String>> {
    match File::open(path) {
        Ok(file) => named_in(BufReader::new(file)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

fn named_in(output: impl BufRead) -> std::io::Result<BTreeMap<String, String>> {
    let mut named = BTreeMap::new();
    for line in output.split(b'\n') {
        let line = line?;
        let Some(told) = line.strip_prefix(OVER_AT_THE_BASE) else {
            continue;
        };
        if let Some((file, says)) = String::from_utf8_lossy(told).trim().split_once(": ")
            && !file.is_empty()
        {
            named.insert(file.to_owned(), says.to_owned());
        }
    }
    Ok(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHAT_THE_CHECK_PRINTS: &str = include_str!("../../../xtask/src/test_run/at_base.rs");

    #[test]
    fn the_checks_own_words_for_a_base_over_its_budget_are_read_and_no_other_line_is()
    -> std::io::Result<()> {
        let words = String::from_utf8_lossy(OVER_AT_THE_BASE);
        assert!(
            WHAT_THE_CHECK_PRINTS
                .contains(&format!("pub const OVER_AT_THE_BASE: &str = \"{words}\";"))
        );
        let output = b"\xff\n    over its budget at the base: b/tests/b.rs: quoted\nover its budget at the base: a/tests/a.rs: took 90.0s\nover its budget at the base: \n";
        assert_eq!(
            named_in(output.as_slice())?,
            BTreeMap::from([(String::from("a/tests/a.rs"), String::from("took 90.0s"))])
        );
        Ok(())
    }
}
