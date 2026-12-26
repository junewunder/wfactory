use std::io::{BufRead, BufReader, BufWriter, Seek, Write};
use std::path::Path;

use failures::{Failure, Verdict, WhatFailed};

use crate::Error;
use crate::check::{Judged, OUTPUT_TAIL_BYTES, output_tail};
use crate::unsteady::{self, UnsteadyTest};

const ANSWER_BYTES: usize = OUTPUT_TAIL_BYTES as usize;
const TAIL_KEEPS_BYTES: usize = 1000;
const HEADLINE_BYTES: usize = 200;
const NAME_BYTES: usize = 200;
const NOT_FINISHED_BYTES: usize = 600;
const LINES_OF_A_PASS: usize = 5;
const TAIL_OF_A_PASS_BYTES: usize = 400;
const LINE_OF_A_PASS_BYTES: [usize; 4] = [300, 200, 120, 79];
const _: () = assert!(
    LINES_OF_A_PASS * (LINE_OF_A_PASS_BYTES[3] + 1) <= TAIL_OF_A_PASS_BYTES,
    "the last lines of a pass must fit once each is cut to the shortest length: lower the last of LINE_OF_A_PASS_BYTES"
);
const CUT_SHORT: char = '…';
const FAILURES_BYTES: usize = ANSWER_BYTES - TAIL_KEEPS_BYTES - HEADLINE_BYTES - NOT_FINISHED_BYTES;

#[derive(Debug, Clone, Copy)]
struct Shown {
    message_lines: usize,
    line_bytes: usize,
}

const MOST_SHOWN: Shown = Shown {
    message_lines: failures::MESSAGE_LINES,
    line_bytes: 400,
};

const LESS_SHOWN: [Shown; 3] = [
    Shown {
        message_lines: 6,
        line_bytes: 300,
    },
    Shown {
        message_lines: 3,
        line_bytes: 200,
    },
    Shown {
        message_lines: 1,
        line_bytes: 160,
    },
];

pub(crate) fn what_failed(judged: &Judged, output: &Path) -> Result<Option<WhatFailed>, Error> {
    if !matches!(judged, Judged::Fail { .. }) {
        return Ok(None);
    }
    read_from(output)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadForASession {
    what_failed: WhatFailed,
    verdict: Option<Verdict>,
}

pub(crate) fn shown_to_a_session(
    passed: bool,
    output: &Path,
) -> Result<Option<Box<ReadForASession>>, Error> {
    let (what_failed, verdict) = read_with(output, |output| {
        failures::read_with_verdict(output).map(Some)
    })?
    .unwrap_or_default();
    let mut what_failed = what_failed.unwrap_or_default();
    let a_passing_test_may_have_panicked = passed && what_failed.tests_ran.is_some();
    if what_failed.failures.is_empty() && !a_passing_test_may_have_panicked {
        what_failed
            .failures
            .extend(read_with(output, failures::first_panic)?);
    }
    let read = ReadForASession {
        what_failed,
        verdict,
    };
    Ok((read != ReadForASession::default()).then(|| Box::new(read)))
}

fn read_from(output: &Path) -> Result<Option<WhatFailed>, Error> {
    read_with(output, failures::read)
}

fn read_with<T>(
    output: &Path,
    reads: impl FnOnce(BufReader<std::fs::File>) -> std::io::Result<Option<T>>,
) -> Result<Option<T>, Error> {
    match std::fs::File::open(output).and_then(|file| reads(BufReader::new(file))) {
        Ok(read) => Ok(read),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::Io {
            what: "read",
            path: output.to_path_buf(),
            source,
        }),
    }
}

pub fn names_of_failures(
    output: &Path,
    listed: &[String],
    why: &str,
) -> Result<Vec<String>, Error> {
    let io = |source| Error::Io {
        what: "read",
        path: output.to_path_buf(),
        source,
    };
    let mut file = match std::fs::File::open(output) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(vec![why.to_owned()]);
        }
        Err(error) => return Err(io(error)),
    };
    let read = failures::read(std::io::BufReader::new(&file))
        .map_err(io)?
        .unwrap_or_default();
    let names: Vec<String> = read.failures.iter().map(|one| one.name.clone()).collect();
    let not_read: Vec<String> = listed
        .iter()
        .filter(|listed| {
            !names.iter().any(|name| {
                listed
                    .strip_suffix(name.as_str())
                    .is_some_and(|file| file.is_empty() || file.ends_with(": "))
            })
        })
        .cloned()
        .collect();
    let mut names: Vec<String> = read
        .failures
        .iter()
        .map(Failure::name_with_its_package)
        .collect();
    names.extend(not_read);
    if names.is_empty() {
        names = read.started_and_not_finished;
    }
    if names.is_empty() {
        file.rewind().map_err(io)?;
        let error = failures::first_error(std::io::BufReader::new(&file)).map_err(io)?;
        names.push(error.unwrap_or_else(|| why.to_owned()));
    }
    let mut seen = std::collections::BTreeSet::new();
    Ok(names
        .iter()
        .map(|name| start_of(name, NAME_BYTES))
        .filter(|name| seen.insert(name.clone()))
        .collect())
}

