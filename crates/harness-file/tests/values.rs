use std::collections::BTreeMap;

use harness_file::{Check, Command, HarnessFile, Job, Mistakes, Runs, Targets};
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

[setup]
declined = [\"make docs\", \"npm run lint in web\"]
";
    let plain = |command, time_limit| Runs {
        command,
        time_limit,
        memory_max: None,
        slots: Vec::new(),
        env: BTreeMap::new(),
        targets: None,
    };
    let words = |words: &[&str]| Command::Words(words.iter().map(ToString::to_string).collect());
    let expected = (
        vec![
            Check {
                name: "test:unit".to_owned(),
                line: 3,
                runs: Runs {
                    memory_max: Some(512 << 20),
                    slots: vec!["heavy".to_owned(), "gpu-0".to_owned()],
                    env: BTreeMap::from([("CI".to_owned(), "1".to_owned())]),
                    ..plain(
                        words(&["npm", "run", "test:unit"]),
                        SignedDuration::from_mins(90),
                    )
                },
            },
            Check {
                name: "build".to_owned(),
                line: 16,
                runs: plain(words(&["make"]), SignedDuration::from_mins(10)),
            },
        ],
        vec![Job {
            name: "build".to_owned(),
            runs: plain(
                Command::Shell("make | tee log".to_owned()),
                SignedDuration::from_secs(90),
            ),
        }],
        vec!["make docs".to_owned(), "npm run lint in web".to_owned()],
    );
    for text in [text.to_owned(), text.replace('\n', "\r\n")] {
        let read = HarnessFile::parse(&text)?;
        assert_eq!((read.checks, read.jobs, read.declined), expected);
    }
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
    let read = HarnessFile::parse("format = 1\n")?;
    assert!(read.checks.is_empty() && read.jobs.is_empty());
    assert!(read.tools.is_empty() && read.tool_mistakes.is_empty());
    assert_eq!(read.tool_folder, None);
    Ok(())
}

#[test]
fn the_targets_of_a_command_are_a_glob_or_what_another_command_prints() -> Result<(), Mistakes> {
    let targets_of = |targets: &str, word: &str| {
        let text = format!(
            "format = 1\n[check.unit]\ncommand = [\"make\", \"{word}\"]\ntime = \"1m\"\n{targets}\n"
        );
        HarnessFile::parse(&text).map(|read| read.checks[0].runs.targets.clone())
    };
    let words = |words: &[&str]| words.iter().map(ToString::to_string).collect();
    let printed = |command| Some(Targets::PrintedBy(command));
    for word in [
        "{target}",
        "--filter={target}",
        "./{target}/...",
        "{target}/**/*.test",
    ] {
        assert_eq!(
            targets_of("targets = \"packages/*\"", word)?,
            Some(Targets::Matching("packages/*".to_owned()))
        );
    }
    assert_eq!(
        targets_of("targets = { command = [\"ls\", \"apps\"] }", "{target}")?,
        printed(Command::Words(words(&["ls", "apps"])))
    );
    assert_eq!(
        targets_of("[check.unit.targets]\ncommand = \"ls | sort\"", "{target}")?,
        printed(Command::Shell("ls | sort".to_owned()))
    );
    assert_eq!(targets_of("", "test")?, None);
    Ok(())
}
