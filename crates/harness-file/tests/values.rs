use std::collections::BTreeMap;

use harness_file::{Check, Command, Glob, HarnessFile, Job, Mistakes, Ready, Remedy, Runs, ToldBy};
use jiff::SignedDuration;

#[test]
fn checks_and_jobs_are_read_in_the_order_of_the_file() -> Result<(), Mistakes> {
    let text = "\
format = 1

[check.\"test:unit\"]
command = [\"npm\", \"run\", \"test:unit\"]
time = \"1h 30m\"
memory = \"512M\"
slots = [\"heavy\", \"gpu-0\"]

[check.\"test:unit\".env]
CI = \"1\"

[job.build]
command = \"make | tee log\"
time = \"90s\"

[check.build]
command = [\"make\"]
time = \"10m\"
";
    let plain = |command, time_limit| Runs {
        command,
        time_limit,
        memory_max: None,
        slots: Vec::new(),
        env: BTreeMap::new(),
    };
    let words = |words: &[&str]| Command::Words(words.iter().map(ToString::to_string).collect());
    let check = |name: &str, runs| Check {
        name: name.to_owned(),
        runs,
        only_for: Vec::new(),
        not_for: Vec::new(),
        ready: None,
    };
    let expected = HarnessFile {
        checks: vec![
            check(
                "test:unit",
                Runs {
                    memory_max: Some(512 << 20),
                    slots: vec!["heavy".to_owned(), "gpu-0".to_owned()],
                    env: BTreeMap::from([("CI".to_owned(), "1".to_owned())]),
                    ..plain(
                        words(&["npm", "run", "test:unit"]),
                        SignedDuration::from_mins(90),
                    )
                },
            ),
            check(
                "build",
                plain(words(&["make"]), SignedDuration::from_mins(10)),
            ),
        ],
        globs: Vec::new(),
        jobs: vec![Job {
            name: "build".to_owned(),
            runs: plain(
                Command::Shell("make | tee log".to_owned()),
                SignedDuration::from_secs(90),
            ),
        }],
    };
    assert_eq!(HarnessFile::parse(text)?, expected);
    assert_eq!(HarnessFile::parse(&text.replace('\n', "\r\n"))?, expected);
    Ok(())
}

#[test]
fn a_command_in_one_text_is_run_by_a_shell_and_a_list_as_it_stands() {
    let list = Command::Words(vec!["make".to_owned(), "a b".to_owned()]);
    assert_eq!(list.words(), ["make", "a b"]);
    let text = Command::Shell("make | tee log".to_owned());
    assert_eq!(text.words(), ["sh", "-c", "make | tee log"]);
}

#[test]
fn a_file_with_only_its_format_holds_nothing() -> Result<(), Mistakes> {
    assert_eq!(HarnessFile::parse("format = 1\n")?, HarnessFile::default());
    Ok(())
}

const WITH_READY: &str = "\
format = 1

[ready]
lock = \"package-lock.json\"
installed = \"node_modules/.package-lock.json\"
remedy = \"install\"

[check.types]
command = \"tsc\"
time = \"1m\"
for = [
  \"web/**\",
  \"*.json\",
]
not_for = [\"**/*.md\"]

[check.links]
command = \"links\"
time = \"1m\"
ready = false

[check.lint]
command = \"lint\"
time = \"1m\"
ready = { command = [\"test\", \"-d\", \"vendor\"] }

[check.unit]
command = \"unit\"
time = \"1m\"

[check.unit.ready]
command = \"make -q deps\"
remedy = [\"make\", \"deps\"]

[job.install]
command = \"npm ci\"
time = \"5m\"
";

#[test]
fn a_check_says_which_paths_call_for_it_and_each_glob_keeps_its_line() -> Result<(), Mistakes> {
    let read = HarnessFile::parse(WITH_READY)?;
    let types = &read.checks[0];
    assert_eq!(types.only_for, ["web/**", "*.json"]);
    assert_eq!(types.not_for, ["**/*.md"]);
    let glob = |pattern: &str, key: &str, line| Glob {
        pattern: pattern.to_owned(),
        key: format!("check.types.{key}"),
        line,
    };
    assert_eq!(
        read.globs,
        [
            glob("web/**", "for", 12),
            glob("*.json", "for", 13),
            glob("**/*.md", "not_for", 15),
        ]
    );
    Ok(())
}

#[test]
fn every_check_waits_for_what_is_installed_unless_it_says_otherwise() -> Result<(), Mistakes> {
    let read = HarnessFile::parse(WITH_READY)?;
    let ready: Vec<_> = read.checks.into_iter().map(|check| check.ready).collect();
    let install = || Remedy::Job("install".to_owned());
    let words = |words: &[&str]| Command::Words(words.iter().map(ToString::to_string).collect());
    assert_eq!(
        ready,
        [
            Some(Ready {
                told_by: ToldBy::SameAsLocked {
                    lock: "package-lock.json".to_owned(),
                    installed: "node_modules/.package-lock.json".to_owned(),
                },
                remedy: install(),
            }),
            None,
            Some(Ready {
                told_by: ToldBy::Command(words(&["test", "-d", "vendor"])),
                remedy: install(),
            }),
            Some(Ready {
                told_by: ToldBy::Command(Command::Shell("make -q deps".to_owned())),
                remedy: Remedy::Command(words(&["make", "deps"])),
            }),
        ]
    );
    Ok(())
}
