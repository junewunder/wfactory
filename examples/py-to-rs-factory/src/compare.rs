use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::committed::Committed;
use crate::record;
use crate::rulings_said::{RULINGS, read_rulings, said_of};
use py_to_rs_factory::{
    Applied, AskedAgain, AskedTwice, Bench, Case, Difference, Exchanged, Original, Reanswered,
    Recording, Ruled, Rulings, SearchEnd, Shrunk, Verdict, read_input, written_input,
};
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Value, anyhow, json};

pub const IF_WRITTEN: &str = "if-written";
pub const FOUND: &str = "found";
pub const SEED: &str = "seed";
pub const LIBRARY_AT: &str = "library-at";
pub const RECORDING_AT: &str = "recording-at";
const DRAWN_WITH_SEED: &str = "drawn with the seed ";
const DRAWN: usize = 300;
const TRIES: &str = "tries";
pub const MOST_TRIES: usize = 1000;
const DIFFERENT: u8 = 1;
const COULD_NOT_RUN: u8 = 75;
const NOT_COMPARED: [&str; 3] = [
    "the messages of exceptions",
    "printed output",
    "changes to the arguments",
];
pub const VALUE_SHOWN_CHARACTERS: usize = 190;
const REASON_SHOWN_CHARACTERS: usize = 120;
const RULED_ON_ALONE: &str = "the owner ruled on this input alone";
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
                Arg::new(LIBRARY_AT)
                    .long(LIBRARY_AT)
                    .value_name("COMMIT")
                    .help("Import the module from --library as this commit holds it, with --library a path in the repo. Files that are edited, untracked or ignored by git then change no answer"),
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
                Arg::new(RECORDING_AT)
                    .long(RECORDING_AT)
                    .value_name("COMMIT")
                    .requires("recording")
                    .help("Read --recording as this commit holds it, with --recording a path in the repo, so that an edited recording changes nothing"),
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
            .arg(
                Arg::new(RULINGS)
                    .long(RULINGS)
                    .value_name("FILE")
                    .requires("port")
                    .conflicts_with("inputs")
                    .value_parser(value_parser!(PathBuf))
                    .help("Want the owner's answer in place of the original's for each input this file rules on, and say first which rulings were applied. With a recording, a ruled input it does not hold is asked too. When the last ruling waives the function, nothing is compared and the exit code is 0. A ruling made before the function's source changed still counts and is said to need confirmation. No file means no ruling"),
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
            )
            .arg(
                Arg::new(TRIES)
                    .long(TRIES)
                    .value_name("COUNT")
                    .default_value(MOST_TRIES.to_string())
                    .value_parser(value_parser!(usize))
                    .help("How many smaller inputs to try for each difference shown, on both sides. The smallest found is printed beside it. It differs in the same way and is one the argument types cover, within bounds such as Annotated[int, Ge(1)]. An input the owner ruled on is never one of them, and a difference on such an input is shown alone"),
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
    let name = format!("{module}:{function}");
    let rulings = read_rulings(matches.get_one::<PathBuf>(RULINGS), &name)?;
    let unconfirmed: Vec<i64> = match rulings.rulings.is_empty() {
        true => Vec::new(),
        false => {
            let library = bench
                .describe_what_parses(original.library)
                .map_err(anyhow::Error::msg)?;
            let rulings = rulings.rulings.iter();
            rulings
                .filter(|ruling| ruling.needs_confirmation(&name, &library))
                .map(|ruling| ruling.question)
                .collect()
        }
    };
    if let Some(waiver) = rulings.waiver() {
        let said = said_of(&name, &[], &unconfirmed);
        hand.show(
            &format!(
                "{said}waived: the owner waived {name} (q:{}), so nothing was compared: {:?}",
                waiver.question, waiver.words
            ),
            &json!({
                "verdict": "waived",
                "question": waiver.question,
                "words": waiver.words,
                "needs_confirmation": unconfirmed,
            }),
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    let (asked, port, verdict) = if let Some(path) = matches.get_one::<PathBuf>("recording") {
        let recording_at = matches.get_one::<String>(RECORDING_AT);
        let recording = read_recording(path, recording_at, &name, library)?;
        let asked = Asked {
            unstable: recording.unstable,
            lines_before: recording.lines_before_the_cases(),
            ..Asked::all(recording.cases.len(), "recording")
        };
        let again = bench
            .ask_again(&original, &recording.cases)
            .map_err(|why| anyhow::anyhow!("could not compare: {why}"))?;
        if let Some((human, json)) = no_longer_as_recorded(&again, &name, &asked) {
            let record_again = record_again(&name, library, path);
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
        let Ruled { cases, applied } = rulings.over_and_beyond(recording.cases);
        let asked = asked.ruled(cases.len(), applied);
        (asked, port, bench.judge_as_recorded(function, port, cases))
    } else if let Some(found) = matches.get_one::<PathBuf>(FOUND) {
        let cases = match found_cases(&bench, &original, found)? {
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
                &format!("same: {} holds no case", found.display()),
                &json!({"verdict": "same", "asked": 0}),
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        let Ruled { cases, applied } = rulings.over(cases);
        let asked = Asked::all(cases.len(), "found cases").ruled(cases.len(), applied);
        let port = path("port")?;
        (asked, port, bench.judge_as_recorded(function, port, cases))
    } else if let Some(seed) = matches.get_one::<u64>(SEED) {
        let AskedTwice { cases, unstable } = ask_drawn(&bench, &original, *seed)?;
        let Ruled { cases, applied } = rulings.over(cases);
        let asked = Asked::drawn(cases.len(), unstable, *seed).ruled(cases.len(), applied);
        let port = path("port")?;
        (asked, port, bench.judge_as_recorded(function, port, cases))
    } else {
        let inputs = read_inputs(path("inputs")?)?;
        let asked = Asked::all(inputs.len(), "inputs");
        let port = path("port")?;
        (asked, port, bench.judge(&original, port, &inputs))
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
        } => {
            let most_tries = *matches.get_one(TRIES).unwrap_or(&MOST_TRIES);
            let smaller =
                Smaller::than(&bench, original, port, &rulings, &first, &later, most_tries);
            (
                ExitCode::from(DIFFERENT),
                asked.describe(&first, &later, answered, &smaller),
                json!({
                    "verdict": "different",
                    "asked": answered,
                    "differences": std::iter::once(&first)
                        .chain(&later)
                        .map(|difference| as_json(difference, &asked))
                        .collect::<Vec<_>>(),
                    "smallest_found": smaller.as_json(),
                }),
            )
        }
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
    if !rulings.rulings.is_empty() {
        json["rulings"] = json!(asked.applied);
        json["needs_confirmation"] = json!(unconfirmed);
    }
    let said = said_of(&name, &asked.applied, &unconfirmed);
    hand.show(
        &format!("{said}not compared: {}\n{human}", not_compared.join(", ")),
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
    applied: Vec<Applied>,
}

impl Asked {
    fn all(count: usize, from: &'static str) -> Asked {
        Asked {
            count,
            unstable: 0,
            from,
            lines_before: 0,
            seed: None,
            applied: Vec::new(),
        }
    }

    pub fn ruled(self, count: usize, applied: Vec<Applied>) -> Asked {
        Asked {
            count,
            applied,
            ..self
        }
    }

    fn ruling_on(&self, input: &str) -> Option<&Applied> {
        self.applied.iter().find(|ruled| ruled.input == input)
    }

    pub fn drawn(count: usize, unstable: usize, seed: u64) -> Asked {
        Asked {
            unstable,
            seed: Some(seed),
            ..Asked::all(count, "drawn inputs")
        }
    }

    pub fn describe(
        &self,
        first: &Difference,
        later: &[Difference],
        answered: usize,
        smaller: &Smaller,
    ) -> String {
        let mut human = format!(
            "different: {} of the {answered} inputs asked, of {} in all\n",
            later.len() + 1,
            self.count
        );
        if let Some(seed) = self.seed {
            human.push_str(&format!("{DRAWN_WITH_SEED}{seed}\n"));
        }
        if let Smaller::NotTried { why } = smaller {
            human.push_str(&format!(
                "no smaller input was tried: {}\n",
                excerpt(why, 0, VALUE_SHOWN_CHARACTERS)
            ));
        }
        let found = |which: usize| match smaller {
            Smaller::Tried(shrunk) => shrunk.get(which),
            Smaller::NotTried { .. } => None,
        };
        if let Some(last) = later.last() {
            human.push_str(&format!("the last difference, {}\n", shown(last, self)));
            if let Some(shrunk) = found(1) {
                human.push_str(&format!("{}\n", shown_smaller(shrunk, "last")));
            }
        }
        human.push_str(&format!("the first difference, {}", shown(first, self)));
        if let Some(shrunk) = found(0) {
            human.push_str(&format!("\n{}", shown_smaller(shrunk, "first")));
        }
        human
    }
}

pub enum Smaller {
    Tried(Vec<Shrunk>),
    NotTried { why: String },
}

impl Smaller {
    pub fn than(
        bench: &Bench,
        original: Original<'_>,
        port: &Path,
        rulings: &Rulings,
        first: &Difference,
        later: &[Difference],
        most_tries: usize,
    ) -> Smaller {
        let shrunk = || {
            let described = bench.describe_what_parses(original.library)?;
            let mut takes = described
                .function(original.module, original.function)?
                .takes()?;
            takes.truncate(first.input.split('\t').count());
            let mut shrinker = bench.shrinker(original, port, takes, rulings)?;
            Ok(std::iter::once(first)
                .chain(later.last())
                .map(|difference| shrinker.shrink(difference, most_tries))
                .collect())
        };
        match shrunk() {
            Ok(shrunk) => Smaller::Tried(shrunk),
            Err(why) => Smaller::NotTried { why },
        }
    }

    fn as_json(&self) -> Value {
        match self {
            Smaller::NotTried { why } => json!({"not_tried": why}),
            Smaller::Tried(shrunk) => shrunk
                .iter()
                .map(|shrunk| {
                    let wanted = match shrunk.end {
                        SearchEnd::OwnerRuledOnIt => "ruled",
                        _ => "original",
                    };
                    json!({
                        "input": shrunk.input,
                        wanted: shrunk.original,
                        "port": shrunk.port,
                        "smaller": shrunk.is_smaller,
                        "tries": shrunk.tries,
                        "stopped": stopped(shrunk),
                    })
                })
                .collect(),
        }
    }
}

fn stopped(shrunk: &Shrunk) -> Option<String> {
    match &shrunk.end {
        SearchEnd::NothingSmallerDiffers => None,
        SearchEnd::OwnerRuledOnIt => Some(String::from(RULED_ON_ALONE)),
        SearchEnd::AtTheLimit => Some(String::from("that is the limit")),
        SearchEnd::GaveUp { why } => Some(excerpt(why, 0, REASON_SHOWN_CHARACTERS)),
    }
}

fn shown_smaller(shrunk: &Shrunk, which: &str) -> String {
    if shrunk.end == SearchEnd::OwnerRuledOnIt {
        return format!("no input smaller than the {which} was tried: {RULED_ON_ALONE}");
    }
    let stopped = stopped(shrunk).map_or_else(String::new, |why| {
        format!(". The search stopped there, so a smaller one may exist: {why}")
    });
    let tries = shrunk.tries;
    match shrunk.is_smaller {
        false => format!(
            "no smaller input was found that differs like the {which}, in {tries} tries{stopped}"
        ),
        true => format!(
            "the smallest found that differs like the {which}, in {tries} tries{stopped}\n{}",
            shown_answers(&shrunk.input, "original:", &shrunk.original, &shrunk.port)
        ),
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

fn read_recording(
    path: &Path,
    commit: Option<&String>,
    original: &str,
    library: &Path,
) -> anyhow::Result<Recording> {
    let written = match commit {
        None => std::fs::read_to_string(path).map_err(|error| error.to_string()),
        Some(commit) => Committed {
            tree: Path::new("."),
            commit,
        }
        .read(path.to_str().context("--recording is not UTF-8")?)
        .map_err(|error| format!("{error:#}")),
    };
    let written = written.as_deref().map_err(String::as_str);
    usable_recording(written, path, original, library)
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

fn shown(difference: &Difference, asked: &Asked) -> String {
    let Difference {
        input_number,
        input,
        original,
        port,
    } = difference;
    let (at, wanted) = match asked.ruling_on(input) {
        Some(ruled) => (
            format!("on an input the owner ruled on (q:{})", ruled.question),
            "ruled:   ",
        ),
        None => (
            format!(
                "on line {} of the {}",
                asked.lines_before + input_number,
                asked.from
            ),
            "original:",
        ),
    };
    format!("{at}\n{}", shown_answers(input, wanted, original, port))
}

fn shown_answers(input: &str, wanted: &str, answer: &str, port: &str) -> String {
    let from = shown_from(answer, port);
    format!(
        "  input:    {}\n  {wanted} {}\n  port:     {}",
        excerpt(input, 0, VALUE_SHOWN_CHARACTERS),
        excerpt(answer, from, VALUE_SHOWN_CHARACTERS),
        excerpt(port, from, VALUE_SHOWN_CHARACTERS)
    )
}

pub fn excerpt(text: &str, from: usize, most: usize) -> String {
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
    if let Some(ruled) = asked.ruling_on(&difference.input) {
        return json!({
            "question": ruled.question,
            "input": difference.input,
            "ruled": ruled.ruled,
            "port": difference.port,
        });
    }
    json!({
        "line": asked.lines_before + difference.input_number,
        "input": difference.input,
        "original": difference.original,
        "port": difference.port,
    })
}