pub(crate) fn failures_shown(
    judged: &Judged,
    output: &Path,
    unsteady: &[UnsteadyTest],
) -> Result<Option<Box<str>>, Error> {
    let shown = what_failed(judged, output)?
        .as_ref()
        .and_then(|read| in_short(read, unsteady));
    Ok(shown.map(String::into_boxed_str))
}

pub fn output_of_a_failure(output: &Path) -> Result<String, Error> {
    let shown = read_from(output)?
        .as_ref()
        .and_then(|read| in_short(read, &[]));
    Ok(shown_then_tail(shown.as_deref(), &output_tail(output)?))
}

pub fn output_of_a_failure_with_each_line(
    output: &Path,
    rewritten: impl Fn(&str) -> String,
) -> Result<String, Error> {
    let io = |source| Error::Io {
        what: "rewrite the lines of",
        path: output.to_path_buf(),
        source,
    };
    let printed = match std::fs::File::open(output) {
        Ok(printed) => printed,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(io(error)),
    };
    let copy = tempfile::NamedTempFile::new().map_err(io)?;
    let mut lines = BufWriter::new(copy.as_file());
    for raw in BufReader::new(printed).split(b'\n') {
        let states: Vec<String> = failures::lines_in(&raw.map_err(io)?)
            .iter()
            .map(|state| rewritten(state))
            .collect();
        writeln!(lines, "{}", states.join("\r")).map_err(io)?;
    }
    lines.flush().map_err(io)?;
    output_of_a_failure(copy.path())
}

pub(crate) fn shown_though_it_passed(read: Option<&ReadForASession>) -> Option<String> {
    let ReadForASession {
        what_failed,
        verdict,
    } = read?;
    let named = Some(count_of(&what_failed.failures)).filter(|named| *named > 0);
    let failures = match verdict {
        Some(Verdict::Failed { failures }) => failures.or(named),
        Some(Verdict::TestsPassed | Verdict::Built) | None => Some(named?),
    };
    let shown = failures.map_or_else(
        || String::from("a failure"),
        |failures| counted(failures, what_failed),
    );
    Some(format!(
        "Its output shows {shown}, though it ended with code 0."
    ))
}

pub(crate) fn last_lines_of_a_pass(output_tail: &str) -> String {
    let mut lines: Vec<&str> = output_tail
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .take(LINES_OF_A_PASS)
        .collect();
    lines.reverse();
    let mut said = String::new();
    for line_bytes in LINE_OF_A_PASS_BYTES {
        said = lines
            .iter()
            .map(|line| format!("{}\n", cut_to_its_end(line, line_bytes)))
            .collect();
        if said.len() <= TAIL_OF_A_PASS_BYTES {
            break;
        }
    }
    said
}

pub(crate) fn failures_then_tail(
    read: Option<&ReadForASession>,
    unsteady: &[UnsteadyTest],
    output_tail: &str,
) -> String {
    let shown = read.and_then(|read| in_short(&read.what_failed, unsteady));
    shown_then_tail(shown.as_deref(), output_tail)
}

pub(crate) fn shown_then_tail(shown: Option<&str>, output_tail: &str) -> String {
    let Some(shown) = shown else {
        return output_tail.to_owned();
    };
    let mut said = format!("{shown}The output ends:\n");
    let left = ANSWER_BYTES.saturating_sub(said.len());
    if output_tail.len() <= left {
        said.push_str(output_tail);
    } else {
        said.push_str(&cut_to_its_end(output_tail, left));
    }
    said
}

