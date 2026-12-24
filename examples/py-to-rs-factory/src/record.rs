use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use py_to_rs_factory::{
    AskedTwice, Bench, Described, GENERATOR, Library, Original, Recording, draw,
};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

use crate::compare::module_and_function;
use crate::{port, port_library};

pub const NOT_ALL_RECORDED: u8 = 75;
pub const RECORDED: &str = "recorded";

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new("record")
            .about("Write down what each Python function answers, and what the answers depend on, in one file to commit per function: exits 0 if every function has its file, 75 if one was not recorded")
            .long_about("Write down what each Python function answers, and what the answers depend on, in one file to commit per function. Inputs are drawn from the seed by the types the function's arguments are annotated with. The original is asked twice, in new processes with different hash seeds, the second with its clock more than a year ahead. An input that gets two answers is left out and counted as unstable. If only exceptions are the same both times, no case is kept. The header names each file of the library that the function's file imports, directly or through another, with a digest of its bytes. It does not cover data files the library reads, installed packages or environment variables. Exits 0 if every function has its file, 75 if one was not recorded.")
            .after_long_help(format!("To have the whole library in src ported, add a unit of kind {} and start a lane and a lander: it records what has no current recording and files a port for each function that can be ported. To have one function ported, commit its recording to the branch that ports land on, add a unit of kind {}. The payload names the function: {}", port_library::KIND, port::KIND, port::PAYLOAD_EXAMPLE))
            .arg(
                Arg::new("originals")
                    .value_name("MODULE:FUNCTION")
                    .action(ArgAction::Append)
                    .value_parser(module_and_function)
                    .help("The functions to record, such as catalogue.text_key:text_key. With none, every function of the library whose name and module do not start with _"),
            )
            .arg(
                Arg::new("library")
                    .long("library")
                    .value_name("DIR")
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("The folder the modules are imported from"),
            )
            .arg(
                Arg::new("recorded")
                    .long("recorded")
                    .value_name("DIR")
                    .default_value(RECORDED)
                    .value_parser(value_parser!(PathBuf))
                    .help("The folder to write MODULE.FUNCTION files in"),
            )
            .arg(
                Arg::new("seed")
                    .long("seed")
                    .value_name("NUMBER")
                    .default_value("1")
                    .value_parser(value_parser!(u64))
                    .help("The same seed draws the same inputs"),
            )
            .arg(
                Arg::new("cases")
                    .long("cases")
                    .value_name("COUNT")
                    .default_value("300")
                    .value_parser(value_parser!(u32).range(1..))
                    .help("How many inputs to draw for each function. One drawn twice is asked once"),
            )
            .arg(
                Arg::new("seconds")
                    .long("seconds")
                    .value_name("SECONDS")
                    .default_value("10")
                    .value_parser(value_parser!(u64).range(1..))
                    .help("How long the original may take over one input. A function that takes longer is not recorded"),
            ),
        NOT_ALL_RECORDED,
        run,
    )
}

pub fn file_name(original: &str) -> String {
    original.replace(':', ".")
}

pub fn command_line(original: &str, library: &Path, recorded: &Path) -> String {
    let recorded = match recorded.as_os_str().is_empty() {
        true => Path::new("."),
        false => recorded,
    };
    format!(
        "py-to-rs-factory record {original} --library {} --recorded {}",
        library.display(),
        recorded.display()
    )
}

struct Recorder<'a> {
    bench: Bench,
    library: &'a Path,
    described: &'a Library,
    seed: u64,
    drawn: usize,
}

impl Recorder<'_> {
    fn record(&self, function: &Described) -> Result<Recording, String> {
        let kinds = function.takes()?;
        let mut seen = BTreeSet::new();
        let inputs: Vec<_> = draw(&kinds, self.seed, self.drawn)
            .into_iter()
            .filter(|input| seen.insert(py_to_rs_factory::written_input(input)))
            .collect();
        let original = Original {
            library: self.library,
            module: &function.module,
            function: &function.name,
        };
        let AskedTwice { cases, unstable } = self.bench.ask_twice(&original, &inputs)?;
        Ok(Recording {
            original: function.original(),
            source: function.source.clone(),
            files: function.files.clone(),
            python: self.described.python.clone(),
            unicode: self.described.unicode.clone(),
            generator: GENERATOR,
            seed: self.seed,
            drawn: self.drawn,
            unstable,
            cases,
        })
    }
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let path = |name: &str| {
        matches
            .get_one::<PathBuf>(name)
            .with_context(|| format!("record needs --{name}"))
    };
    let library = path("library")?;
    let folder = path("recorded")?;
    let bench = Bench {
        answers_within: Duration::from_secs(*matches.get_one("seconds").unwrap_or(&10)),
        ..Bench::default()
    };
    let described = bench.describe(library).map_err(anyhow::Error::msg)?;
    let functions = asked_for(matches, &described)?;
    let recorder = Recorder {
        bench,
        library,
        described: &described,
        seed: *matches.get_one("seed").context("record needs --seed")?,
        drawn: *matches
            .get_one::<u32>("cases")
            .context("record needs --cases")? as usize,
    };
    std::fs::create_dir_all(folder).with_context(|| folder.display().to_string())?;
    let mut exit_code = ExitCode::SUCCESS;
    let mut human = Vec::new();
    let mut rows = Vec::new();
    for function in functions {
        let original = function.original();
        let (line, row) = match recorder.record(function) {
            Ok(recording) => {
                let file = folder.join(file_name(&original));
                std::fs::write(&file, recording.written())
                    .with_context(|| file.display().to_string())?;
                (describe(&recording, &file), as_json(&recording, &file))
            }
            Err(why) => {
                exit_code = ExitCode::from(NOT_ALL_RECORDED);
                (
                    format!("not recorded: {original}: {why}"),
                    json!({"original": original, "not_recorded": why}),
                )
            }
        };
        human.push(line);
        rows.push(row);
    }
    hand.show(&human.join("\n"), &Value::Array(rows))?;
    Ok(exit_code)
}

fn asked_for<'a>(matches: &ArgMatches, library: &'a Library) -> anyhow::Result<Vec<&'a Described>> {
    let Some(originals) = matches.get_many::<(String, String)>("originals") else {
        let public: Vec<&Described> = library
            .functions
            .iter()
            .filter(|function| function.is_public())
            .collect();
        if public.is_empty() {
            bail!(
                "the library defines no public function to record: is --library the folder its package is in?"
            );
        }
        return Ok(public);
    };
    originals
        .map(|(module, name)| {
            library
                .functions
                .iter()
                .find(|function| function.module == *module && function.name == *name)
                .with_context(|| {
                    format!(
                        "{module}.py in the library defines no function {name} at its top level"
                    )
                })
        })
        .collect()
}

fn describe(recording: &Recording, file: &Path) -> String {
    let Recording {
        original,
        unstable,
        cases,
        ..
    } = recording;
    let file = file.display();
    match (cases.len(), unstable) {
        (0, _) => format!(
            "unstable: {original} answered {unstable} inputs differently when asked twice, and none the same but with exceptions: {file} holds no case"
        ),
        (count, 0) => format!("recorded: {original}: {count} cases in {file}"),
        (count, _) => format!(
            "recorded: {original}: {count} cases in {file}, without {unstable} unstable inputs it answered differently when asked twice"
        ),
    }
}

fn as_json(recording: &Recording, file: &Path) -> Value {
    json!({
        "original": recording.original,
        "file": file,
        "cases": recording.cases.len(),
        "unstable": recording.unstable,
    })
}
