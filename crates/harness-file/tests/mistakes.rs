use harness_file::{HarnessFile, Mistakes};

const GOOD: &str = "\
format = 1

[ready]
lock = \"a.lock\"
installed = \"b/a.lock\"
remedy = \"build\"

[check.lint]
command = [\"make\", \"lint\"]
time = \"10m\"
slots = [\"heavy\"]
for = [\"src/**\"]
ready = { command = \"make -q\", remedy = [\"make\"] }

[job.build]
command = \"make | tee log\"
time = \"1h 30m\"
memory = \"2G\"
env = { CI = \"1\" }

[job.unit]
command = [\"make\", \"{target}\"]
time = \"5m\"
targets = { command = [\"ls\", \"packages\"] }
";

fn told(text: &str) -> Vec<String> {
    match HarnessFile::parse(text) {
        Ok(_) => Vec::new(),
        Err(Mistakes(mistakes)) => mistakes.iter().map(ToString::to_string).collect(),
    }
}

fn check(lines: &str) -> String {
    format!("format = 1\n[check.lint]\n{lines}\n")
}

fn assert_told(text: &str, expected: &[&str]) {
    let told = told(text);
    let is_as_expected = told.len() == expected.len()
        && told
            .iter()
            .zip(expected)
            .all(|(told, starts)| told.starts_with(starts));
    assert!(is_as_expected, "{text}\ngave {told:#?}, not {expected:#?}");
}

#[test]
fn every_mistake_is_told_at_once_with_its_line_its_key_and_the_fix() {
    let text = "\
format = 1

[check.lint]
command = \"make lint\"
time = 10

[check.Lint]
command = \"make lint\"
time = \"5m\"
retries = 3
";
    assert_eq!(
        told(text),
        [
            "wf.toml:5: check.lint.time: 10 has no unit; write a number with its unit, such as time = \"90s\", \"10m\" or \"1h 30m\"",
            "wf.toml:7: check.Lint: only upper and lower case tell this name from check.lint on line 3; rename one of the two",
            "wf.toml:10: check.Lint.retries: there is no such key; the keys here are command, time, memory, slots, env, targets, for, not_for, ready",
        ]
    );
}

#[test]
fn a_misspelt_key_is_told_once_with_the_key_that_was_meant() {
    assert_eq!(
        told(&check("command = \"make\"\ntiem = \"10m\"")),
        ["wf.toml:4: check.lint.tiem: there is no such key; write time"]
    );
    assert_eq!(
        told("format = 1\n[checks.lint]\ncommand = \"make\"\ntime = \"1m\"\n"),
        ["wf.toml:2: checks: there is no such key; write check"]
    );
    assert_eq!(
        told("format = 1\nrules = \"be kind\"\n"),
        [
            "wf.toml:2: rules: there is no such key; the keys here are format, check, job, ready, tools, tool, guides, guard, setup"
        ]
    );
}

#[test]
fn a_newer_format_is_the_only_mistake_told() {
    for format in ["2", "99999999999999999999999"] {
        let text = format!("format = {format}\nrules = 3\n[check.a]\ntime = ten\n[check.A]\n");
        assert_eq!(
            told(&text),
            [
                "wf.toml:1: format: a newer wf wrote this file: this one reads up to format = 1; install the newer wf"
            ]
        );
    }
}

#[test]
fn a_format_that_is_missing_or_never_was_is_told() {
    assert_told(
        "",
        &["wf.toml:1: format: this is missing; write format = 1"],
    );
    for format in ["0", "-1", "\"1\"", "1.0"] {
        assert_told(
            &format!("format = {format}\nrules = 3\n"),
            &[
                "wf.toml:1: format: this is no format that wf has had; write format = 1",
                "wf.toml:2: rules: ",
            ],
        );
    }
}

#[test]
fn a_value_that_cannot_be_used_is_told_at_its_line() {
    let not_a_command = "wf.toml:3: check.lint.command: this names no program to run; ";
    for command in ["\"\"", "\" \"", "[]", "[\"\", \"lint\"]"] {
        let text = check(&format!("command = {command}\ntime = \"1m\""));
        assert_told(&text, &[not_a_command]);
    }
    for (line, wrong) in [
        ("time = \"10\"", "time: 10 has no unit"),
        ("time = 1.5", "time: 1.5 has no unit"),
        ("time = \"soon\"", "time: this is not a length of time"),
        ("time = true", "time: this is not a length of time"),
        ("time = \"0s\"", "time: a time limit is longer than nothing"),
        (
            "time = \"-5m\"",
            "time: a time limit is longer than nothing",
        ),
        ("command = 3", "command: this is not a list of texts"),
        (
            "command = [\"make\", 3]",
            "command: the list holds something that is not text",
        ),
    ] {
        let other = if line.starts_with("time") {
            "command = \"make\""
        } else {
            "time = \"1m\""
        };
        assert_told(
            &check(&format!("{other}\n{line}")),
            &[&format!("wf.toml:4: check.lint.{wrong}; ")],
        );
    }
    for (line, wrong) in [
        ("memory = 2", "memory: this is not an amount of memory"),
        ("memory = \"0G\"", "memory: this is not an amount"),
        ("memory = \"2GB\"", "memory: this is not an amount"),
        (
            "memory = \"99999999999999T\"",
            "memory: this is not an amount",
        ),
        ("slots = \"heavy\"", "slots: this is not a list of texts"),
        (
            "slots = [\"Heavy\"]",
            "slots: \"Heavy\" is not the name of a slot",
        ),
        ("env = [\"CI=1\"]", "env: this is not a table"),
        ("env = { CI = 1 }", "env.CI: a variable holds text"),
        (
            "env = { \"A=B\" = \"1\" }",
            "env.\"A=B\": this is not the name of a variable",
        ),
    ] {
        assert_told(
            &check(&format!("command = \"make\"\ntime = \"1m\"\n{line}")),
            &[&format!("wf.toml:5: check.lint.{wrong}")],
        );
    }
}

#[test]
fn an_item_of_a_list_is_told_at_its_own_line() {
    assert_told(
        &check("command = [\n  \"make\",\n  3,\n]\ntime = \"1m\""),
        &["wf.toml:5: check.lint.command: the list holds something that is not text"],
    );
}

#[test]
fn a_table_that_is_empty_or_no_table_or_badly_named_is_told() {
    assert_told(
        "format = 1\n[job.build]\n",
        &[
            "wf.toml:2: job.build.command: this is missing; write command = ",
            "wf.toml:2: job.build.time: this is missing; write a number with its unit",
        ],
    );
    assert_told("format = 1\njob = 3\n", &["wf.toml:2: job: this is not"]);
    assert_told(
        "format = 1\n[check]\nlint = \"make\"\n",
        &[
            "wf.toml:3: check.lint: this is not a table; give each check a table of its own that starts with [check.NAME]",
        ],
    );
    assert_told(
        "format = 1\n[job.\"a b\"]\ncommand = \"make\"\ntime = \"1m\"\n",
        &["wf.toml:2: job.\"a b\": a name is one word; "],
    );
}

#[test]
fn a_line_that_is_no_toml_is_told_beside_the_other_mistakes_and_causes_none() {
    assert_told(
        &check("command = make lint\ntiem = \"1m\"\n[job.build]\ncommand = \"make\"\ntime = 10m"),
        &[
            "wf.toml:3: check.lint.command: string values must be quoted",
            "wf.toml:4: check.lint.tiem: there is no such key; write time",
            "wf.toml:7: job.build.time: string values must be quoted",
        ],
    );
    assert_told(
        "format = 1\n[check.lint\ncommand = \"make\"\ntime = \"1m\"\n",
        &[
            "wf.toml:2: check.lint: unclosed table, expected `]`; write [check.NAME], [job.NAME], [tool.NAME], [ready] or [[guard]] on a line of its own",
        ],
    );
    assert_told(
        "format = 1\ncheck.lint]\ncommand = \"make\"\ntime = \"1m\"\n",
        &[
            "wf.toml:2: check.lint: key with no value, expected `=`; write [check.NAME], [job.NAME], [tool.NAME], [ready] or [[guard]] on a line of its own",
        ],
    );
    assert_told(
        &check("command\ntime = \"1m\""),
        &[
            "wf.toml:3: check.lint.command: key with no value, expected `=`; write each line as key = value, ",
        ],
    );
    assert_told(
        &check("command \"make\"\ntime = \"1m\""),
        &["wf.toml:3: check.lint.command: key with no value"],
    );
}

#[test]
fn a_line_that_is_no_toml_hides_no_key_that_is_missing() {
    assert_told(
        &check("command = \"make\"\ntime = 10m\n[job.build]\ncommand = \"make\""),
        &[
            "wf.toml:4: check.lint.time: string values must be quoted",
            "wf.toml:5: job.build.time: this is missing; ",
        ],
    );
    assert_told(
        "[check.lint]\ncommand = \"make\"\ntime = 10m\n",
        &[
            "wf.toml:1: format: this is missing; ",
            "wf.toml:3: check.lint.time: string values must be quoted",
        ],
    );
    assert_told(
        "[check.lint\ncommand = \"make\"\n[job.build]\ntime = \"1m\"\n",
        &[
            "wf.toml:1: check.lint: unclosed table",
            "wf.toml:1: format: this is missing; ",
            "wf.toml:1: check.lint.time: this is missing; ",
            "wf.toml:3: job.build.command: this is missing; ",
        ],
    );
    assert_told(
        &check("command"),
        &[
            "wf.toml:2: check.lint.time: this is missing; ",
            "wf.toml:3: check.lint.command: key with no value",
        ],
    );
    for comment in [
        "# time = \"10m\"\nmemory = 2G",
        "\nmemory = 2G # time = \"10m\"",
    ] {
        assert_told(
            &check(&format!("command = \"make\"\n{comment}")),
            &[
                "wf.toml:2: check.lint.time: this is missing; ",
                "wf.toml:5: check.lint.memory: string values must be quoted",
            ],
        );
    }
    assert_told(
        "# format = 1\n[check.time\ncommand = \"make\"\n",
        &[
            "wf.toml:1: format: this is missing; ",
            "wf.toml:2: check.time: unclosed table",
            "wf.toml:2: check.time.time: this is missing; ",
        ],
    );
}

#[test]
fn a_line_without_an_equals_sign_hides_no_mistake_below_it() {
    let below = "[check.a]\ncommand = \"\"\ntime = 10\nretries = 3\n[check.A]\ncommand = \"make\"\ntiem = \"1m\"\ntiem = \"1m\"";
    for line in [
        "time: \"10m\"",
        "\"time\": \"10m\",",
        "time \"10m\"",
        "time",
        ".time \"10m\"",
    ] {
        assert_told(
            &check(&format!("command = \"make\"\n{line}\n{below}")),
            &[
                "wf.toml:4: check.lint.",
                "wf.toml:6: check.a.command: this names no program",
                "wf.toml:7: check.a.time: 10 has no unit",
                "wf.toml:8: check.a.retries: there is no such key",
                "wf.toml:9: check.A: only upper and lower case",
                "wf.toml:11: check.A.tiem: there is no such key; write time",
                "wf.toml:12: check.A.tiem: this is given twice",
            ],
        );
    }
    assert_told(
        "format = 1\n[check.lint]\ncommand = \"make\"\n./build.sh\ntime = 10\n[job.build]\ntime = 20\n",
        &[
            "wf.toml:4: check.lint../build.sh: missing value for key",
            "wf.toml:5: check.lint.time: 10 has no unit",
            "wf.toml:6: job.build.command: this is missing",
            "wf.toml:7: job.build.time: 20 has no unit",
        ],
    );
    assert_told(
        &check("command[ = \"\"\"\nmake\n\"\"\"\ntime = 10"),
        &[
            "wf.toml:3: check.lint.command[: key with no value",
            "wf.toml:6: check.lint.time: 10 has no unit",
        ],
    );
    assert_told(
        &check("command: [\n  \"make\",\n]\ntime = 10"),
        &[
            "wf.toml:3: check.lint.command: key with no value",
            "wf.toml:6: check.lint.time: 10 has no unit",
        ],
    );
}

#[test]
fn a_stray_text_mark_is_told_on_its_own_line_and_hides_no_mistake_below_it() {
    for stray in ["\"\"\"", "'''", "\"\"\"make", "a.\"\"\""] {
        for command in ["\"make\"", "\"\"\"\nmake\n\"\"\"", "'''\nmake\n'''"] {
            let text = check(&format!(
                "command = \"make\"\n{stray}\ntime = 10\n[job.build]\ncommand = {command}\ntime = \"1m\"\nretries = 3"
            ));
            let last = text.lines().count();
            assert_told(
                &text,
                &[
                    "wf.toml:4: check.lint",
                    "wf.toml:5: check.lint.time: 10 has no unit",
                    &format!("wf.toml:{last}: job.build.retries: there is no such key"),
                ],
            );
        }
    }
    for mark in ["\"\"\"", "'''"] {
        assert_told(
            &check(&format!("command = \"make\"\ntime = 10\n{mark}")),
            &[
                "wf.toml:4: check.lint.time: 10 has no unit",
                "wf.toml:5: check.lint: key with no value",
            ],
        );
    }
    assert_told(
        &check("foo\n\"\"\"\ncommand = \"\"\ntime = 10\n\"\"\" = 4\nretries = 3"),
        &[
            "wf.toml:3: check.lint.foo: key with no value",
            "wf.toml:4: check.lint: keys cannot be multi-line",
            "wf.toml:5: check.lint.command: this names no program",
            "wf.toml:6: check.lint.time: 10 has no unit",
            "wf.toml:7: check.lint: ",
            "wf.toml:8: check.lint.retries: there is no such key",
        ],
    );
    assert_told(
        &check("command = \"make\"\ntime = \"1m\"\nenv = { \"\"\"\nA\"\"\" = \"1\" }\nretries = 3"),
        &[
            "wf.toml:5: check.lint.env: keys cannot be multi-line",
            "wf.toml:7: check.lint.retries: there is no such key",
        ],
    );
}

#[test]
fn a_broken_header_hides_no_mistake_above_or_below_it() {
    for header in [
        "[check.lint",
        "check.lint]",
        "[[check.lint]",
        "[check.lint # all",
        "- [check.lint]",
        "{[check.lint]",
        "[check.lint=]",
    ] {
        assert_told(
            &format!(
                "format = 1\nrules = \"be kind\"\n{header}\ncommand = \"\"\ntime = 10\nretries = 3\n[checks.unit]\n"
            ),
            &[
                "wf.toml:2: rules: there is no such key",
                "wf.toml:3: check.lint: ",
                "wf.toml:4: check.lint.command: this names no program",
                "wf.toml:5: check.lint.time: 10 has no unit",
                "wf.toml:6: check.lint.retries: there is no such key",
                "wf.toml:7: checks: there is no such key; write check",
            ],
        );
    }
    assert_told(
        "format = 1\n[check.my lint]\ntime = 10\n[check.my test]\ntime = 20\ncommand = \"make\"\n",
        &[
            "wf.toml:2: check.my lint: unclosed table",
            "wf.toml:2: check.\"my lint\".command: this is missing",
            "wf.toml:3: check.\"my lint\".time: 10 has no unit",
            "wf.toml:4: check.my test: unclosed table",
            "wf.toml:5: check.\"my test\".time: 20 has no unit",
        ],
    );
}

#[test]
fn a_header_without_a_name_leaves_out_only_the_typed_mistakes_of_its_own_keys() {
    for header in ["[check", "check]", "[check lint]", "[", "[check.", "[lint"] {
        assert_told(
            &format!(
                "format = 1\nrules = 3\n{header}\ncommand = make\ntime = 10\n[job.build]\ncommand = \"make\"\ntime = 10\n"
            ),
            &[
                "wf.toml:2: rules: there is no such key",
                "wf.toml:3: ",
                "wf.toml:4: ",
                "wf.toml:8: job.build.time: 10 has no unit",
            ],
        );
    }
}

#[test]
fn a_value_without_an_end_is_told_once_and_hides_no_mistake_below_it() {
    for (value, wrong) in [
        (
            "command = [\"make\", # all",
            "command: this list has no end; close it with ]",
        ),
        ("command: [\"make\"", "command: key with no value"),
        ("command = [\"a\", \"make]", "command: this list has no end"),
        (
            "env = { CI = \"1\"",
            "env: this table has no end; close it with }",
        ),
        (
            "command = \"\"\"make",
            "command: this text has no end; close it with \"\"\"",
        ),
        (
            "command = '''make",
            "command: this text has no end; close it with '''",
        ),
    ] {
        let command = if value.starts_with("env") {
            "command = \"make\""
        } else {
            ""
        };
        assert_told(
            &check(&format!(
                "{command}\n{value}\ntime = 10\n[job.build]\ntime = 20"
            )),
            &[
                &format!("wf.toml:4: check.lint.{wrong}"),
                "wf.toml:5: check.lint.time: 10 has no unit",
                "wf.toml:6: job.build.command: this is missing",
                "wf.toml:7: job.build.time: 20 has no unit",
            ],
        );
    }
}

#[test]
fn a_key_that_was_written_where_toml_cannot_read_it_is_not_told_to_be_missing() {
    for lines in [
        "command\ntime = \"1m\"",
        "command\ntiem = \"1m\"",
        "command = \"make\"\ntime: \"1m\"",
        "command = \"make\" time = \"1m\"",
        "command = \"make\"\n[time = \"1m\"",
        "command = \"make\"\ntime] = \"1m\"",
        "command = \"\"\"make\ntime = \"1m\"",
        "command = \"\"\"make\ntime = \"1m\"\nenv = { A = \"\"\"b\"\"\" }",
    ] {
        let told = told(&check(lines));
        assert!(!told.is_empty(), "{lines}");
        assert!(
            !told.iter().any(|told| told.contains("missing;")),
            "{lines}\ngave {told:#?}"
        );
    }
}

#[test]
fn a_line_inside_a_longer_value_is_told_under_the_key_that_holds_it() {
    assert_told(
        &check("command = [\n  \"make\",\n  lint,\n]\ntime = \"1m\""),
        &["wf.toml:5: check.lint.command: string values must be quoted"],
    );
    assert_told(
        &check("command = \"\"\"\n[ -f a ] &&\ngrep \\d a\n\"\"\"\ntime = 10m"),
        &[
            "wf.toml:5: check.lint.command: ",
            "wf.toml:7: check.lint.time: string values must be quoted",
        ],
    );
    assert_told(
        "format = 1\n[check.lint]\ncommand = [\n  \"a]\", # [\n  lint,\n]\ntime = 10m\n",
        &[
            "wf.toml:5: check.lint.command: string values must be quoted",
            "wf.toml:7: check.lint.time: string values must be quoted",
        ],
    );
}

#[test]
fn a_list_without_an_end_is_told_once_where_it_starts() {
    let no_end = "wf.toml:3: check.lint.command: this list has no end; close it with ]";
    for lines in [
        "command = [\"make\", \"lint\"\ntime = \"1m\"\n[job.build]\ncommand = [\"make\"]\ntime = \"1m\"",
        "command = [\n\"make\",\n\ntime = \"1m\"",
    ] {
        assert_eq!(told(&check(lines)), [no_end], "{lines}");
    }
    assert_told(
        &check("command = [\"make\""),
        &["wf.toml:2: check.lint.time: this is missing; ", no_end],
    );
}

#[test]
fn a_list_that_lacks_only_a_comma_or_quotes_is_not_told_to_have_no_end() {
    for (list, line) in [
        ("[\"make\" lint]", 3),
        ("[\"make\" \"a=b\"]", 3),
        ("[\n\"make\"\nlint\n]", 5),
        ("[\n\"make\"\n\"a\"\n]", 5),
    ] {
        let text = check(&format!("command = {list}\ntime = 10m"));
        let last = text.lines().count();
        let told = told(&text);
        assert!(!told.iter().any(|told| told.contains("no end")), "{told:?}");
        for (line, key) in [(line, "command"), (last, "time")] {
            let starts = format!("wf.toml:{line}: check.lint.{key}: ");
            assert!(
                told.iter().any(|told| told.starts_with(&starts)),
                "{told:?}"
            );
        }
    }
}

#[test]
fn what_is_given_twice_is_told_once_and_hides_no_other_mistake() {
    let twice = "command = \"make\"\ntime = \"1m\"";
    assert_told(
        &check(&format!(
            "{twice}\n[check.lint]\n{twice}\n[job.build]\n{twice}\n{twice}\n[job.b]\ntime = \"1m\""
        )),
        &[
            "wf.toml:5: check.lint: this is given twice; keep one of the two",
            "wf.toml:11: job.build.command: this is given twice; ",
            "wf.toml:12: job.build.time: this is given twice; ",
            "wf.toml:13: job.b.command: this is missing; ",
        ],
    );
}

#[test]
fn a_good_file_with_any_one_character_gone_or_cut_short_names_only_lines_it_has() {
    assert_eq!(told(GOOD), Vec::<String>::new());
    for at in 0..GOOD.len() {
        let without = format!("{}{}", &GOOD[..at], &GOOD[at + 1..]);
        let as_yaml = without.replace(" =", ":");
        for text in [&without, &as_yaml, &GOOD[..at]] {
            let Err(Mistakes(mistakes)) = HarnessFile::parse(text) else {
                continue;
            };
            let lines = 1..=text.lines().count().max(1);
            assert!(!mistakes.is_empty(), "{text}");
            assert!(
                mistakes.iter().all(|mistake| lines.contains(&mistake.line)),
                "{text}\ngave {mistakes:?}"
            );
        }
    }
}

fn with_ready(lines: &str) -> String {
    format!(
        "format = 1\n[ready]\n{lines}\n[check.lint]\ncommand = \"make\"\ntime = \"1m\"\n[job.install]\ncommand = \"npm ci\"\ntime = \"5m\"\n"
    )
}

#[test]
fn a_remedy_that_is_no_job_of_the_file_and_no_command_is_told_at_its_line() {
    let told_ready = |remedy: &str| with_ready(&format!("command = \"true\"\nremedy = {remedy}"));
    for remedy in ["\"install\"", "\"npm ci\"", "[\"make\"]"] {
        assert_eq!(told(&told_ready(remedy)), Vec::<String>::new(), "{remedy}");
    }
    assert_eq!(
        told(&told_ready("\"instal\"")),
        [
            "wf.toml:4: ready.remedy: \"instal\" is no job of this file and no command; write install"
        ]
    );
    for (remedy, wrong) in [
        (
            "\"make\"",
            "\"make\" is no job of this file and no command; write the name of a job of this file, or a command",
        ),
        ("\"\"", "\"\" is no job of this file"),
        ("3", "this is not a list of texts; write the name of a job"),
        (
            "[]",
            "this names no program to run; write the name of a job",
        ),
    ] {
        assert_told(
            &told_ready(remedy),
            &[&format!("wf.toml:4: ready.remedy: {wrong}")],
        );
    }
    assert_told(
        &check(
            "command = \"make\"\ntime = \"1m\"\nready = { command = \"true\", remedy = \"nobody\" }",
        ),
        &["wf.toml:5: check.lint.ready.remedy: \"nobody\" is no job of this file"],
    );
}

#[test]
fn a_remedy_whose_job_has_a_mistake_of_its_own_is_not_told() {
    let ready = "[ready]\ncommand = \"true\"\nremedy = \"install\"\n";
    assert_told(
        &format!("format = 1\n{ready}[job.install]\ncommand = \"npm ci\"\n"),
        &["wf.toml:5: job.install.time: this is missing"],
    );
    for header in ["[job.install", "job install]"] {
        assert_told(
            &format!("format = 1\n{ready}{header}\ncommand = \"npm ci\"\ntime = \"1m\"\n"),
            &["wf.toml:5: "],
        );
    }
}

#[test]
fn what_tells_that_a_check_can_run_is_whole_and_one_of_two_forms() {
    for (lines, expected) in [
        (
            "",
            &[
                "wf.toml:2: ready.command: this is missing; write lock = ",
                "wf.toml:2: ready.remedy: this is missing; write the name of a job",
            ][..],
        ),
        (
            "lock = \"a.lock\"\nremedy = \"install\"",
            &["wf.toml:2: ready.installed: this is missing; "],
        ),
        (
            "installed = \"b\"\nremedy = \"install\"",
            &["wf.toml:2: ready.lock: this is missing; "],
        ),
        (
            "command = \"true\"\nlock = \"a.lock\"\nremedy = \"install\"",
            &["wf.toml:4: ready.lock: a command tells already"],
        ),
        (
            "lock = \"/a.lock\"\ninstalled = \"../b\"\nremedy = \"install\"",
            &[
                "wf.toml:3: ready.lock: this is no path from the top",
                "wf.toml:4: ready.installed: this is no path from the top",
            ],
        ),
        (
            "comand = \"true\"\nremedy = \"install\"",
            &["wf.toml:3: ready.comand: there is no such key; write command"],
        ),
    ] {
        assert_told(&with_ready(lines), expected);
    }
    assert_told(
        "format = 1\nready = true\n[check.a]\ncommand = \"a\"\ntime = \"1m\"\nready = true\n",
        &[
            "wf.toml:2: ready: this is not a table; write [ready] on a line of its own",
            "wf.toml:6: check.a.ready: this is neither false nor a table; write ready = false",
        ],
    );
    assert_told(
        "format = 1\n[job.a]\ncommand = \"a\"\ntime = \"1m\"\nready = false\nfor = [\"a\"]\n",
        &[
            "wf.toml:5: job.a.ready: there is no such key",
            "wf.toml:6: job.a.for: there is no such key",
        ],
    );
}

#[test]
fn a_mistake_in_the_ready_of_all_checks_is_told_once() {
    assert_told(
        "format = 1\n[ready]\ncommand = \"true\"\nremedy = \"nobody\"\n[check.a]\ncommand = \"a\"\ntime = \"1m\"\nready = { command = \"true\" }\n[check.b]\ncommand = \"b\"\ntime = \"1m\"\n",
        &["wf.toml:4: ready.remedy: "],
    );
}

#[test]
fn a_broken_header_of_ready_hides_no_mistake_below_it() {
    for header in ["[ready", "ready]", "[[ready]", "- [ready]", "[ready=]"] {
        assert_told(
            &format!(
                "format = 1\n{header}\ncommand = \"\"\nremedy = \"npm ci\"\n[check.a]\ncommand = \"a\"\ntime = 10\n"
            ),
            &[
                "wf.toml:2: ready: ",
                "wf.toml:3: ready.command: this names no program",
                "wf.toml:7: check.a.time: 10 has no unit",
            ],
        );
    }
}

#[test]
fn paths_that_are_no_list_of_globs_are_told_at_the_line_of_each() {
    let with = |line: &str| check(&format!("command = \"make\"\ntime = \"1m\"\n{line}"));
    for (line, wrong) in [
        ("for = \"src/**\"", "5: check.lint.for: this is not a list"),
        ("for = []", "5: check.lint.for: this names no path; "),
        (
            "not_for = [\n  \"a\",\n  \"b/{c\",\n]",
            "7: check.lint.not_for: \"b/{c\" is no glob: ",
        ),
    ] {
        assert_told(&with(line), &[&format!("wf.toml:{wrong}")]);
    }
}

#[test]
fn what_was_declined_is_a_list_of_texts_in_a_table_of_its_own() {
    assert_told(
        "format = 1\nsetup = true\n",
        &["wf.toml:2: setup: this is not a table; start a table with [setup]"],
    );
    assert_told(
        "format = 1\n[setup]\ndeclned = []\n",
        &["wf.toml:3: setup.declned: there is no such key; write declined"],
    );
    assert_told(
        "format = 1\n[setup]\ndeclined = \"make\"\n",
        &["wf.toml:3: setup.declined: this is not a list of texts; write a list of the commands"],
    );
    assert_told(
        "format = 1\n[check.lint]\ntime = \"1m\"\ncommand = \"\"\"\nmake\n[setup]\ndeclined = [1]\n",
        &[
            "wf.toml:4: check.lint.command: this text has no end",
            "wf.toml:7: setup.declined: the list holds something that is not text",
        ],
    );
}

#[test]
fn a_place_for_a_target_without_targets_and_targets_without_a_place_are_told() {
    let without_targets = "command = [\"make\", \"{target}\"]\ntime = \"1m\"";
    assert_told(
        &check(without_targets),
        &[
            "wf.toml:2: check.lint.targets: this is missing; the command holds {target}, so say which there are: write a glob",
        ],
    );
    assert_told(
        &check(&format!("{without_targets}\ntarget = \"a/*\"")),
        &["wf.toml:5: check.lint.target: there is no such key; write targets"],
    );
    assert_told(
        &check("command = [\"make\"]\ntime = \"1m\"\ntargets = \"a/*\""),
        &[
            "wf.toml:5: check.lint.targets: the command has no {target} to put one of these in; write \"{target}\" where",
        ],
    );
}

#[test]
fn a_place_for_a_target_where_its_characters_would_be_read_as_a_script_is_told() {
    let in_a_script = "wf.toml:3: check.lint.command: {target} inside a script is not one argument";
    for (command, told) in [
        ("\"make {target}\"", in_a_script),
        ("[\"sh\", \"-c\", \"make {target}\"]", in_a_script),
        ("[\"sh\", \"-c\", \"{target}\"]", in_a_script),
        (
            "[\"nice\", \"/bin/bash\", \"-ec\", \"X={target}\"]",
            in_a_script,
        ),
        ("[\"bash\", \"-c\", \"-e\", \"{target}\"]", in_a_script),
        ("[\"sh\", \"-c\", \"--\", \"{target}\"]", in_a_script),
        (
            "[\"bash\", \"-eo\", \"pipefail\", \"-c\", \"{target}\"]",
            in_a_script,
        ),
        ("[\"python3\", \"-c\", \"open('{target}')\"]", in_a_script),
        (
            "[\"{target}\"]",
            "wf.toml:3: check.lint.command: {target} stands where the program belongs",
        ),
    ] {
        assert_told(
            &check(&format!(
                "command = {command}\ntime = \"1m\"\ntargets = \"a/*\""
            )),
            &[told],
        );
    }
    for command in [
        "[\"sh\", \"-c\", \"make \\\"$1\\\"\", \"sh\", \"{target}\"]",
        "[\"sh\", \"{target}\"]",
        "[\"eslint\", \"-c\", \"{target}\"]",
        "[\"bash\", \"scripts/go-test.sh\", \"-race\", \"{target}\"]",
        "[\"sh\", \"-c\", \"eslint \\\"$@\\\"\", \"sh\", \"-c\", \"{target}\"]",
    ] {
        assert_told(
            &check(&format!(
                "command = {command}\ntime = \"1m\"\ntargets = \"a/*\""
            )),
            &[],
        );
    }
}

#[test]
fn targets_that_name_none_are_told_with_what_to_write() {
    for (targets, wrong) in [
        ("\"\"", "targets: this names no folder or file"),
        ("\"../*\"", "targets: this matches no path as git lists it"),
        ("\"/srv/*\"", "targets: this matches no path"),
        ("\"./a/*\"", "targets: this matches no path"),
        ("\"a/*/\"", "targets: this matches no path"),
        ("\"a/[\"", "targets: this is not a glob, "),
        ("3", "targets: this is neither a glob nor a command"),
        ("[\"a/*\"]", "targets: this is neither a glob nor a command"),
        ("{}", "targets.command: this is missing"),
        ("{ command = [] }", "targets.command: this names no program"),
        (
            "{ command = \"ls\", time = \"1m\" }",
            "targets.time: there is no such key",
        ),
    ] {
        assert_told(
            &check(&format!(
                "command = [\"make\", \"{{target}}\"]\ntime = \"1m\"\ntargets = {targets}"
            )),
            &[&format!("wf.toml:5: check.lint.{wrong}")],
        );
    }
}

#[test]
fn a_broken_header_of_a_tool_hides_no_mistake_in_a_remedy() {
    assert_told(
        "format = 1\n[ready]\ncommand = \"true\"\nremedy = \"nobody\"\n[check.a]\ncommand = \"a\"\ntime = \"1m\"\n[tool.say\ncommand = \"b\"\n",
        &["wf.toml:4: ready.remedy: ", "wf.toml:8: tool.say: "],
    );
}
