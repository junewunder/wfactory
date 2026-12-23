use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use py_to_rs_factory::{Bench, Difference, Exchanged, Original, Verdict, read_input};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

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
            .about("Ask a Python function and its Rust port the same inputs: exits 0 if every answer is the same, 1 if one differs or the port does not compile, 75 if they could not be compared")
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
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("One input a line, its arguments separated by tabs, each written as text \"caf\\u{e9}\", whole -4, real 0.5, truth true or nothing"),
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

fn module_and_function(written: &str) -> Result<(String, String), String> {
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
    let inputs = read_inputs(path("inputs")?)?;
    let port = path("port")?;
    let bench = Bench {
        answers_within: Duration::from_secs(*matches.get_one("seconds").unwrap_or(&10)),
        ..Bench::default()
    };
    let verdict = match std::fs::read(port) {
        Ok(code) => bench.judge(
            &Original {
                library,
                module,
                function,
            },
            &code,
            &inputs,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            hand.show(
                &format!("different: there is no port at {}", port.display()),
                &json!({"verdict": "different", "missing_port": port}),
            )?;
            return Ok(ExitCode::from(DIFFERENT));
        }
        Err(error) => return Err(error).with_context(|| port.display().to_string()),
    };
    let (exit_code, human, mut json) = match verdict {
        Verdict::Same => (
            ExitCode::SUCCESS,
            format!("same: the answers to all {} inputs", inputs.len()),
            json!({"verdict": "same", "asked": inputs.len()}),
        ),
        Verdict::Different {
            first,
            later,
            asked,
        } => (
            ExitCode::from(DIFFERENT),
            describe(&first, &later, asked, inputs.len()),
            json!({
                "verdict": "different",
                "asked": asked,
                "differences": std::iter::once(&first).chain(&later).map(as_json).collect::<Vec<_>>(),
            }),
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
    json["not_compared"] = json!(NOT_COMPARED);
    hand.show(
        &format!("not compared: {}\n{human}", NOT_COMPARED.join(", ")),
        &json,
    )?;
    Ok(exit_code)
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

fn describe(first: &Difference, later: &[Difference], asked: usize, inputs: usize) -> String {
    let mut human = format!(
        "different: {} of the {asked} inputs asked, of {inputs} in all\n",
        later.len() + 1
    );
    if let Some(last) = later.last() {
        human.push_str(&format!("the last difference, {}\n", shown(last)));
    }
    human.push_str(&format!("the first difference, {}", shown(first)));
    human
}

fn shown(difference: &Difference) -> String {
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
        "on line {input_number} of the inputs\n  input:    {}\n  original: {}\n  port:     {}",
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

fn as_json(difference: &Difference) -> Value {
    json!({
        "line": difference.input_number,
        "input": difference.input,
        "original": difference.original,
        "port": difference.port,
    })
}
