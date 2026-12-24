use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::port::Committed;
use crate::record;
use py_to_rs_factory::{
    AskedTwice, Bench, Case, Difference, Exchanged, Original, Recording, Verdict, read_input,
    written_input,
};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

pub const IF_WRITTEN: &str = "if-written";
pub const FOUND: &str = "found";
pub const SEED: &str = "seed";
pub const LIBRARY_AT: &str = "library-at";
const DRAWN_WITH_SEED: &str = "drawn with the seed ";
const DRAWN: usize = 300;
const DIFFERENT: u8 = 1;
const COULD_NOT_RUN: u8 = 75;
const NOT_COMPARED: [&str; 3] = [
    "the messages of exceptions",
    "printed output",
    "changes to the arguments",
];
const VALUE_SHOWN_CHARACTERS: usize = 480;
const SHOWN_BEFORE_THE_DIFFERENCE: usize = 80;
const COMPILER_SHOWN_CHARACTERS: usize = 3000;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new("compare")
            .about("Ask a Python function, or its recording, and its Rust port the same inputs: exits 0 if every answer is the same, 1 if one differs or the port does not compile, 75 if they could not be compared")
            .arg(
                Arg::new("original")
                    .value_name("MODULE:FUNCTION")
                    .required(true)
                    .value_parser(module_and_function)
                    .help("The Python function, such as catalogue.text_key:text_key. The port is a pub fn of the same name"),
            )
            .arg(
                Arg::new("library")
                    .long("library")
                    .value_name("DIR")
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("The folder the module is imported from. Give a copy the port's author cannot write"),
            )
            .arg(
                Arg::new(LIBRARY_AT)
                    .long(LIBRARY_AT)
                    .value_name("COMMIT")
                    .conflicts_with("recording")
                    .help("Import the module from --library as this commit holds it, with --library a path in the repo. Files that are edited, untracked or ignored by git then change no answer"),
            )
            .arg(
                Arg::new("port")
                    .long("port")
                    .value_name("FILE")
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("The Rust file, which may use no crate. It raises an exception by answering Err with the exception's type"),
            )
            .arg(
                Arg::new("inputs")
                    .long("inputs")
                    .value_name("FILE")
                    .value_parser(value_parser!(PathBuf))
                    .help("Ask the original too, on one input a line, its arguments separated by tabs, each written as text \"caf\\u{e9}\", whole -4, real 0.5, truth true or nothing"),
            )
            .arg(
                Arg::new("recording")
                    .long("recording")
                    .value_name("FILE")
                    .value_parser(value_parser!(PathBuf))
                    .help("Take the inputs and the original's answers from a file that record wrote, and ask only the port"),
            )
            .arg(
                Arg::new(FOUND)
                    .long(FOUND)
                    .value_name("FILE")
                    .value_parser(value_parser!(PathBuf))
                    .help("Ask the port the cases in a file that keep-found wrote. Exits 1 if the original no longer gives an answer the file holds"),
            )
            .arg(
                Arg::new(SEED)
                    .long(SEED)
                    .value_name("NUMBER")
                    .value_parser(value_parser!(u64))
                    .help("Ask both on inputs drawn from the seed as record draws them, leaving out those the original answers differently when asked twice. A port written before the seed was drawn cannot hold the answers"),
            )
            .group(
                ArgGroup::new("asked")
                    .args(["inputs", "recording", FOUND, SEED])
                    .required(true),
            )
            .arg(
                Arg::new(IF_WRITTEN)
                    .long(IF_WRITTEN)
                    .action(ArgAction::SetTrue)
                    .help("Exit 0 when there is no file at --port. A landing check needs this: wf runs one that failed again at the branch's tip, and a tip without the port would otherwise be blamed for the failure"),
            )
            .arg(
                Arg::new("seconds")
                    .long("seconds")
                    .value_name("SECONDS")
                    .default_value("10")
                    .value_parser(value_parser!(u64).range(1..))
                    .help("How long either side may take over one input before it is stopped"),
            ),
        COULD_NOT_RUN,
        run,
    )
}

