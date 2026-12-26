use harness_file::{GuardAnswer, GuardedCommand, HarnessFile, Instead, Mistakes};

const AROUND: &str = "\
[check.lint]
command = \"make lint\"
time = \"1m\"

[[guard]]
name = \"good\"
commands = [\"shred\"]
answer = \"warn\"
reason = \"It cannot be taken back.\"
instead = { check = \"lint\" }
";
const NAMED: &str = "[[guard]]\nname = \"bad\"";
const COMMANDS: &str = "commands = [\"pkill -f\"]";
const ANSWER: &str = "answer = \"refuse\"";
const REASON: &str = "reason = \"It ends too much.\"";
const INSTEAD: &str = "instead = \"Stop the job.\"";

fn with_a_guard(lines: &[&str]) -> String {
    format!("format = 1\n\n{}\n\n{AROUND}", lines.join("\n"))
}

fn names(read: &HarnessFile) -> Vec<&str> {
    let guards = read.guards.iter();
    guards.map(|guard| guard.name.as_str()).collect()
}

#[test]
fn a_guard_is_read_with_all_it_says() -> Result<(), Mistakes> {
    let read = HarnessFile::parse(&with_a_guard(&[
        NAMED,
        "commands = [\"pkill -f\", \"killall\"]",
        ANSWER,
        REASON,
        INSTEAD,
        "stops = [\"cd x && pkill -f node\"]",
        "lets_through = [\"pkill node\"]",
    ]))?;
    assert_eq!(read.guard_mistakes, []);
    assert_eq!(names(&read), ["bad", "good"]);
    let command = |program: &str, arguments: &[&str]| GuardedCommand {
        program: program.to_owned(),
        arguments: arguments.iter().map(|it| (*it).to_owned()).collect(),
    };
    let [first, second] = read.guards.as_slice() else {
        return Ok(());
    };
    assert_eq!((first.line, second.line), (3, 16));
    assert_eq!(
        first.commands,
        [command("pkill", &["-f"]), command("killall", &[])]
    );
    assert_eq!(first.answer, GuardAnswer::Refuse);
    assert_eq!(first.instead, Instead::Text("Stop the job.".to_owned()));
    assert_eq!(read.references.advice.len(), 1);
    assert_eq!(read.references.advice[0].line, 8);
    assert_eq!(first.stops, ["cd x && pkill -f node"]);
    assert_eq!(first.lets_through, ["pkill node"]);
    assert_eq!(second.answer, GuardAnswer::Warn);
    assert_eq!(second.instead, Instead::Check("lint".to_owned()));
    Ok(())
}

#[test]
fn a_mistake_in_one_guard_is_told_with_its_line_and_leaves_out_that_guard_alone()
-> Result<(), Mistakes> {
    for (lines, line, starts) in [
        (
            &[NAMED, COMMANDS, ANSWER, INSTEAD][..],
            3,
            "guard.reason: this is missing; say what goes wrong",
        ),
        (
            &[NAMED, COMMANDS, ANSWER, INSTEAD, "reason = \" \""],
            8,
            "guard.reason: this gives no reason",
        ),
        (
            &[
                NAMED,
                COMMANDS,
                ANSWER,
                REASON,
                "instead = { check = \"types\" }",
            ],
            8,
            "guard.instead.check: this file has no check named \"types\"; name one of lint",
        ),
        (
            &[
                NAMED,
                COMMANDS,
                ANSWER,
                REASON,
                "[guard.instead]",
                "job = \"lint\"",
            ],
            9,
            "guard.instead.job: this file has no job named \"lint\"; declare it",
        ),
        (
            &[NAMED, COMMANDS, ANSWER, REASON, "instead = {}"],
            8,
            "guard.instead: this names not exactly one check or job",
        ),
        (
            &[NAMED, COMMANDS, "answer = \"stop\"", REASON, INSTEAD],
            6,
            "guard.answer: this is no answer of a guard; write answer = \"refuse\"",
        ),
        (
            &[NAMED, "commands = []", ANSWER, REASON, INSTEAD],
            5,
            "guard.commands: this names no command",
        ),
        (
            &[NAMED, "commands = [\"a | b\"]", ANSWER, REASON, INSTEAD],
            5,
            "guard.commands: \"a | b\" is shell text",
        ),
        (
            &[NAMED, "commands = [\"./a.sh\"]", ANSWER, REASON, INSTEAD],
            5,
            "guard.commands: \"./a.sh\" is a path",
        ),
        (
            &[NAMED, "comands = [\"a\"]", ANSWER, REASON, INSTEAD],
            5,
            "guard.comands: there is no such key; write commands",
        ),
        (
            &[NAMED, COMMANDS, ANSWER, "reason = none", INSTEAD],
            7,
            "guard.reason: ",
        ),
        (
            &[NAMED, "commands = [\"pkill -f\"", ANSWER, REASON, INSTEAD],
            5,
            "guard.commands: this list has no end",
        ),
        (
            &[
                "[[guard]",
                "name = \"bad\"",
                COMMANDS,
                ANSWER,
                REASON,
                INSTEAD,
            ],
            3,
            "guard: unclosed array table",
        ),
    ] {
        let text = with_a_guard(lines);
        let read = HarnessFile::parse(&text)?;
        let told: Vec<String> = read
            .guard_mistakes
            .iter()
            .map(ToString::to_string)
            .collect();
        let expected = format!("wf.toml:{line}: {starts}");
        assert!(
            told.len() == 1 && told.iter().all(|told| told.starts_with(&expected)),
            "{text}\ngave {told:#?}, not {expected}"
        );
        assert_eq!(names(&read), ["good"], "{text}");
        assert_eq!(read.checks.len(), 1, "{text}");
    }
    Ok(())
}

#[test]
fn of_two_guards_with_one_name_the_later_is_left_out() -> Result<(), Mistakes> {
    let text = format!(
        "format = 1\n\n{AROUND}\n[[guard]]\nname = \"Good\"\n{COMMANDS}\n{ANSWER}\n{REASON}\n{INSTEAD}\n"
    );
    let read = HarnessFile::parse(&text)?;
    let told: Vec<String> = read
        .guard_mistakes
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        told,
        ["wf.toml:15: guard.name: the guard on line 7 has this name; rename one of the two"]
    );
    assert_eq!(names(&read), ["good"]);
    Ok(())
}

#[test]
fn a_guard_under_a_single_pair_of_brackets_is_told_how_to_begin_and_the_checks_stay()
-> Result<(), Mistakes> {
    let read = HarnessFile::parse(
        "format = 1\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n[guard]\nname = \"a\"\n",
    )?;
    let told: Vec<String> = read
        .guard_mistakes
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told.iter()
            .all(|told| told.starts_with("wf.toml:5: guard: ") && told.contains("[[guard]]")),
        "{told:?}"
    );
    assert_eq!(read.checks.len(), 1);
    Ok(())
}

#[test]
fn a_mistake_in_a_check_or_one_that_may_hide_a_guard_refuses_the_whole_file() {
    let hides =
        format!("format = 1\n{NAMED}\nreason = \"\"\"a\n[[guard]]\nname = \"\"\"b\"\"\"\n{AROUND}");
    let of_a_check = with_a_guard(&["[check.a]", "time = \"1m\""]);
    for text in [hides, of_a_check] {
        assert!(HarnessFile::parse(&text).is_err(), "{text}");
    }
}

#[test]
fn guides_are_switched_on_by_true_alone() -> Result<(), Mistakes> {
    let on = |line: &str| {
        HarnessFile::parse(&format!("format = 1\n{line}\n"))
            .map(|read| read.guides_switched_on_line)
    };
    assert_eq!(on("guides = true")?, Some(2));
    assert_eq!(on("guides = false")?, None);
    assert_eq!(on("")?, None);
    let refused = on("guides = \"yes\"").err().map(|told| told.to_string());
    assert_eq!(
        refused.as_deref(),
        Some(
            "wf.toml:2: guides: this is neither true nor false; write guides = true, or take the line out"
        )
    );
    Ok(())
}
