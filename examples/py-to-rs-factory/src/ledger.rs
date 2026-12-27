use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::process::ExitCode;

use serde::Serialize;
use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Factory, Hand, Run, SignedDuration, Stop, json};

use crate::committed::Committed;
use crate::compare::{VALUE_SHOWN_CHARACTERS, excerpt, usable_recording};
use crate::port::{found_path, recording_path, rulings_path, shown, this_factory};
use crate::port_library::{is_current, original, read_library, recordable};
use crate::record::RECORDED;
use crate::rulings_said::{RULINGS, needs_confirmation, usable_rulings};
use crate::{
    AskedAgain, AskedTwice, Bench, Case, Described, Difference, Exchanged, Library, Listed,
    Original, Raise, RaisedAt, Reanswered, Reason, Ruled, Rulings, SETTINGS, Settings, Verdict,
};

pub const LINES_OPEN: u8 = 1;
const NOT_DERIVED: u8 = 75;
const LEDGER: &str = "ledger";
const AT: &str = "at";
pub const TIP: &str = "refs/remotes/origin/main";
const SEED_DIGITS: usize = 16;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new(LEDGER)
            .about("Say of each public name of the library, and of each raise, whether its port is proven, waived by the project or still open, and why: exits 0 if no line is open, 1 if one is, 75 if there is no ledger to give")
            .long_about(format!("Say of each public name of the library, and of each raise, whether its port is proven, waived by the project or still open, and why. It is worked out from one commit each time and kept nowhere, so what was proven when it landed can be open now.\n\nA name is proven when all of this holds at the commit: its port is there, its recording is current, the original still answers as recorded, and the port gives the wanted answer to each recorded input, to each input an earlier port got wrong, and to inputs drawn from the commit's id, as many as {SETTINGS} says, so the same commit always draws the same ones. A raise is proven when the name it stands in is proven and one of the recorded inputs reached it, even if the exception was caught again. A raise in a private name may be reached through any name that is proven. Another name for a name of the library stands as that name does.\n\nA line is waived only by the project's ruling, in {RULINGS}/MODULE.NAME, which also waives each raise in that name. Every other line is open. That includes a check that gave no verdict, and a public name that is no function, such as a class or a constant: it stays open until the project waives it.\n\nA port whose function is gone from the library has no original. It is listed as such, is not open, and is never removed.\n\nExits 0 if no line is open, 1 if one is, 75 if there is no ledger to give."))
            .after_help(format!("With --json it prints one object with the fields commit and lines. Each line has name, file, line, raise (null for the line of a name, else line, column, exception and written) and standing: proven, waived (with question, words and needs_confirmation), open (with why) or no_original, whose file is the port. The words and --json give the same lines in the same order, open ones first. Recordings are read from {RECORDED}."))
            .arg(
                Arg::new(AT)
                    .long(AT)
                    .value_name("COMMIT")
                    .default_value(TIP)
                    .help("The commit to read the library, its ports, recordings and rulings from. The default is the tip of the branch ports land on as this checkout last fetched it. Edited files change nothing"),
            ),
        NOT_DERIVED,
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let at = matches.get_one::<String>(AT).context("ledger needs --at")?;
    let ledger = Ledger::at(hand.root()?, at)?;
    hand.show(&ledger.to_string(), &json!(ledger))?;
    Ok(match ledger.count(Standing::is_open) {
        0 => ExitCode::SUCCESS,
        _ => ExitCode::from(LINES_OPEN),
    })
}

pub fn derived_at(commit: &str) -> Result<Run, Stop> {
    let at = format!("--{AT}");
    Ok(Run {
        name: String::from(LEDGER),
        command: [&*this_factory()?, LEDGER, &at, commit]
            .map(String::from)
            .to_vec(),
        time_limit: SignedDuration::from_mins(60),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    })
}

#[derive(Serialize)]
struct Ledger {
    commit: String,
    lines: Vec<Line>,
}

#[derive(Serialize)]
struct Line {
    name: String,
    file: String,
    line: usize,
    raise: Option<Raise>,
    #[serde(flatten)]
    standing: Standing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "standing", rename_all = "snake_case")]
enum Standing {
    Open {
        why: String,
    },
    Waived {
        question: i64,
        words: String,
        needs_confirmation: bool,
    },
    Proven,
    NoOriginal,
}

struct Judged {
    standing: Standing,
    reached: Result<BTreeSet<RaisedAt>, String>,
}

struct Tip<'a> {
    committed: Committed<'a>,
    settings: Settings,
    sources: &'a Path,
    library: Library,
    bench: Bench,
    seed: u64,
    files_that_raise: BTreeSet<String>,
}

