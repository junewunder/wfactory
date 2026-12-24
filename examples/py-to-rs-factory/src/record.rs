use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::{AskedTwice, Bench, Described, GENERATOR, Library, Original, Recording};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

use crate::compare::module_and_function;
use crate::settings::{Asked, EXAMPLE, LIBRARY, SETTINGS, library_arg};
use crate::{port, port_again, port_library};

pub const NOT_ALL_RECORDED: u8 = 75;
pub const RECORDED: &str = "recorded";
pub const AS_BEFORE: &str = "as-before";

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new("record")
            .about("Write down what each Python function answers, and what the answers depend on, in one file to commit per function: exits 0 if every function has its file, 75 if one was not recorded")
            .long_about(format!("Write down what each Python function answers, and what the answers depend on, in one file to commit per function. Inputs are drawn from the seed by the types the function's arguments are annotated with, or by those {SETTINGS} gives in their place. The original is asked twice, in new processes with different hash seeds, the second with its clock more than a year ahead. An input that gets two answers is left out and counted as unstable. If only exceptions are the same both times, no case is kept. The header names each file of the library that the function's file imports, directly or through another, with a digest of its bytes, and the inputs {SETTINGS} gives the function. It does not cover data files the library reads, installed packages or environment variables. Exits 0 if every function has its file, 75 if one was not recorded."))
            .after_long_help(format!("To have a whole library ported, commit a {SETTINGS} at the root of its repo, such as:\n\n{EXAMPLE}\npackage is the folder of the package, and ports is the folder its Rust ports go in, one file for each function. inputs gives a function the types to draw its arguments by, in place of its annotations or where it has none: a function it does not name is asked whatever its annotations allow. Every field is needed, and inputs may be empty. Then add a unit of kind {} and start a lane and a lander: it records what has no current recording and files a port for each function that can be ported. The unit finishes once no line of the ledger is open. Until then it says which are, and you requeue it when that has changed. When the library or the inputs {SETTINGS} gives change after its ports landed, a lane's scheduled function {} files a unit that records again each function whose recording is out of date, with no model, and a port of each whose answers changed since its port landed. To have one function ported, commit its recording to the branch that ports land on, add a unit of kind {}. The payload names the function: {}", port_library::KIND, port_again::FUNCTION, port::KIND, port::PAYLOAD_EXAMPLE))
            .arg(
                Arg::new("originals")
                    .value_name("MODULE:FUNCTION")
                    .action(ArgAction::Append)
                    .value_parser(module_and_function)
                    .help("The functions to record, such as package.module:function. With none, every function of the library whose name and module do not start with _"),
            )
            .arg(library_arg())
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
                    .value_parser(value_parser!(u32).range(1..))
                    .help(format!("How many inputs to draw for each function. One drawn twice is asked once. The default is what {SETTINGS} says, and 300 with --library")),
            )
            .arg(
                Arg::new(AS_BEFORE)
                    .long(AS_BEFORE)
                    .action(ArgAction::SetTrue)
                    .help("Draw the inputs of a function that has a whole recording from the seed and count in it, so that only a change to the library changes its cases"),
            )
            .arg(
                Arg::new("seconds")
                    .long("seconds")
                    .value_name("SECONDS")
                    .value_parser(value_parser!(u64).range(1..))
                    .help(format!("How long the original may take over one input. A function that takes longer is not recorded. The default is what {SETTINGS} says, and 10 with --library")),
            ),
        NOT_ALL_RECORDED,
        run,
    )
}

pub fn file_name(original: &str) -> String {
    original.replace(':', ".")
}

pub fn command_line(original: &str, library: Option<&Path>, recorded: &Path) -> String {
    let recorded = match recorded.as_os_str().is_empty() {
        true => Path::new("."),
        false => recorded,
    };
    let library = library.map_or_else(String::new, |library| {
        format!(" --{LIBRARY} {}", library.display())
    });
    format!(
        "py-to-rs-factory record {original}{library} --recorded {}",
        recorded.display()
    )
}

struct Recorder<'a> {
    bench: Bench,
    library: &'a Path,
    described: &'a Library,
}

#[derive(Clone, Copy)]
struct Drawn {
    seed: u64,
    count: usize,
}

impl Drawn {
    fn as_before(file: &Path) -> Option<Drawn> {
        let before = Recording::read(&std::fs::read_to_string(file).ok()?).ok()?;
        Some(Drawn {
            seed: before.seed,
            count: before.drawn,
        })
    }
}

impl Recorder<'_> {
    fn record(&self, function: &Described, drawn: Drawn) -> Result<Recording, String> {
        let inputs = function.drawn_inputs(drawn.seed, drawn.count)?;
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
            inputs: function.inputs.clone(),
            python: self.described.python.clone(),
            unicode: self.described.unicode.clone(),
            generator: GENERATOR,
            seed: drawn.seed,
            drawn: drawn.count,
            unstable,
            cases,
        })
    }
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let folder = matches
        .get_one::<PathBuf>("recorded")
        .context("record needs --recorded")?;
    let Asked { library, mut bench } = Asked::by(matches, None, Path::new("."))?;
    if let Some(seconds) = matches.get_one("seconds") {
        bench.answers_within = Duration::from_secs(*seconds);
    }
    if let Some(cases) = matches.get_one::<u32>("cases") {
        bench.inputs_drawn = *cases as usize;
    }
    let described = bench.describe(&library).map_err(anyhow::Error::msg)?;
    let functions = asked_for(matches, &described)?;
    let asked_for_now = Drawn {
        seed: *matches.get_one("seed").context("record needs --seed")?,
        count: bench.inputs_drawn,
    };
    let recorder = Recorder {
        bench,
        library: &library,
        described: &described,
    };
    std::fs::create_dir_all(folder).with_context(|| folder.display().to_string())?;
    let mut exit_code = ExitCode::SUCCESS;
    let mut human = Vec::new();
    let mut rows = Vec::new();
    for function in functions {
        let original = function.original();
        let file = folder.join(file_name(&original));
        let drawn = match matches.get_flag(AS_BEFORE) {
            true => Drawn::as_before(&file).unwrap_or(asked_for_now),
            false => asked_for_now,
        };
        let (line, row) = match recorder.record(function, drawn) {
            Ok(recording) => {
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
                "the library defines no public function to record: is that the folder its package is in?"
            );
        }
        return Ok(public);
    };
    originals
        .map(|(module, name)| library.function(module, name).map_err(anyhow::Error::msg))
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