pub fn module_and_function(written: &str) -> Result<(String, String), String> {
    let is_name = |name: &str| {
        !name.starts_with(|first: char| first.is_numeric())
            && !name.is_empty()
            && name
                .chars()
                .all(|letter| letter.is_alphanumeric() || letter == '_')
    };
    match written.split_once(':') {
        Some((module, function)) if module.split('.').all(is_name) && is_name(function) => {
            Ok((String::from(module), String::from(function)))
        }
        _ => Err(String::from(
            "write it as MODULE:FUNCTION, such as catalogue.text_key:text_key",
        )),
    }
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let path = |name: &str| {
        matches
            .get_one::<PathBuf>(name)
            .with_context(|| format!("compare needs --{name}"))
    };
    let (module, function) = matches
        .get_one::<(String, String)>("original")
        .context("compare needs MODULE:FUNCTION")?;
    let library = path("library")?;
    let port = path("port")?;
    if matches.get_flag(IF_WRITTEN) && !port.try_exists()? {
        hand.show(
            &format!("not compared: no port is written at {}", port.display()),
            &json!({"verdict": "not_written", "missing_port": port}),
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    let bench = Bench {
        answers_within: Duration::from_secs(*matches.get_one("seconds").unwrap_or(&10)),
        ..Bench::default()
    };
    let scratch = tempfile::tempdir()?;
    let committed = matches
        .get_one::<String>(LIBRARY_AT)
        .map(|commit| {
            let folder = library.to_str().context("--library is not UTF-8")?;
            Committed {
                tree: Path::new("."),
                commit,
            }
            .unpack(folder, scratch.path())
        })
        .transpose()?;
    let original = Original {
        library: committed.as_ref().unwrap_or(library),
        module,
        function,
    };
    let (asked, verdict) = if let Some(path) = matches.get_one::<PathBuf>("recording") {
        let recording = read_recording(path, &format!("{module}:{function}"), library)?;
        let asked = Asked {
            unstable: recording.unstable,
            lines_before: recording.lines_before_the_cases(),
            ..Asked::all(recording.cases.len(), "recording")
        };
        let verdict = bench.judge_as_recorded(function, port, recording.cases);
        (asked, verdict)
    } else if let Some(path) = matches.get_one::<PathBuf>(FOUND) {
        let cases = match found_cases(&bench, &original, path)? {
            Ok(cases) => cases,
            Err(why) => {
                hand.show(
                    &format!("different: {why}"),
                    &json!({"verdict": "different", "not_the_originals": why}),
                )?;
                return Ok(ExitCode::from(DIFFERENT));
            }
        };
        if cases.is_empty() {
            hand.show(
                &format!("same: {} holds no case", path.display()),
                &json!({"verdict": "same", "asked": 0}),
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        let asked = Asked::all(cases.len(), "found cases");
        (asked, bench.judge_as_recorded(function, port, cases))
    } else if let Some(seed) = matches.get_one::<u64>(SEED) {
        let AskedTwice { cases, unstable } = ask_drawn(&bench, &original, *seed)?;
        let asked = Asked::drawn(cases.len(), unstable, *seed);
        (asked, bench.judge_as_recorded(function, port, cases))
    } else {
        let inputs = read_inputs(path("inputs")?)?;
        let asked = Asked::all(inputs.len(), "inputs");
        (asked, bench.judge(&original, port, &inputs))
    };
    let (exit_code, human, mut json) = match verdict {
        Verdict::Same => (
            ExitCode::SUCCESS,
            format!("same: the answers to all {} inputs", asked.count),
            json!({"verdict": "same", "asked": asked.count}),
        ),
        Verdict::Different {
            first,
            later,
            asked: answered,
        } => (
            ExitCode::from(DIFFERENT),
            asked.describe(&first, &later, answered),
            json!({
                "verdict": "different",
                "asked": answered,
                "differences": std::iter::once(&first)
                    .chain(&later)
                    .map(|difference| as_json(difference, &asked))
                    .collect::<Vec<_>>(),
            }),
        ),
        Verdict::NoPort => (
            ExitCode::from(DIFFERENT),
            format!("different: there is no port at {}", port.display()),
            json!({"verdict": "different", "missing_port": port}),
        ),
        Verdict::DoesNotBuild { output } => (
            ExitCode::from(DIFFERENT),
            format!(
                "different: the port {} does not compile\n{}",
                port.display(),
                excerpt(&output, 0, COMPILER_SHOWN_CHARACTERS)
            ),
            json!({"verdict": "different", "does_not_compile": output}),
        ),
        Verdict::CouldNotRun { why } => bail!("could not compare: {why}"),
    };
    let mut not_compared: Vec<String> = NOT_COMPARED.map(String::from).to_vec();
    if asked.unstable > 0 {
        not_compared.push(format!(
            "{} inputs the original answers differently from run to run",
            asked.unstable
        ));
    }
    json["not_compared"] = json!(not_compared);
    hand.show(
        &format!("not compared: {}\n{human}", not_compared.join(", ")),
        &json,
    )?;
    Ok(exit_code)
}

pub struct Asked {
    count: usize,
    unstable: usize,
    from: &'static str,
    lines_before: usize,
    seed: Option<u64>,
}

impl Asked {
    fn all(count: usize, from: &'static str) -> Asked {
        Asked {
            count,
            unstable: 0,
            from,
            lines_before: 0,
            seed: None,
        }
    }

    pub fn drawn(count: usize, unstable: usize, seed: u64) -> Asked {
        Asked {
            unstable,
            seed: Some(seed),
            ..Asked::all(count, "drawn inputs")
        }
    }

    pub fn describe(&self, first: &Difference, later: &[Difference], answered: usize) -> String {
        let mut human = format!(
            "different: {} of the {answered} inputs asked, of {} in all\n",
            later.len() + 1,
            self.count
        );
        if let Some(seed) = self.seed {
            human.push_str(&format!("{DRAWN_WITH_SEED}{seed}\n"));
        }
        if let Some(last) = later.last() {
            human.push_str(&format!("the last difference, {}\n", shown(last, self)));
        }
        human.push_str(&format!("the first difference, {}", shown(first, self)));
        human
    }
}

pub fn seed_shown_in(described: &str) -> Option<u64> {
    described
        .lines()
        .find_map(|line| line.strip_prefix(DRAWN_WITH_SEED)?.parse().ok())
}

pub fn ask_drawn(bench: &Bench, original: &Original<'_>, seed: u64) -> anyhow::Result<AskedTwice> {
    let described = bench
        .describe(original.library)
        .map_err(anyhow::Error::msg)?;
    let inputs = described
        .function(original.module, original.function)
        .and_then(|function| function.drawn_inputs(seed, DRAWN))
        .map_err(anyhow::Error::msg)?;
    bench
        .ask_twice(original, &inputs)
        .map_err(anyhow::Error::msg)
}

fn found_cases(
    bench: &Bench,
    original: &Original<'_>,
    path: &Path,
) -> anyhow::Result<Result<Vec<Case>, String>> {
    let shown = path.display();
    let written =
        std::fs::read_to_string(path).with_context(|| format!("the found cases {shown}"))?;
    let mut cases = Vec::new();
    for (at, line) in written.lines().enumerate() {
        let Some(case) = Case::read(line) else {
            return Ok(Err(format!(
                "line {} of {shown} is not an input and its answer",
                at + 1
            )));
        };
        cases.push(case);
    }
    if cases.is_empty() {
        return Ok(Ok(cases));
    }
    let inputs: Vec<_> = cases.iter().map(|case| case.input.clone()).collect();
    let asked = bench
        .ask_twice(original, &inputs)
        .map_err(anyhow::Error::msg)?;
    let answers: BTreeMap<String, String> = asked
        .cases
        .into_iter()
        .map(|case| (written_input(&case.input), case.answer))
        .collect();
    for (at, case) in cases.iter().enumerate() {
        let input = written_input(&case.input);
        let now = answers.get(&input);
        if now != Some(&case.answer) {
            return Ok(Err(format!(
                "line {} of {shown} does not hold the original's answer\n  input:    {}\n  kept:     {}\n  original: {}",
                at + 1,
                excerpt(&input, 0, VALUE_SHOWN_CHARACTERS),
                excerpt(&case.answer, 0, VALUE_SHOWN_CHARACTERS),
                now.map_or_else(
                    || String::from("differs from run to run"),
                    |answer| excerpt(answer, 0, VALUE_SHOWN_CHARACTERS)
                ),
            )));
        }
    }
    Ok(Ok(cases))
}

fn read_recording(path: &Path, original: &str, library: &Path) -> anyhow::Result<Recording> {
    let written = std::fs::read_to_string(path).map_err(|error| error.to_string());
    let written = written.as_deref().map_err(String::as_str);
    usable_recording(written, path, original, library)
}

pub fn usable_recording(
    written: Result<&str, &str>,
    path: &Path,
    original: &str,
    library: &Path,
) -> anyhow::Result<Recording> {
    let shown = path.display();
    let recorded = path.parent().unwrap_or(Path::new(""));
    let again = || {
        format!(
            "record it again: {}",
            record::command_line(original, library, recorded)
        )
    };
    let recording = written
        .map_err(String::from)
        .and_then(Recording::read)
        .map_err(|why| {
            anyhow::anyhow!("the recording {shown} cannot be used: {why}. {}", again())
        })?;
    if recording.original != original {
        bail!(
            "the recording {shown} is of {}, not of {original}. {}",
            recording.original,
            again()
        );
    }
    if recording.cases.is_empty() {
        bail!(
            "could not compare: the recording {shown} holds no case. {original} is unstable: it answered {} of the {} inputs drawn differently when asked twice",
            recording.unstable,
            recording.drawn
        );
    }
    Ok(recording)
}

fn read_inputs(path: &PathBuf) -> anyhow::Result<Vec<Vec<Exchanged>>> {
    let written =
        std::fs::read_to_string(path).with_context(|| format!("the inputs {}", path.display()))?;
    written
        .lines()
        .enumerate()
        .map(|(at, line)| {
            read_input(line).with_context(|| {
                format!(
                    "{}:{}: not an input: {line:?}. compare --help says how to write one",
                    path.display(),
                    at + 1
                )
            })
        })
        .collect()
}

fn shown(difference: &Difference, asked: &Asked) -> String {
    let Difference {
        input_number,
        input,
        original,
        port,
    } = difference;
    let alike = original
        .chars()
        .zip(port.chars())
        .take_while(|(original, port)| original == port)
        .count();
    let from = alike.saturating_sub(SHOWN_BEFORE_THE_DIFFERENCE);
    format!(
        "on line {} of the {}\n  input:    {}\n  original: {}\n  port:     {}",
        asked.lines_before + input_number,
        asked.from,
        excerpt(input, 0, VALUE_SHOWN_CHARACTERS),
        excerpt(original, from, VALUE_SHOWN_CHARACTERS),
        excerpt(port, from, VALUE_SHOWN_CHARACTERS)
    )
}

fn excerpt(text: &str, from: usize, most: usize) -> String {
    let length = text.chars().count();
    if length <= most {
        return String::from(text);
    }
    let from = from.min(length - most);
    let shown: String = text.chars().skip(from).take(most).collect();
    format!(
        "{shown} [characters {} to {} of {length}]",
        from + 1,
        from + most
    )
}

fn as_json(difference: &Difference, asked: &Asked) -> Value {
    json!({
        "line": asked.lines_before + difference.input_number,
        "input": difference.input,
        "original": difference.original,
        "port": difference.port,
    })
}