impl Standing {
    fn open(why: &str) -> Standing {
        let lines: Vec<&str> = why.lines().map(str::trim).collect();
        Standing::Open {
            why: lines.join(" | "),
        }
    }

    fn is_open(&self) -> bool {
        matches!(self, Standing::Open { .. })
    }

    fn is_waived(&self) -> bool {
        matches!(self, Standing::Waived { .. })
    }

    fn has_no_original(&self) -> bool {
        *self == Standing::NoOriginal
    }

    fn is_proven(&self) -> bool {
        *self == Standing::Proven
    }

    fn open_first(&self) -> usize {
        match self {
            Standing::Open { .. } => 0,
            Standing::NoOriginal => 1,
            Standing::Waived { .. } => 2,
            Standing::Proven => 3,
        }
    }
}

impl Judged {
    fn without_a_proof(standing: Standing) -> Judged {
        Judged {
            standing,
            reached: Ok(BTreeSet::new()),
        }
    }

    fn reached(&self, raise: &RaisedAt) -> bool {
        self.standing.is_proven() && self.reached.as_ref().is_ok_and(|all| all.contains(raise))
    }
}

impl Ledger {
    fn at(root: &Path, commit: &str) -> anyhow::Result<Ledger> {
        let named = Committed { tree: root, commit };
        let id = named.git(&["rev-parse", "--verify", &format!("{commit}^{{commit}}")])?;
        let commit = id.trim();
        let committed = Committed { tree: root, commit };
        let scratch = tempfile::tempdir()?;
        let settings = Settings::committed(&committed)?;
        let sources = settings.unpack(&committed, scratch.path())?;
        let bench = settings.bench();
        let (listing, library) = read_library(&sources, &bench)?;
        let names: Vec<&Listed> = listing.names().collect();
        let tip = Tip {
            committed,
            settings,
            sources: &sources,
            library,
            bench,
            seed: seed_of(commit)?,
            files_that_raise: names
                .iter()
                .filter(|listed| !listed.raises.is_empty())
                .map(|listed| listed.file.clone())
                .collect(),
        };
        Ok(Ledger {
            commit: String::from(commit),
            lines: tip.lines(&names)?,
        })
    }

    fn count(&self, stands: fn(&Standing) -> bool) -> usize {
        let lines = self.lines.iter();
        lines.filter(|line| stands(&line.standing)).count()
    }
}

fn seed_of(commit: &str) -> anyhow::Result<u64> {
    let digits = commit.get(..SEED_DIGITS).unwrap_or(commit);
    u64::from_str_radix(digits, 16).with_context(|| format!("{commit} is not a commit's id"))
}

