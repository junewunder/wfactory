use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use anyhow::{Context, bail};
use jiff::SignedDuration;
use serde::Deserialize;

use crate::code_words::code_words;
use crate::files;

const RECORDS: &str = "soak/faults";
const PROMISED_IN: &str = "docs/harness.md";
const PROMISES_HEADING: &str = "## What wf promises";
const NAMED_IN: &str = "PROMISES in xtask/src/ledger.rs";

pub struct Promise {
    name: &'static str,
    opening: &'static str,
}

pub const PROMISES: &[Promise] = &[
    Promise {
        name: "one-holder-at-a-time",
        opening: "A unit is worked only inside a claim, by one holder at a time",
    },
    Promise {
        name: "only-checked-work-lands",
        opening: "Only checked work lands, on the commit the checks ran on",
    },
    Promise {
        name: "no-dropped-commit-comes-back",
        opening: "A unit that holds a commit the default branch once had and no longer has does not land",
    },
    Promise {
        name: "an-undo-takes-out-one-unit",
        opening: "`tracker undo ID --note WHY` takes what one landed unit changed out of the branch",
    },
    Promise {
        name: "a-check-runs-once",
        opening: "A check runs once on the same files for a unit",
    },
    Promise {
        name: "three-exit-codes-say-a-check-could-not-run",
        opening: "A check that exits 75, 126 or 127 could not run, and that is no verdict",
    },
    Promise {
        name: "a-check-that-could-not-run-runs-again",
        opening: "A check that gives no verdict is run again on the same commit, in the same attempt",
    },
    Promise {
        name: "a-sessions-time-leaves-out-its-checks",
        opening: "A lane's session is stopped once it has worked for its `time_limit`",
    },
    Promise {
        name: "a-wait-for-a-build-folder-is-no-running-time",
        opening: "The time a job is blocked on the lock of a cargo build folder",
    },
    Promise {
        name: "a-run-keeps-its-stack-lander",
        opening: "`up --stack-lander`, on one machine only, has a run keep the stack lander",
    },
    Promise {
        name: "a-failed-stack-check-wakes-the-overseer",
        opening: "A check of the stack lander that fails on a group or on one pull request wakes",
    },
    Promise {
        name: "a-failing-keeper-is-started-less-and-less-often",
        opening: "A keeper that fails is started again after five seconds",
    },
    Promise {
        name: "a-keeper-with-no-open-run-starts-at-no-login",
        opening: "A keeper that closed its run, or finds none open when it starts, disables its own service",
    },
    Promise {
        name: "a-failing-keeper-is-shown-by-every-factory-on-its-machine",
        opening: "`status` shows each keeper on the machine that keeps failing",
    },
    Promise {
        name: "a-slow-service-manager-is-named-without-its-answer",
        opening: "`status` shows a service manager that answers too slowly",
    },
    Promise {
        name: "a-question-waits-for-a-person",
        opening: "A question waits for a person, however long that takes, unless the factory sets `Factory::questions_take_defaults_after`",
    },
    Promise {
        name: "a-unit-set-aside-finishes-once-its-pull-request-is-merged",
        opening: "A stuck or parked unit whose pull request someone merged finishes by itself",
    },
    Promise {
        name: "a-message-is-sent-until-it-is-taken",
        opening: "What needs the operator is handed to the factory's sender until the sender takes it",
    },
    Promise {
        name: "a-run-keeps-its-build",
        opening: "A run keeps its own copy of the factory",
    },
    Promise {
        name: "a-factory-keeps-its-build-current",
        opening: "A factory can keep the main checkout's build current by itself",
    },
    Promise {
        name: "a-crash-loses-nothing",
        opening: "A crash loses nothing",
    },
    Promise {
        name: "a-hold-starts-no-new-unit",
        opening: "`hold` keeps lanes from claiming a unit none has started",
    },
    Promise {
        name: "outside-its-hours-a-run-starts-no-new-unit",
        opening: "`up --hours 22:00-08:00` has the run's lanes start new units only between those",
    },
    Promise {
        name: "a-run-ends-once-out-of-work-when-told-to",
        opening: "`up --until-empty` has the run end as after `down` once it is out of work",
    },
    Promise {
        name: "a-run-can-end-once-what-is-in-flight-has-landed",
        opening: "`down --once-landed` ends the run by itself, without a grace period",
    },
    Promise {
        name: "an-attempt-keeps-the-text-it-began-with",
        opening: "An attempt has one title and body from its claim to its end",
    },
    Promise {
        name: "a-wait-for-a-unit-ends-however-it-ends",
        opening: "`tracker wait UNIT...` ends when one of the units",
    },
    Promise {
        name: "a-message-to-a-session-is-given-once",
        opening: "`tracker tell UNIT TEXT` reaches the session or review running on a unit",
    },
    Promise {
        name: "an-unlanded-attempt-keeps-its-cause",
        opening: "An attempt that ends without landing keeps a cause beside its note",
    },
    Promise {
        name: "jobs-wait-for-room",
        opening: "A command started as a job waits for the machine's memory and slots",
    },
    Promise {
        name: "only-named-accounts-are-read",
        opening: "Text on GitHub reaches a session only from the accounts `Gh::words_from` names",
    },
    Promise {
        name: "a-command-for-a-person-runs-once-and-its-words-are-not-kept",
        opening: "A command a session hands to a person runs at most once",
    },
    Promise {
        name: "every-change-is-logged",
        opening: "Every state change is logged by the one function that makes it",
    },
    Promise {
        name: "a-person-accepts-the-commands-of-a-clone",
        opening: "Plain `wf` runs and offers no command of a clone's `wf.toml` before a person has accepted it",
    },
    Promise {
        name: "a-cache-entry-never-changes",
        opening: "A cache entry is what one writer committed under a key",
    },
    Promise {
        name: "only-landed-remote-branches-go",
        opening: "A branch on the remote is deleted only where the factory asked for it",
    },
    Promise {
        name: "looking-at-every-factory-changes-none",
        opening: "`status --machine`, with no name after it, changes no file of any factory it shows",
    },
    Promise {
        name: "reading-makes-no-state",
        opening: "A command that answers from the state, such as `status`, `news` or `job list`, makes nothing",
    },
    Promise {
        name: "git-ignores-the-state-directory",
        opening: "Git ignores the state directory",
    },
    Promise {
        name: "a-named-backup-is-whole",
        opening: "A backup has its name only once it is whole",
    },
    Promise {
        name: "a-restored-factory-goes-on",
        opening: "A restored factory goes on from its backup",
    },
    Promise {
        name: "a-pinned-wf-runs-only-with-its-checksum",
        opening: "The `wf.sh` that `wf write-launcher` writes runs only a `wf` whose archive had the checksum",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Recovers {
    Alone,
    NeedsAPerson,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Test {
    file: String,
    function: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    fault: String,
    promises: Vec<String>,
    recovers: Recovers,
    why: String,
    not_shown: Option<String>,
    rig_fault: Option<String>,
    recovers_within: Option<SignedDuration>,
    #[serde(default)]
    never_paired_with: Vec<String>,
    #[serde(default)]
    tests: Vec<Test>,
}

type Records = BTreeMap<String, Record>;

pub fn check(root: &Path, promises: &[Promise]) -> anyhow::Result<()> {
    read(root, promises).map(drop)
}

pub fn text(root: &Path, promises: &[Promise]) -> anyhow::Result<String> {
    printed(promises, &read(root, promises)?)
}

fn read(root: &Path, promises: &[Promise]) -> anyhow::Result<Records> {
    let harness = std::fs::read_to_string(root.join(PROMISED_IN))
        .with_context(|| format!("cannot read {PROMISED_IN}"))?;
    let mut problems = unmatched_promises(&harness, promises);
    let sources = files::with_extension(root, "rs")?;
    let mut records = Records::new();
    for path in files::with_extension(root, "toml")? {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let Ok(name) = relative.strip_prefix(RECORDS) else {
            continue;
        };
        let shown = relative.display();
        let written =
            std::fs::read_to_string(&path).with_context(|| format!("cannot read {shown}"))?;
        let record: Record = match toml::from_str(&written) {
            Ok(record) => record,
            Err(error) => {
                problems.push(format!(
                    "{shown} is not a fault record: {error}Copy the fields of another record in {RECORDS}"
                ));
                continue;
            }
        };
        let mut wrong = incomplete(&record);
        wrong.extend(unknown_promises(&record, promises));
        for test in &record.tests {
            let source = root.join(&test.file);
            if !sources.contains(&source) {
                wrong.push(format!(
                    "names a test in {}, which is not a Rust file of this repo: name the file that holds `{}` now, from the root of the repo",
                    test.file, test.function
                ));
                continue;
            }
            let source = std::fs::read_to_string(&source)
                .with_context(|| format!("cannot read {}", test.file))?;
            wrong.extend(missing_test(test, &source));
        }
        problems.extend(wrong.iter().map(|wrong| format!("{shown} {wrong}")));
        records.insert(name.with_extension("").display().to_string(), record);
    }
    problems.extend(exclusions_of_no_fault(&records));
    if !problems.is_empty() {
        bail!(problems.join("\n"));
    }
    Ok(records)
}

fn unmatched_promises(harness: &str, promises: &[Promise]) -> Vec<String> {
    let bullets: Vec<&str> = harness
        .lines()
        .skip_while(|line| *line != PROMISES_HEADING)
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter_map(|line| line.strip_prefix("- "))
        .collect();
    let unnamed = bullets
        .iter()
        .filter(|bullet| {
            !promises
                .iter()
                .any(|promise| bullet.starts_with(promise.opening))
        })
        .map(|bullet| {
            let opening: String = bullet.chars().take(80).collect();
            format!(
                "{PROMISED_IN} promises \"{opening}\", which has no name for a fault record to use: add it to {NAMED_IN}, or correct the opening of the promise it rewords"
            )
        });
    let gone = promises
        .iter()
        .filter(|promise| {
            !bullets
                .iter()
                .any(|bullet| bullet.starts_with(promise.opening))
        })
        .map(|promise| {
            format!(
                "no promise under \"{PROMISES_HEADING}\" in {PROMISED_IN} opens with \"{}\": correct the opening of `{}` in {NAMED_IN}, or remove it if wf no longer promises it",
                promise.opening, promise.name
            )
        });
    unnamed.chain(gone).collect()
}

fn incomplete(record: &Record) -> Vec<String> {
    let mut wrong = Vec::new();
    for (field, value) in [
        ("fault", Some(&record.fault)),
        ("why", Some(&record.why)),
        ("not_shown", record.not_shown.as_ref()),
        ("rig_fault", record.rig_fault.as_ref()),
    ] {
        if value.is_some_and(|value| value.trim().is_empty()) {
            wrong.push(format!(
                "has an empty `{field}`: write it, or leave out an optional one"
            ));
        }
    }
    if let Some(bound) = record.recovers_within {
        if !bound.is_positive() {
            wrong.push(String::from(
                "has a `recovers_within` of no time: give a length such as \"5s\"",
            ));
        }
        if record.rig_fault.is_none() {
            wrong.push(String::from(
                "has a `recovers_within` and no `rig_fault`, so no soak would measure it: name the rig's fault, or leave the bound out",
            ));
        }
    }
    if !record.never_paired_with.is_empty() && record.rig_fault.is_none() {
        wrong.push(String::from(
            "has a `never_paired_with` and no `rig_fault`, so no soak would pair it: name the rig's fault, or leave the exclusions out",
        ));
    }
    if record.promises.is_empty() {
        wrong.push(String::from(
            "names no promise, so the ledger would never list it: add the promises the fault bears on to `promises`",
        ));
    }
    if record.tests.is_empty() && record.rig_fault.is_none() {
        wrong.push(String::from(
            "names nothing that shows the fault: add a [[tests]] entry with `file` and `function`, or the soak rig's name for it as `rig_fault`",
        ));
    }
    wrong
}

fn exclusions_of_no_fault(records: &Records) -> Vec<String> {
    let rig_faults: Vec<&str> = records
        .values()
        .filter_map(|record| record.rig_fault.as_deref())
        .collect();
    records
        .iter()
        .flat_map(|(name, record)| {
            record
                .never_paired_with
                .iter()
                .filter(|excluded| !rig_faults.contains(&excluded.as_str()))
                .map(move |excluded| (name, excluded))
        })
        .map(|(name, excluded)| {
            format!(
                "{RECORDS}/{name}.toml is never paired with `{excluded}`, which is the `rig_fault` of no record, so the exclusion keeps nothing apart: use one of {}",
                rig_faults.join(", ")
            )
        })
        .collect()
}

fn unknown_promises(record: &Record, promises: &[Promise]) -> Vec<String> {
    let known: Vec<&str> = promises.iter().map(|promise| promise.name).collect();
    record
        .promises
        .iter()
        .filter(|named| !known.contains(&named.as_str()))
        .map(|named| {
            format!(
                "names the promise `{named}`, which is not in {NAMED_IN}: use one of {}",
                known.join(", ")
            )
        })
        .collect()
}

fn missing_test(test: &Test, source: &str) -> Option<String> {
    let Test { file, function } = test;
    match test_functions(source)
        .into_iter()
        .find(|found| found.name == function)
    {
        None => Some(format!(
            "names the test `{function}`, and {file} has no #[test] function of that name: write the name it has now, or name another test that shows the fault"
        )),
        Some(TestFunction { ignored: true, .. }) => Some(format!(
            "names the test `{function}` in {file}, which is #[ignore], so the gate never runs it: name a test that runs"
        )),
        Some(_) => None,
    }
}

struct TestFunction<'a> {
    name: &'a str,
    ignored: bool,
}

fn test_functions(source: &str) -> Vec<TestFunction<'_>> {
    let mut found = Vec::new();
    let (mut is_test, mut ignored) = (false, false);
    let words = code_words(source);
    let mut rest = words.as_slice();
    while let Some((word, after)) = rest.split_first() {
        rest = after;
        match (*word, after) {
            ("#", ["[", attribute @ ..]) => {
                is_test |= attribute.starts_with(&["test", "]"]);
                ignored |= attribute.first() == Some(&"ignore");
                rest = after_brackets(attribute);
            }
            ("fn", [name, ..]) => {
                if is_test {
                    found.push(TestFunction { name, ignored });
                }
                (is_test, ignored) = (false, false);
            }
            ("pub", _) => {}
            _ => (is_test, ignored) = (false, false),
        }
    }
    found
}

fn after_brackets<'a, 'b>(inside: &'b [&'a str]) -> &'b [&'a str] {
    let mut open = 1usize;
    for (at, word) in inside.iter().enumerate() {
        match *word {
            "[" => open += 1,
            "]" => open -= 1,
            _ => {}
        }
        if open == 0 {
            return &inside[at + 1..];
        }
    }
    &[]
}

