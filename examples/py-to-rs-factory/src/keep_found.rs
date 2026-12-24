use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use py_to_rs_factory::{Bench, Case, Original, Verdict, read_input};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, anyhow, json};

use crate::compare::{Asked, FOUND, SEED, ask_drawn, module_and_function};
use crate::port::Committed;

pub const KEEP_FOUND: &str = "keep-found";
pub const INPUT: &str = "input";
pub const LIBRARY_AT: &str = "library-at";
pub const PORT_AT: &str = "port-at";
const COULD_NOT_KEEP: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new(KEEP_FOUND)
            .about("Write the inputs an earlier port got wrong, each with the original's answer, in a file to commit: exits 0 if the file is written, 75 if it could not be")
            .long_about("Write the inputs an earlier port got wrong, each with the original's answer, in a file to commit. With a seed, it first asks a committed port the inputs drawn from it, says where the answers differ and keeps the inputs it shows. The original and the port are read from commits, so edited files in the work tree change nothing. An input the original answers differently when asked twice is left out. The file holds only the inputs given and shown. Exits 0 if the file is written, 75 if it could not be.")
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
                    .help("Draw inputs as compare --seed does and keep those it shows"),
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
                    .help("The commit to read the port from"),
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
    let library = library_at(needed(LIBRARY_AT)?, needed("library")?, scratch.path())?;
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
        let drawn = ask_drawn(&bench, &original, *seed)?;
        let asked = Asked::drawn(drawn.cases.len(), drawn.unstable, *seed);
        match bench.judge_as_recorded(function, &port, drawn.cases) {
            Verdict::Different {
                first,
                later,
                asked: answered,
            } => {
                said = asked.describe(&first, &later, answered);
                inputs.push(first.input);
                inputs.extend(later.into_iter().next_back().map(|last| last.input));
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

fn library_at(commit: &str, library: &str, scratch: &Path) -> anyhow::Result<PathBuf> {
    let packed = scratch.join("library.tar");
    let committed = Committed {
        tree: Path::new("."),
        commit,
    };
    let output = format!("--output={}", packed.display());
    committed.git(&["archive", "--format=tar", &output, commit, "--", library])?;
    let unpacked = std::process::Command::new("tar")
        .arg("-xf")
        .arg(&packed)
        .arg("-C")
        .arg(scratch)
        .output()
        .context("tar")?;
    if !unpacked.status.success() {
        bail!(
            "tar could not unpack {library} of {commit}: {}",
            String::from_utf8_lossy(&unpacked.stderr).trim()
        );
    }
    Ok(scratch.join(library))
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