pub(crate) fn words_of_the_failure(read: Option<&ReadForASession>, output_tail: &str) -> String {
    let failures = read.map_or(&[][..], |read| &read.what_failed.failures);
    if failures.is_empty() {
        return output_tail.to_owned();
    }
    failures
        .iter()
        .flat_map(|failure| {
            let at = failure.at.iter().map(|place| place.file.as_str());
            std::iter::once(failure.name.as_str())
                .chain(at)
                .chain(failure.message.iter().map(String::as_str))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn failures_so_far(output: &Path) -> Result<Option<String>, Error> {
    let failed = read_from(output)?.map(|read| WhatFailed {
        started_and_not_finished: Vec::new(),
        ..read
    });
    Ok(failed.and_then(|failed| in_short(&failed, &[])))
}

pub(crate) fn failures_in_short(read: Option<&ReadForASession>) -> Option<String> {
    read.and_then(|read| in_short(&read.what_failed, &[]))
}

pub(crate) fn in_short(read: &WhatFailed, unsteady: &[UnsteadyTest]) -> Option<String> {
    let note = unsteady::note(unsteady).unwrap_or_default();
    let mut said = String::new();
    if !read.failures.is_empty() {
        said.push_str(&headline(read));
        said.push_str(&as_many_as_fit(
            &read.failures,
            FAILURES_BYTES.saturating_sub(note.len()),
        ));
    }
    if !read.started_and_not_finished.is_empty() {
        said.push_str(&not_finished(&read.started_and_not_finished));
    }
    (!said.is_empty()).then(|| said + &note)
}

fn headline(read: &WhatFailed) -> String {
    format!(
        "The output shows {}:\n",
        counted(count_of(&read.failures), read)
    )
}

fn count_of(failures: &[Failure]) -> u64 {
    u64::try_from(failures.len()).unwrap_or(u64::MAX)
}

fn counted(failures: u64, read: &WhatFailed) -> String {
    let failures = match failures {
        1 => String::from("1 failure"),
        several => format!("{several} failures"),
    };
    let ran = read.tests_ran.map_or_else(String::new, |ran| {
        let skipped = match read.tests_skipped {
            0 => String::new(),
            skipped => format!(" and {skipped} skipped"),
        };
        format!(" (the test results in it count {ran} run{skipped})")
    });
    format!("{failures}{ran}")
}

fn as_many_as_fit(failures: &[Failure], bytes: usize) -> String {
    let mut shown = MOST_SHOWN;
    for less in LESS_SHOWN {
        let all: String = failures.iter().map(|one| in_words(one, shown)).collect();
        if all.len() <= bytes {
            return all;
        }
        shown = less;
    }
    let mut said = String::new();
    for (before, failure) in failures.iter().enumerate() {
        let failure = in_words(failure, shown);
        if said.len() + failure.len() > bytes {
            let left_out = failures.len() - before;
            said.push_str(&format!(
                "{left_out} more left out here: read them in the full output.\n"
            ));
            break;
        }
        said.push_str(&failure);
    }
    said
}

fn in_words(failure: &Failure, shown: Shown) -> String {
    let at = failure.at.as_ref().map_or_else(String::new, |at| {
        format!(" at {}:{}", start_of(&at.file, shown.line_bytes), at.line)
    });
    let package = failure
        .package
        .as_ref()
        .map_or_else(String::new, |package| {
            format!(" in {}", start_of(package, shown.line_bytes))
        });
    let name = start_of(&failure.name, shown.line_bytes);
    let mut said = format!("- {name}{package}{at}\n");
    for line in failure.message.iter().take(shown.message_lines) {
        said.push_str(&format!("    {}\n", start_of(line, shown.line_bytes)));
    }
    said
}

fn not_finished(tests: &[String]) -> String {
    let mut said = String::from("Started and not finished: ");
    for (before, test) in tests.iter().enumerate() {
        let test = start_of(test, 160);
        if said.len() + test.len() > NOT_FINISHED_BYTES - 40 {
            said.push_str(&format!(" and {} more", tests.len() - before));
            break;
        }
        if before > 0 {
            said.push_str(", ");
        }
        said.push_str(&test);
    }
    said.push_str(".\n");
    said
}

pub(crate) fn start_of(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let kept = text.floor_char_boundary(bytes.saturating_sub(CUT_SHORT.len_utf8()));
    format!("{}{CUT_SHORT}", &text[..kept])
}

fn cut_to_its_end(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let kept = bytes.saturating_sub(CUT_SHORT.len_utf8());
    let from = text.ceil_char_boundary(text.len().saturating_sub(kept));
    format!("{CUT_SHORT}{}", &text[from..])
}

#[cfg(test)]
mod tests {
    use failures::{Failure, Place, WhatFailed};
    use jiff::Timestamp;

    use super::{
        ANSWER_BYTES, CUT_SHORT, ReadForASession, TAIL_KEEPS_BYTES, TAIL_OF_A_PASS_BYTES,
        failures_then_tail, last_lines_of_a_pass, names_of_failures,
    };
    use crate::unsteady::{HowOften, NOTE_BYTES, UnsteadyTest, note};

    fn for_a_session(what_failed: &WhatFailed) -> ReadForASession {
        ReadForASession {
            what_failed: what_failed.clone(),
            verdict: None,
        }
    }

    fn unsteady(name: String, binary: Option<String>) -> UnsteadyTest {
        let seen = Some(HowOften {
            times: u32::MAX,
            last_at: Timestamp::MAX,
        });
        UnsteadyTest {
            name,
            binary_if_several_of_that_name_failed: binary,
            failed_where_the_check_passed: seen,
            run_twice_by_passing_gates: seen,
        }
    }

    fn failure(name: &str, message: Vec<String>) -> Failure {
        Failure {
            name: name.to_owned(),
            package: None,
            at: Some(Place {
                file: String::from("src/a.rs"),
                line: 3,
            }),
            message,
        }
    }

    #[test]
    fn an_output_no_failure_was_read_from_is_answered_with_its_whole_tail() {
        let tail = "x".repeat(ANSWER_BYTES);
        let nothing_failed = WhatFailed {
            tests_ran: Some(4),
            ..WhatFailed::default()
        };
        assert_eq!(failures_then_tail(None, &[], &tail), tail);
        assert_eq!(
            failures_then_tail(Some(&for_a_session(&nothing_failed)), &[], &tail),
            tail
        );
    }

    #[test]
    fn a_pass_keeps_its_last_five_lines_and_only_the_end_of_a_long_one() {
        assert_eq!(
            last_lines_of_a_pass("1\n2\n3\n\n4\n5\n6\n\n"),
            "2\n3\n4\n5\n6\n"
        );
        assert_eq!(last_lines_of_a_pass(""), "");
        let long = format!("{}END", "é".repeat(5_000));
        let said = last_lines_of_a_pass(&format!("a\nb\n{long}\nc\nd\n"));
        assert!(said.starts_with(&format!("a\nb\n{CUT_SHORT}é")), "{said}");
        assert!(said.ends_with("éEND\nc\nd\n"), "{said}");
        assert!(said.len() <= TAIL_OF_A_PASS_BYTES, "{}", said.len());
        let all_long = last_lines_of_a_pass(&format!("{long}\n").repeat(7));
        assert_eq!(all_long.lines().count(), 5);
        assert!(all_long.len() <= TAIL_OF_A_PASS_BYTES, "{}", all_long.len());
    }

    #[test]
    fn a_failure_is_named_by_its_tests_or_else_the_first_error_or_else_how_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        assert_eq!(
            names_of_failures(&output, &[], "exit 1").unwrap(),
            ["exit 1"]
        );
        for (printed, named) in [
            (
                "test a::b ... FAILED\ntest c ... FAILED\n\nfailures:\n    a::b\n    c\n\ntest result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out\n",
                &["a::b", "c"][..],
            ),
            (
                "fine\n\u{1b}[31merror\u{1b}[0m: no such lint\nerror: later\n",
                &["error: no such lint"],
            ),
            ("all quiet\n", &["exit 1"]),
        ] {
            std::fs::write(&output, printed).unwrap();
            assert_eq!(names_of_failures(&output, &[], "exit 1").unwrap(), named);
        }
    }

    #[test]
    fn what_the_check_lists_is_named_beside_the_tests_read_and_before_a_line_a_test_printed() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        let refused = String::from("a/tests/a.rs: starts too many services");
        let named = |printed: &str, listed: &[String]| {
            std::fs::write(&output, printed).unwrap();
            names_of_failures(&output, listed, "exit 1").unwrap()
        };
        let passes = "test fine ... ok\nerror: printed by a test that passed\n";
        assert_eq!(
            named(passes, std::slice::from_ref(&refused)),
            [refused.as_str()]
        );
        assert_eq!(
            named(
                "test m::b ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n",
                &[String::from("b/tests/b.rs: m::b"), refused.clone()]
            ),
            ["m::b", refused.as_str()]
        );
    }

    #[test]
    fn a_failure_is_said_before_the_tail_with_its_place_and_message() {
        let read = WhatFailed {
            failures: vec![failure(
                "t",
                vec![String::from("why"), String::from("  left: 1")],
            )],
            started_and_not_finished: vec![String::from("slow"), String::from("stuck")],
            tests_ran: Some(4),
            tests_skipped: 2,
        };
        assert_eq!(
            failures_then_tail(Some(&for_a_session(&read)), &[], "the end\n"),
            "The output shows 1 failure (the test results in it count 4 run and 2 skipped):\n- t at src/a.rs:3\n    why\n      left: 1\nStarted and not finished: slow, stuck.\nThe output ends:\nthe end\n"
        );
        let only_stopped = WhatFailed {
            failures: Vec::new(),
            ..read
        };
        assert_eq!(
            failures_then_tail(Some(&for_a_session(&only_stopped)), &[], "the end\n"),
            "Started and not finished: slow, stuck.\nThe output ends:\nthe end\n"
        );
    }

    #[test]
    fn a_failure_of_a_package_is_said_and_named_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        let of = |package: &str| {
            format!(
                "{package}:tsc: cache miss, executing 0f\n{package}:tsc: src/a.ts(3,1): error TS1005: no\n"
            )
        };
        std::fs::write(&output, of("@w/a") + &of("@w/b")).unwrap();
        assert_eq!(
            names_of_failures(&output, &[], "exit 1").unwrap(),
            ["@w/a: error TS1005: no", "@w/b: error TS1005: no"]
        );
        let said = super::output_of_a_failure(&output).unwrap();
        assert!(
            said.contains("- error TS1005: no in @w/b at src/a.ts:3\n"),
            "{said}"
        );
    }

    #[test]
    fn however_much_failed_the_answer_keeps_its_size_and_a_tail_and_counts_what_it_leaves_out() {
        let long = || "ü".repeat(300);
        let filled_by_one: Vec<_> = (0..40).map(|_| unsteady(long(), Some(long()))).collect();
        let filled_by_several: Vec<_> = (0..40)
            .map(|number| unsteady(format!("{number:0>60}"), None))
            .collect();
        for noted in [&filled_by_one, &filled_by_several] {
            let bytes = note(noted).unwrap().len();
            assert!((NOTE_BYTES - 250..=NOTE_BYTES).contains(&bytes), "{bytes}");
        }
        for noted in [&Vec::new(), &filled_by_one, &filled_by_several] {
            keeps_its_size_and_a_tail_and_counts_what_it_leaves_out(noted);
        }
    }

    fn keeps_its_size_and_a_tail_and_counts_what_it_leaves_out(noted: &[UnsteadyTest]) {
        let note = note(noted).unwrap_or_default();
        let tail = "é".repeat(ANSWER_BYTES / 2);
        for (count, name_length, lines, line_length) in [
            (1, 10, 12, 400),
            (3, 80, 12, 400),
            (40, 30, 1, 20),
            (500, 80, 12, 100),
            (90, 2000, 12, 400),
        ] {
            let failures: Vec<Failure> = (0..count)
                .map(|number| {
                    let name = format!("{number}-{}", "ü".repeat(name_length));
                    failure(&name, vec!["ß".repeat(line_length); lines])
                })
                .collect();
            let read = WhatFailed {
                started_and_not_finished: failures.iter().map(|one| one.name.clone()).collect(),
                failures,
                tests_ran: Some(u64::MAX),
                tests_skipped: u64::MAX,
            };
            let said = failures_then_tail(Some(&for_a_session(&read)), noted, &tail);
            assert!(said.len() <= ANSWER_BYTES, "{count}: {}", said.len());
            let (before, end) = said.split_once("The output ends:\n").unwrap();
            let kept = end.strip_prefix(CUT_SHORT).unwrap();
            assert!(tail.ends_with(kept), "{count}: {end}");
            assert!(end.len() + 1 >= TAIL_KEEPS_BYTES, "{count}: {}", end.len());
            let before = before.strip_suffix(&note).unwrap();
            let shown = before.lines().filter(|line| line.starts_with("- ")).count();
            assert!(shown > 0, "{said}");
            let left_out = before
                .lines()
                .find_map(|line| line.split_once(" more left out here"))
                .map_or(0, |(left_out, _)| left_out.parse().unwrap());
            assert_eq!(shown + left_out, count, "{said}");
            assert!(before.contains(" more.\n") || count < 5, "{said}");
        }
    }
}
