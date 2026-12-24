use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::committed::Committed;
use crate::record;
use py_to_rs_factory::{
    AskedAgain, Bench, Difference, Exchanged, Original, Reanswered, Recording, Verdict, read_input,
};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

pub const IF_WRITTEN: &str = "if-written";
const DIFFERENT: u8 = 1;
const COULD_NOT_RUN: u8 = 75;
const COMMITTED: &str = "committed";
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
            .about("Ask a Python function, or its recording, and its Rust port the same inputs: exits 0 if every answer is the same, 1 if one differs or the port does not compile, 75 if they could not be compared, as when the original no longer answers as recorded")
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
                    .required_unless_present("recording")
                    .value_parser(value_parser!(PathBuf))
                    .help("The Rust file, which may use no crate. It raises an exception by answering Err with the exception's type. With a recording and no port, say only whether the original still answers as recorded"),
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
                    .help("Take the inputs and the original's answers from a file that record wrote. The original is asked them again first, and when an answer is no longer the recorded one, or varies between runs, the port gets no verdict"),
            )
            .arg(
                Arg::new("at")
                    .long("at")
                    .value_name("COMMIT")
                    .requires("recording")
                    .help("Read the library and the recording as this commit of the repository here holds them, not as its work tree does. Both are then paths from the top of the repository"),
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
                    .requires("port")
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
    let port = matches.get_one::<PathBuf>("port");
    if let Some(port) = port
        && matches.get_flag(IF_WRITTEN)
        && !port.try_exists()?
    {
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
    let (asked, port, verdict) = match matches.get_one::<PathBuf>("recording") {
        Some(shown) => {
            let name = format!("{module}:{function}");
            let tree = Tree::of(matches.get_one::<String>("at"))?;
            let recording = read_recording(&tree.path(shown)?, shown, &name, library)?;
            let asked = Asked {
                count: recording.cases.len(),
                unstable: recording.unstable,
                from: "recording",
                lines_before: recording.lines_before_the_cases(),
            };
            let original = Original {
                library: &tree.path(library)?,
                module,
                function,
            };
            let again = bench
                .ask_again(&original, &recording.cases)
                .map_err(|why| anyhow::anyhow!("could not compare: {why}"))?;
            if let Some((human, json)) = no_longer_as_recorded(&again, &name, &asked) {
                let record_again = record_again(&name, library, shown);
                hand.show(&format!("{human} {record_again}"), &json)?;
                return Ok(ExitCode::from(COULD_NOT_RUN));
            }
            let Some(port) = port else {
                hand.show(
                    &format!(
                        "as recorded: {name} answers all {} recorded inputs as it did",
                        asked.count
                    ),
                    &json!({"verdict": "as_recorded", "asked": asked.count}),
                )?;
                return Ok(ExitCode::SUCCESS);
            };
            let verdict = bench.judge_as_recorded(function, port, recording.cases);
            (asked, port, verdict)
        }
        None => {
            let port = path("port")?;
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
            (asked, port, bench.judge(&original, port, &inputs))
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

struct Tree {
    committed: Option<tempfile::TempDir>,
}

impl Tree {
    fn of(commit: Option<&String>) -> anyhow::Result<Tree> {
        let Some(commit) = commit else {
            return Ok(Tree { committed: None });
        };
        let folder = tempfile::tempdir()?;
        Committed {
            tree: Path::new("."),
            commit,
        }
        .write_to(&folder.path().join(COMMITTED))?;
        Ok(Tree {
            committed: Some(folder),
        })
    }

    fn path(&self, given: &Path) -> anyhow::Result<PathBuf> {
        match &self.committed {
            None => Ok(given.to_path_buf()),
            Some(_) if given.is_absolute() => bail!(
                "--at reads a commit, so give {} as a path from the top of the repository",
                given.display()
            ),
            Some(folder) => Ok(folder.path().join(COMMITTED).join(given)),
        }
    }
}

fn read_recording(
    path: &Path,
    shown: &Path,
    original: &str,
    library: &Path,
) -> anyhow::Result<Recording> {
    let written = std::fs::read_to_string(path).map_err(|error| error.to_string());
    let written = written.as_deref().map_err(String::as_str);
    usable_recording(written, shown, original, library)
}

fn record_again(original: &str, library: &Path, recording: &Path) -> String {
    let recorded = recording.parent().unwrap_or(Path::new(""));
    format!(
        "record it again: {}",
        record::command_line(original, library, recorded)
    )
}

pub fn usable_recording(
    written: Result<&str, &str>,
    path: &Path,
    original: &str,
    library: &Path,
) -> anyhow::Result<Recording> {
    let shown = path.display();
    let again = || record_again(original, library, path);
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

fn no_longer_as_recorded(
    again: &AskedAgain,
    original: &str,
    asked: &Asked,
) -> Option<(String, Value)> {
    let (verdict, inputs, said) = match again {
        AskedAgain::AsRecorded => return None,
        AskedAgain::Changed(inputs) => (
            "original_changed",
            inputs,
            format!(
                "the original {original} changed after it was recorded. Every time it was asked, it gave the same new answers to the inputs above"
            ),
        ),
        AskedAgain::Unstable(inputs) => (
            "original_unstable",
            inputs,
            format!(
                "the original {original} is unstable. From run to run, it gave different answers to the inputs above"
            ),
        ),
    };
    let listed: String = inputs
        .iter()
        .map(|input| format!("{}\n", shown_again(input, asked)))
        .collect();
    let human = format!(
        "{listed}no verdict: {said}, {} of the {} recorded. This says nothing about a port;",
        inputs.len(),
        asked.count
    );
    let inputs: Vec<Value> = inputs
        .iter()
        .map(|again| {
            json!({
                "line": asked.lines_before + again.input_number,
                "input": again.input,
                "recorded": again.recorded,
                "now": again.now,
            })
        })
        .collect();
    Some((
        human,
        json!({"verdict": verdict, "asked": asked.count, "inputs": inputs}),
    ))
}

fn shown_again(again: &Reanswered, asked: &Asked) -> String {
    let Reanswered {
        input_number,
        input,
        recorded,
        now,
    } = again;
    let from = now
        .iter()
        .filter(|now| *now != recorded)
        .map(|now| shown_from(recorded, now))
        .min()
        .unwrap_or(0);
    let now: String = now
        .iter()
        .map(|now| {
            format!(
                "\n  now:      {}",
                excerpt(now, from, VALUE_SHOWN_CHARACTERS)
            )
        })
        .collect();
    format!(
        "on line {} of the {}\n  input:    {}\n  recorded: {}{now}",
        asked.lines_before + input_number,
        asked.from,
        excerpt(input, 0, VALUE_SHOWN_CHARACTERS),
        excerpt(recorded, from, VALUE_SHOWN_CHARACTERS)
    )
}

fn shown_from(one: &str, other: &str) -> usize {
    one.chars()
        .zip(other.chars())
        .take_while(|(one, other)| one == other)
        .count()
        .saturating_sub(SHOWN_BEFORE_THE_DIFFERENCE)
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
    let from = shown_from(original, port);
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
