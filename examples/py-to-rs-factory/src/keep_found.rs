use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::{AskedTwice, Bench, Case, Original, ReadOnce, Ruled, Rulings, Verdict, read_input};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, anyhow, json};

use crate::committed::Committed;
use crate::compare::{
    Asked, FOUND, LIBRARY_AT, MOST_TRIES, SEED, Smaller, ask_drawn, module_and_function,
};
use crate::rulings_said::{RULINGS, usable_rulings};

pub const KEEP_FOUND: &str = "keep-found";
pub const INPUT: &str = "input";
pub const PORT_AT: &str = "port-at";
const COULD_NOT_KEEP: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new(KEEP_FOUND)
            .about("Write the inputs an earlier port got wrong, each with the original's answer, in a file to commit: exits 0 if the file is written, 75 if it could not be")
            .long_about("Write the inputs an earlier port got wrong, each with the original's answer, in a file to commit. With a seed, it first asks a committed port the inputs drawn from it, says where the answers differ and keeps the smallest inputs it finds that differ in the same way, or the drawn ones where it finds none smaller. The original and the port are read from commits, so edited files in the work tree change nothing. An input the original answers differently when asked twice is left out. The file holds only the inputs given and those kept from the seed. Exits 0 if the file is written, 75 if it could not be.")
            .arg(
                Arg::new("original")
                    .value_name("MODULE:FUNCTION")
                    .required(true)
                    .value_parser(module_and_function)
                    .help("The Python function, such as catalogue.text_key:text_key"),
            )
            .arg(
                Arg::new("library")
                    .long("library")
                    .value_name("DIR")
                    .required(true)
                    .help("The folder the module is imported from, as a path in the repo"),
            )
            .arg(
                Arg::new(LIBRARY_AT)
                    .long(LIBRARY_AT)
                    .value_name("COMMIT")
                    .required(true)
                    .help("The commit to read the library from"),
            )
            .arg(
                Arg::new(FOUND)
                    .long(FOUND)
                    .value_name("FILE")
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("The file to write, one case a line"),
            )
            .arg(
                Arg::new(INPUT)
                    .long(INPUT)
                    .value_name("INPUT")
                    .action(ArgAction::Append)
                    .help("An input to keep, written as compare reads one. Give one for each"),
            )
            .arg(
                Arg::new(SEED)
                    .long(SEED)
                    .value_name("NUMBER")
                    .value_parser(value_parser!(u64))
                    .requires("port")
                    .help("Draw inputs as compare --seed does and keep the smallest it finds, or the drawn one where it finds none smaller"),
            )
            .arg(
                Arg::new("port")
                    .long("port")
                    .value_name("FILE")
                    .requires(PORT_AT)
                    .requires(SEED)
                    .help("The port to ask the drawn inputs, as a path in the repo"),
            )
            .arg(
                Arg::new(PORT_AT)
                    .long(PORT_AT)
                    .value_name("COMMIT")
                    .requires("port")
                    .help("The commit to read the port and the rulings from"),
            )
            .arg(
                Arg::new(RULINGS)
                    .long(RULINGS)
                    .value_name("FILE")
                    .requires("port")
                    .help("Want the owner's answer in place of the original's for each input this file rules on, as a path in the repo. The original's answers are kept all the same"),
            ),
        COULD_NOT_KEEP,
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let given = |name: &str| matches.get_one::<String>(name).map(String::as_str);
    let needed = |name: &str| given(name).with_context(|| format!("keep-found needs --{name}"));
    let (module, function) = matches
        .get_one::<(String, String)>("original")
        .context("keep-found needs MODULE:FUNCTION")?;
    let found = matches
        .get_one::<PathBuf>(FOUND)
        .context("keep-found needs --found")?;
    let scratch = tempfile::tempdir()?;
    let library = Committed {
        tree: Path::new("."),
        commit: needed(LIBRARY_AT)?,
    }
    .unpack(needed("library")?, scratch.path())?;
    let original = Original {
        library: &library,
        module,
        function,
    };
    let bench = Bench::default();
    let mut inputs: Vec<String> = matches
        .get_many::<String>(INPUT)
        .map_or_else(Vec::new, |inputs| inputs.cloned().collect());
    let mut said = String::new();
    if let Some(seed) = matches.get_one::<u64>(SEED) {
        let port = scratch.path().join("port.rs");
        let committed = Committed {
            tree: Path::new("."),
            commit: needed(PORT_AT)?,
        };
        if let Some(code) = committed.read_if_there(needed("port")?)? {
            std::fs::write(&port, code)?;
        }
        let name = format!("{module}:{function}");
        let rulings = match given(RULINGS) {
            None => Rulings::none(&name),
            Some(path) => usable_rulings(committed.read_if_there(path)?, path, &name)?,
        };
        let source = ReadOnce::new(&bench, original.library);
        let AskedTwice { cases, unstable } = ask_drawn(&source, &original, *seed)?;
        let Ruled { cases, applied } = rulings.over(cases);
        let asked = Asked::drawn(cases.len(), unstable, *seed).ruled(cases.len(), applied);
        match bench.judge_as_recorded(function, &port, cases) {
            Verdict::Different {
                first,
                later,
                asked: answered,
            } => {
                let smaller = Smaller::than(
                    &source, original, &port, &rulings, &first, &later, MOST_TRIES,
                );
                said = asked.describe(&first, &later, answered, &smaller);
                match smaller {
                    Smaller::Tried(shrunk) => {
                        inputs.extend(shrunk.into_iter().map(|shrunk| shrunk.input));
                    }
                    Smaller::NotTried { .. } => {
                        inputs.push(first.input);
                        inputs.extend(later.into_iter().next_back().map(|last| last.input));
                    }
                }
            }
            Verdict::Same => {
                said = String::from(
                    "asked the same inputs again, the port gave the original's answers",
                );
            }
            Verdict::NoPort | Verdict::DoesNotBuild { .. } => {}
            Verdict::CouldNotRun { why } => bail!("could not compare: {why}"),
        }
    }
    let cases = answered_now(&bench, &original, inputs)?;
    if !cases.is_empty() || found.try_exists()? {
        write_cases(found, &cases)?;
    }
    hand.show(
        &said,
        &json!({"found": found, "cases": cases.len(), "said": said}),
    )?;
    Ok(ExitCode::SUCCESS)
}

fn answered_now(
    bench: &Bench,
    original: &Original<'_>,
    inputs: Vec<String>,
) -> anyhow::Result<Vec<Case>> {
    let mut seen = BTreeSet::new();
    let inputs = inputs
        .into_iter()
        .filter(|input| seen.insert(input.clone()))
        .map(|input| {
            read_input(&input).with_context(|| {
                format!("not an input: {input:?}. compare --help says how to write one")
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let asked = bench
        .ask_twice(original, &inputs)
        .map_err(anyhow::Error::msg)?;
    Ok(asked.cases)
}

fn write_cases(found: &Path, cases: &[Case]) -> anyhow::Result<()> {
    let shown = || found.display().to_string();
    if found.is_symlink() {
        std::fs::remove_file(found).with_context(shown)?;
    }
    if let Some(folder) = found.parent() {
        std::fs::create_dir_all(folder).with_context(shown)?;
    }
    let written: String = cases
        .iter()
        .map(|case| format!("{}\n", case.written()))
        .collect();
    std::fs::write(found, written).with_context(shown)
}