impl Tip<'_> {
    fn lines(&self, names: &[&Listed]) -> anyhow::Result<Vec<Line>> {
        let mut judged: BTreeMap<&str, Judged> = BTreeMap::new();
        for listed in names {
            let judgement = self.judge(listed, &judged);
            judged.insert(&listed.name, judgement);
        }
        let public = names.iter().filter(|listed| listed.public);
        let offered: BTreeSet<&str> = public
            .flat_map(|listed| [Some(listed.name.as_str()), other_name_for(listed)])
            .flatten()
            .collect();
        let mut lines = Vec::new();
        for listed in names {
            let Some(own) = judged.get(listed.name.as_str()) else {
                continue;
            };
            let line = |line: usize, raise: Option<&Raise>, standing: Standing| Line {
                name: original(&listed.name),
                file: listed.file.clone(),
                line,
                raise: raise.cloned(),
                standing,
            };
            if listed.public {
                lines.push(line(listed.line, None, own.standing.clone()));
            }
            for raise in &listed.raises {
                let at = RaisedAt {
                    file: listed.file.clone(),
                    line: raise.line,
                    column: raise.column,
                };
                let standing = match offered.contains(listed.name.as_str()) {
                    true => of_a_raise(own, &at),
                    false => of_a_private_raise(own, &at, judged.values()),
                };
                lines.push(line(raise.line, Some(raise), standing));
            }
        }
        lines.extend(self.ports_without_an_original(names)?);
        lines.sort_by_key(|line| line.standing.open_first());
        Ok(lines)
    }

    fn ports_without_an_original(&self, names: &[&Listed]) -> anyhow::Result<Vec<Line>> {
        let functions = self.library.functions.iter().map(Described::original);
        let originals: BTreeSet<String> = names
            .iter()
            .map(|listed| original(&listed.name))
            .chain(functions)
            .collect();
        let ports = self.committed.files_in(&self.settings.ports)?;
        Ok(ports
            .into_iter()
            .filter_map(|file| {
                let name = self.settings.original_of_port(&file)?;
                (!originals.contains(&name)).then_some(Line {
                    name,
                    file,
                    line: 1,
                    raise: None,
                    standing: Standing::NoOriginal,
                })
            })
            .collect())
    }

    fn judge(&self, listed: &Listed, judged: &BTreeMap<&str, Judged>) -> Judged {
        let name = original(&listed.name);
        let rulings = match self.rulings(&name) {
            Ok(rulings) => rulings,
            Err(why) => return Judged::without_a_proof(Standing::open(&why)),
        };
        if let Some(waiver) = rulings.waiver() {
            let is_a_function = self
                .library
                .functions
                .iter()
                .any(|described| described.original() == name);
            return Judged::without_a_proof(Standing::Waived {
                question: waiver.question,
                words: waiver.words.clone(),
                needs_confirmation: is_a_function
                    && waiver.needs_confirmation(&name, &self.library),
            });
        }
        if let Some(target) = other_name_for(listed)
            && let Some(target_judged) = judged.get(target)
        {
            return Judged::without_a_proof(match &target_judged.standing {
                Standing::Open { .. } => {
                    Standing::open(&format!("it is another name for {target}, which is open"))
                }
                settled => settled.clone(),
            });
        }
        match self.prove(listed, &name, &rulings) {
            Ok(reached) => Judged {
                standing: Standing::Proven,
                reached,
            },
            Err(why) => Judged::without_a_proof(Standing::open(&why)),
        }
    }

    fn rulings(&self, name: &str) -> Result<Rulings, String> {
        let path = rulings_path(name);
        self.committed
            .read_if_there(&path)
            .and_then(|written| usable_rulings(written, &path, name))
            .map_err(shown)
    }

    fn prove(
        &self,
        listed: &Listed,
        name: &str,
        rulings: &Rulings,
    ) -> Result<Result<BTreeSet<RaisedAt>, String>, String> {
        let described = recordable(listed, name, &self.library)?;
        let path = recording_path(name);
        let written = self
            .committed
            .read_if_there(&path)
            .map_err(shown)?
            .ok_or_else(|| format!("it is not recorded: there is no {path}"))?;
        is_current(&Ok(written.clone()), name, &self.library)
            .map_err(|why| format!("it has no current recording: {why}"))?;
        let recording =
            usable_recording(Ok(&written), Path::new(&path), name, None).map_err(shown)?;
        let port_at = self.settings.port_path(name);
        let code = self
            .committed
            .read_if_there(&port_at)
            .map_err(shown)?
            .ok_or_else(|| format!("no port has landed: there is no {port_at}"))?;

        let original = Original {
            library: self.sources,
            module: &described.module,
            function: &described.name,
        };
        let again = self.bench.ask_again(&original, &recording.cases);
        still_as_recorded(&again.map_err(no_verdict)?)?;

        let mut wanted = rulings.over_and_beyond(recording.cases.clone()).cases;
        let drawn = described.drawn_inputs(self.seed, self.bench.inputs_drawn)?;
        for inputs in self.found(name)?.into_iter().chain([drawn]) {
            let asked = self.bench.ask_twice(&original, &inputs);
            let AskedTwice { cases, unstable } = asked.map_err(no_verdict)?;
            if cases.is_empty() {
                return Err(no_verdict(format!(
                    "asked twice, the original answered {unstable} of {} inputs differently, and none the same but with exceptions",
                    inputs.len()
                )));
            }
            let Ruled { cases, .. } = rulings.over(cases);
            wanted.extend(cases);
        }
        self.compare(&described.name, &code, wanted)?;
        let mut files = described.files.keys();
        if !files.any(|file| self.files_that_raise.contains(file)) {
            return Ok(Ok(BTreeSet::new()));
        }
        Ok(self
            .bench
            .raises_reached(&original, &recording.cases)
            .map_err(no_verdict))
    }

    fn found(&self, name: &str) -> Result<Option<Vec<Vec<Exchanged>>>, String> {
        let path = found_path(name);
        let Some(written) = self.committed.read_if_there(&path).map_err(shown)? else {
            return Ok(None);
        };
        let inputs: Vec<Vec<Exchanged>> = written
            .lines()
            .enumerate()
            .map(|(at, line)| {
                Case::read(line).map(|case| case.input).ok_or_else(|| {
                    format!("line {} of {path} is not an input and its answer", at + 1)
                })
            })
            .collect::<Result<_, _>>()?;
        Ok((!inputs.is_empty()).then_some(inputs))
    }

    fn compare(&self, function: &str, code: &str, wanted: Vec<Case>) -> Result<(), String> {
        let scratch = self.bench.scratch().map_err(no_verdict)?;
        let port = scratch.path().join("port.rs");
        std::fs::write(&port, code).map_err(|error| no_verdict(error.to_string()))?;
        match self.bench.judge_as_recorded(function, &port, wanted) {
            Verdict::Same => Ok(()),
            Verdict::Different {
                first,
                later,
                asked,
            } => Err(wrong_on(&first, later.len() + 1, asked)),
            Verdict::DoesNotBuild { output } => Err(format!(
                "its port does not compile: {}",
                output.lines().next().unwrap_or_default()
            )),
            Verdict::NoPort => Err(no_verdict(String::from("its port was not there to ask"))),
            Verdict::CouldNotRun { why } => Err(no_verdict(why)),
        }
    }
}