fn printed(promises: &[Promise], records: &Records) -> anyhow::Result<String> {
    let mut out = String::new();
    for promise in promises {
        writeln!(out, "{}: {}", promise.name, promise.opening)?;
        let mut exercised = false;
        for (name, record) in records {
            if !record.promises.iter().any(|named| named == promise.name) {
                continue;
            }
            exercised = true;
            let recovers = match record.recovers {
                Recovers::Alone => "wf recovers alone",
                Recovers::NeedsAPerson => "needs a person",
            };
            writeln!(out, "  {name}: {}", record.fault)?;
            writeln!(out, "    {recovers}: {}", record.why)?;
            for test in &record.tests {
                writeln!(out, "    test: {} {}", test.file, test.function)?;
            }
            if let Some(rig_fault) = &record.rig_fault {
                writeln!(out, "    rig fault: {rig_fault}")?;
            }
            if let Some(bound) = record.recovers_within {
                writeln!(out, "    recovers within: {bound:#}")?;
            }
            if !record.never_paired_with.is_empty() {
                let excluded = record.never_paired_with.join(", ");
                writeln!(out, "    never paired with: {excluded}")?;
            }
            if let Some(not_shown) = &record.not_shown {
                writeln!(out, "    not shown: {not_shown}")?;
            }
        }
        if !exercised {
            writeln!(out, "  never exercised")?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const MADE_UP: &[Promise] = &[
        Promise {
            name: "lamps-stay-lit",
            opening: "A lamp stays lit",
        },
        Promise {
            name: "doors-stay-shut",
            opening: "A door stays shut",
        },
        Promise {
            name: "bells-ring-once",
            opening: "A bell rings once",
        },
    ];

    const HARNESS: &str = "# Made up\n\n- Not a promise.\n\n## What wf promises\n\n- A lamp stays lit, day and night.\n- A door stays shut.\n- A bell rings once.\n\n## After\n\n- Not one either.\n";

    const TESTS: &str = "#[test]\nfn a_draught_leaves_the_lamp_lit() {}\n\n#[test]\n#[ignore = \"by hand\"]\nfn only_by_hand() {}\n\nfn helper() {}\n";

    const DRAUGHT: &str = r#"fault = "A draught blows through"
promises = ["lamps-stay-lit", "doors-stay-shut"]
recovers = "alone"
why = "The lamp is shielded."

[[tests]]
file = "tests/lamp.rs"
function = "a_draught_leaves_the_lamp_lit"
"#;

    const FLOOD: &str = r#"fault = "The cellar floods"
promises = ["lamps-stay-lit"]
recovers = "needs-a-person"
why = "Nothing pumps the water out."
not_shown = "A flood at night."
rig_fault = "flood"
"#;

    fn repo(records: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap();
        assert!(init.success());
        for made in ["docs", "tests", RECORDS] {
            std::fs::create_dir_all(root.join(made)).unwrap();
        }
        std::fs::write(root.join(PROMISED_IN), HARNESS).unwrap();
        std::fs::write(root.join("tests/lamp.rs"), TESTS).unwrap();
        for (name, record) in records {
            std::fs::write(root.join(RECORDS).join(name), record).unwrap();
        }
        dir
    }

    fn refused(record: &str) -> String {
        let repo = repo(&[("draught.toml", record)]);
        check(repo.path(), MADE_UP).unwrap_err().to_string()
    }

    #[test]
    fn each_fault_is_listed_under_every_promise_it_bears_on_and_a_promise_with_none_is_never_exercised()
     {
        let repo = repo(&[("flood.toml", FLOOD), ("draught.toml", DRAUGHT)]);
        assert_eq!(
            text(repo.path(), MADE_UP).unwrap(),
            "\
lamps-stay-lit: A lamp stays lit
  draught: A draught blows through
    wf recovers alone: The lamp is shielded.
    test: tests/lamp.rs a_draught_leaves_the_lamp_lit
  flood: The cellar floods
    needs a person: Nothing pumps the water out.
    rig fault: flood
    not shown: A flood at night.
doors-stay-shut: A door stays shut
  draught: A draught blows through
    wf recovers alone: The lamp is shielded.
    test: tests/lamp.rs a_draught_leaves_the_lamp_lit
bells-ring-once: A bell rings once
  never exercised
"
        );
    }

    #[test]
    fn a_record_of_a_renamed_test_in_a_file_that_is_there_is_refused() {
        let said = refused(&DRAUGHT.replace("a_draught_leaves", "a_breeze_leaves"));
        assert_eq!(
            said,
            "soak/faults/draught.toml names the test `a_breeze_leaves_the_lamp_lit`, and tests/lamp.rs has no #[test] function of that name: write the name it has now, or name another test that shows the fault"
        );
    }

    #[test]
    fn a_record_of_a_function_the_gate_does_not_run_as_a_test_is_refused() {
        let named = |function| refused(&DRAUGHT.replace("a_draught_leaves_the_lamp_lit", function));
        assert!(named("helper").contains("has no #[test] function of that name"));
        assert!(named("only_by_hand").contains("name a test that runs"));
    }

    #[test]
    fn a_record_of_a_file_that_is_not_there_is_refused() {
        let said = refused(&DRAUGHT.replace("tests/lamp.rs", "tests/lantern.rs"));
        assert!(
            said.contains("tests/lantern.rs, which is not a Rust file"),
            "{said}"
        );
    }

    #[test]
    fn a_record_of_an_unknown_promise_is_refused_with_the_names_there_are() {
        let said = refused(&DRAUGHT.replace("doors-stay-shut", "doors-stay-open"));
        assert_eq!(
            said,
            "soak/faults/draught.toml names the promise `doors-stay-open`, which is not in PROMISES in xtask/src/ledger.rs: use one of lamps-stay-lit, doors-stay-shut, bells-ring-once"
        );
    }

    #[test]
    fn a_record_that_shows_nothing_or_bears_on_nothing_is_refused() {
        let shows_nothing = refused(&FLOOD.replace("rig_fault = \"flood\"\n", ""));
        assert!(
            shows_nothing.contains("add a [[tests]] entry"),
            "{shows_nothing}"
        );
        let bears_on_nothing = refused(&FLOOD.replace("\"lamps-stay-lit\"", ""));
        assert!(
            bears_on_nothing.contains("names no promise"),
            "{bears_on_nothing}"
        );
        let empty = refused(&FLOOD.replace("Nothing pumps the water out.", ""));
        assert!(empty.contains("an empty `why`"), "{empty}");
        let misspelled = refused(&FLOOD.replace("not_shown", "unshown"));
        assert!(
            misspelled.contains("unknown field `unshown`"),
            "{misspelled}"
        );
    }

    #[test]
    fn a_bound_on_recovery_is_listed_and_refused_when_it_is_no_length_or_nothing_measures_it() {
        let bounded = |record: &str, bound| {
            record.replace("why = ", &format!("recovers_within = \"{bound}\"\nwhy = "))
        };
        let repo = repo(&[("flood.toml", &bounded(FLOOD, "90s"))]);
        let listed = text(repo.path(), MADE_UP).unwrap();
        assert!(listed.contains("    recovers within: 1m 30s\n"), "{listed}");
        assert!(refused(&bounded(FLOOD, "0s")).contains("give a length such as"));
        assert!(refused(&bounded(FLOOD, "soon")).contains("is not a fault record"));
        assert!(refused(&bounded(DRAUGHT, "5s")).contains("no soak would measure it"));
    }

    #[test]
    fn an_exclusion_is_listed_and_refused_when_it_or_its_record_names_no_fault_of_the_rig() {
        let never_with = |record: &str, excluded| {
            record.replace(
                "why = ",
                &format!("never_paired_with = [\"{excluded}\"]\nwhy = "),
            )
        };
        let frost = FLOOD.replace("\"flood\"", "\"frost\"");
        let repo = repo(&[
            ("flood.toml", &never_with(FLOOD, "frost")),
            ("frost.toml", &frost),
        ]);
        let listed = text(repo.path(), MADE_UP).unwrap();
        assert!(
            listed.contains("    never paired with: frost\n"),
            "{listed}"
        );
        let misspelled = refused(&never_with(FLOOD, "forst"));
        assert!(
            misspelled.contains("never paired with `forst`")
                && misspelled.contains("use one of flood"),
            "{misspelled}"
        );
        assert!(refused(&never_with(DRAUGHT, "flood")).contains("no soak would pair it"));
    }

    #[test]
    fn every_wrong_record_is_reported_at_once() {
        let repo = repo(&[
            ("draught.toml", &DRAUGHT.replace("lamp.rs", "lantern.rs")),
            ("flood.toml", "fault = 3"),
        ]);
        let said = check(repo.path(), MADE_UP).unwrap_err().to_string();
        assert!(
            said.contains("draught.toml names")
                && said.contains("flood.toml is not a fault record"),
            "{said}"
        );
    }

    #[test]
    fn a_promise_the_docs_reword_or_add_must_be_named_again() {
        assert!(unmatched_promises(HARNESS, MADE_UP).is_empty());
        let said = unmatched_promises(
            &HARNESS.replace("A door stays shut", "A gate stays shut"),
            MADE_UP,
        );
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(
            said[0].contains("promises \"A gate stays shut.\""),
            "{said:?}"
        );
        assert!(
            said[1].contains("correct the opening of `doors-stay-shut`"),
            "{said:?}"
        );
    }

    #[test]
    fn a_test_named_only_in_a_string_or_a_comment_is_no_test() {
        let source = "// #[test] fn noted() {}\nconst S: &str = \"#[test] fn quoted() {}\";\n#[test]\n#[allow(clippy::panic, reason = \"[\")]\npub fn real() {}\nfn after() {}";
        let names: Vec<&str> = test_functions(source)
            .iter()
            .map(|test| test.name)
            .collect();
        assert_eq!(names, ["real"]);
    }
}
