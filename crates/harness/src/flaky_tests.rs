use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;

use wf::clap::{ArgMatches, Command};
use wf::{Factory, FlakyTest, Hand, SignedDuration, anyhow};

const NAME: &str = "flaky-tests";
const EVERY: SignedDuration = SignedDuration::from_mins(5);
const FLAKY: &[u8] = b"flaky test: ";

pub fn register(factory: Factory) -> Factory {
    factory
        .command(
            Command::new(NAME)
                .about("List each test a passing gate had to run twice, with how often and when it last did")
                .after_help("Most often first. A scheduled function of the same name reads each passing gate's output once, from every lane, session and stack lander of this state directory. A test counts once for each gate, and news tells one again at most once a day. The last job's output has what the test printed when it failed."),
            report,
        )
        .every(NAME, EVERY, read_new_outputs)
}

fn gate_commands() -> [Vec<String>; 2] {
    [crate::check().command, crate::stack_gate().command]
}

fn read_new_outputs(hand: &mut Hand<'_>) -> Result<(), String> {
    let outputs = hand
        .tracker()
        .passing_outputs_not_read(&gate_commands())
        .map_err(|error| format!("cannot list the outputs of passing gates: {error}"))?;
    let mut failed = Vec::new();
    for output in outputs {
        let unit = output
            .tag
            .as_deref()
            .and_then(lane::attempt_of_job)
            .map(|(unit, _)| unit);
        let kept = named_in_file(&output.path)
            .map_err(anyhow::Error::from)
            .and_then(|tests| {
                let now = hand.now();
                Ok(hand
                    .tracker()
                    .keep_flaky_tests(output.job, unit, &tests, now)?)
            });
        if let Err(error) = kept {
            failed.push(format!(
                "cannot read the flaky tests of job {} from {}: {error}",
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

fn named_in_file(path: &Path) -> std::io::Result<BTreeSet<String>> {
    match File::open(path) {
        Ok(file) => named_in(BufReader::new(file)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

fn named_in(output: impl BufRead) -> std::io::Result<BTreeSet<String>> {
    let mut named = BTreeSet::new();
    for line in output.split(b'\n') {
        if let Some(name) = line?.strip_prefix(FLAKY) {
            let name = String::from_utf8_lossy(name).trim().to_owned();
            if !name.is_empty() {
                named.insert(name);
            }
        }
    }
    Ok(named)
}

fn report(_: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let found = hand.tracker().flaky_tests()?;
    hand.show(&human(&found), &serde_json::to_value(&found)?)
}

fn human(found: &[FlakyTest]) -> String {
    if found.is_empty() {
        return String::from("no passing gate had to run a test twice");
    }
    let mut rows = vec![["TIMES", "LAST", "LAST JOB", "LAST UNIT", "TEST"].map(String::from)];
    rows.extend(found.iter().map(|flaky| {
        [
            flaky.times.to_string(),
            flaky.last_at.strftime("%Y-%m-%d %H:%M UTC").to_string(),
            flaky.last_job.to_string(),
            flaky
                .last_unit
                .map_or_else(|| String::from("-"), |unit| unit.to_string()),
            flaky.test.clone(),
        ]
    }));
    wf::table(&rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE_OUTPUT: &str = include_str!("../../../xtask/src/test_run/two_failed.txt");

    #[test]
    fn the_gates_own_words_for_a_flaky_test_are_read_and_no_other_line_is() -> std::io::Result<()> {
        assert_eq!(
            named_in(GATE_OUTPUT.as_bytes())?,
            BTreeSet::from([String::from("passes_alone")])
        );
        let mixed = b"\xff\n said flaky test: quoted\nflaky test: a\nflaky test: a\nflaky test: \nflaky test: b";
        assert_eq!(
            named_in(mixed.as_slice())?,
            BTreeSet::from(["a", "b"].map(String::from))
        );
        Ok(())
    }
}