fn other_name_for(listed: &Listed) -> Option<&str> {
    match listed.reasons.as_slice() {
        [Reason::OtherNameFor { name }] => Some(name),
        _ => None,
    }
}

fn of_a_raise(own: &Judged, raise: &RaisedAt) -> Standing {
    match (&own.standing, &own.reached) {
        (Standing::Open { .. }, _) => Standing::open("the name it stands in is open"),
        (Standing::Waived { .. } | Standing::NoOriginal, _) => own.standing.clone(),
        (Standing::Proven, Ok(reached)) if reached.contains(raise) => Standing::Proven,
        (Standing::Proven, Ok(_)) => Standing::open("no recorded input reached it"),
        (Standing::Proven, Err(why)) => Standing::open(&format!(
            "whether a recorded input reached it is not known: {why}"
        )),
    }
}

fn of_a_private_raise<'a>(
    own: &Judged,
    raise: &RaisedAt,
    mut judged: impl Iterator<Item = &'a Judged>,
) -> Standing {
    if own.standing.is_waived() {
        return own.standing.clone();
    }
    match judged.any(|other| other.reached(raise)) {
        true => Standing::Proven,
        false => Standing::open("no recorded input of a name that is proven reached it"),
    }
}

fn no_verdict(why: String) -> String {
    format!("no verdict: {why}")
}

fn still_as_recorded(again: &AskedAgain) -> Result<(), String> {
    let (inputs, how) = match again {
        AskedAgain::AsRecorded => return Ok(()),
        AskedAgain::Changed(inputs) => (inputs, "no longer answers as recorded"),
        AskedAgain::Unstable(inputs) => (inputs, "answers differently from run to run"),
    };
    let first = inputs.first().map_or_else(String::new, |first| {
        let Reanswered {
            input,
            recorded,
            now,
            ..
        } = first;
        format!(
            ", as on {}, recorded as {} and now {}",
            short(input),
            short(recorded),
            short(&now.join(" or "))
        )
    });
    Err(no_verdict(format!(
        "the original {how} on {} recorded inputs{first}",
        inputs.len()
    )))
}

fn wrong_on(first: &Difference, wrong: usize, asked: usize) -> String {
    format!(
        "its port is wrong on {wrong} of the {asked} inputs asked, as on {}: it answers {}, and {} is wanted",
        short(&first.input),
        short(&first.port),
        short(&first.original)
    )
}

fn short(value: &str) -> String {
    excerpt(value, 0, VALUE_SHOWN_CHARACTERS)
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = &self.name;
        let line = match &self.raise {
            None => name.clone(),
            Some(raise) => format!("{name} {raise}"),
        };
        match &self.standing {
            Standing::Open { why } => write!(f, "open: {line}: {why}"),
            Standing::Waived {
                question,
                words,
                needs_confirmation: unconfirmed,
            } => {
                write!(
                    f,
                    "waived: {line}: by the project (q:{question}): {words:?}"
                )?;
                match unconfirmed {
                    true => write!(f, ". {}", needs_confirmation(name, *question)),
                    false => Ok(()),
                }
            }
            Standing::Proven => write!(f, "proven: {line}"),
            Standing::NoOriginal => write!(
                f,
                "no original: {line}: the library no longer defines it, and {} is left as it is",
                self.file
            ),
        }
    }
}

impl fmt::Display for Ledger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for line in &self.lines {
            writeln!(f, "{line}")?;
        }
        write!(
            f,
            "at {}: {} open, {} waived, {} proven",
            self.commit,
            self.count(Standing::is_open),
            self.count(Standing::is_waived),
            self.count(Standing::is_proven)
        )?;
        match self.count(Standing::has_no_original) {
            0 => Ok(()),
            ports => write!(f, ", {ports} without an original"),
        }
    }
}
