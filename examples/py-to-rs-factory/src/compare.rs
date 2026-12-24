use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::record;
use py_to_rs_factory::{Bench, Difference, Exchanged, Original, Recording, Verdict, read_input};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

pub const IF_WRITTEN: &str = "if-written";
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
            .group(
                ArgGroup::new("asked")
                    .args(["inputs", "recording"])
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
    let (asked, verdict) = match matches.get_one::<PathBuf>("recording") {
        Some(path) => {
            let recording = read_recording(path, &format!("{module}:{function}"), library)?;
            let asked = Asked {
                count: recording.cases.len(),
                unstable: recording.unstable,
                from: "recording",
                lines_before: recording.lines_before_the_cases(),
            };
            let verdict = bench.judge_as_recorded(function, port, recording.cases);
            (asked, verdict)
        }
        None => {
            let inputs = read_inputs(path("inputs")?)?;
            let asked = Asked {
                count: inputs.len(),
                unstable: 0,
                from: "inputs",
                lines_before: 0,
            };
            let original = Original {
                library,
                module,
                function,
            };
            (asked, bench.judge(&original, port, &inputs))
        }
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
            describe(&first, &later, answered, &asked),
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

struct Asked {
    count: usize,
    unstable: usize,
    from: &'static str,
    lines_before: usize,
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

fn describe(first: &Difference, later: &[Difference], answered: usize, asked: &Asked) -> String {
    let mut human = format!(
        "different: {} of the {answered} inputs asked, of {} in all\n",
        later.len() + 1,
        asked.count
    );
    if let Some(last) = later.last() {
        human.push_str(&format!("the last difference, {}\n", shown(last, asked)));
    }
    human.push_str(&format!("the first difference, {}", shown(first, asked)));
    human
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
