use std::path::{Path, PathBuf};
use std::process::ExitCode;

use py_to_rs_factory::{Bench, Changed, Library, Recording, Ruling, Rulings, Standing};
use serde::Serialize;
use wf::anyhow::{Context, bail};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, anyhow};

use crate::record::RECORDED;
use crate::rulings_said::{RULINGS, needs_confirmation};

const NOT_ALL_CURRENT: u8 = 1;
const COULD_NOT_COMPARE: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new("stale")
            .about("Say which recordings are out of date and what changed since each was made, and which of the owner's rulings need confirmation: exits 0 if every recording and ruling is current, 1 if one is not or is unknown, 75 if they could not be compared")
            .long_about("Say which recordings are out of date and what changed since each was made. The header of each file is compared with the library, python3 and input generator as they are now, and every difference is named: a library file that changed, is gone or is newly reached, a function no longer found in the library, the Python version, the Unicode version, the generator. A file that is not a whole recording is unknown. What record leaves out of a header is not compared: data files the library reads, installed packages and environment variables. A ruling needs confirmation once the source of its function is no longer what the owner ruled on, and counts until the owner rules again. It runs nothing of the library and writes no recording. Exits 0 if every recording and ruling is current, 1 if one is not or is unknown, 75 if they could not be compared.")
            .arg(
                Arg::new("library")
                    .long("library")
                    .value_name("DIR")
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("The folder the modules are imported from, as it was given to record"),
            )
            .arg(
                Arg::new("recorded")
                    .long("recorded")
                    .value_name("DIR")
                    .default_value(RECORDED)
                    .value_parser(value_parser!(PathBuf))
                    .help("The folder record wrote in. Every file under it is read as a recording"),
            )
            .arg(
                Arg::new(RULINGS)
                    .long(RULINGS)
                    .value_name("DIR")
                    .default_value(RULINGS)
                    .value_parser(value_parser!(PathBuf))
                    .help("The folder that holds the owner's rulings. If it is missing, there are none"),
            ),
        COULD_NOT_COMPARE,
        run,
    )
}

#[derive(Serialize)]
struct Compared {
    file: PathBuf,
    original: Option<String>,
    #[serde(flatten)]
    standing: Standing,
}

impl Compared {
    fn with(library: &Library, file: PathBuf) -> Compared {
        let read = std::fs::read_to_string(&file)
            .map_err(|error| error.to_string())
            .and_then(|written| Recording::read(&written));
        match read {
            Ok(recording) => Compared {
                file,
                standing: Standing::of(&recording, library),
                original: Some(recording.original),
            },
            Err(why) => Compared {
                file,
                original: None,
                standing: Standing::Unknown { why },
            },
        }
    }

    fn line(&self) -> String {
        let file = self.file.display();
        match &self.standing {
            Standing::Current => format!("current: {file}"),
            Standing::OutOfDate { reasons } => {
                let reasons: Vec<String> = reasons.iter().map(Changed::to_string).collect();
                format!("out of date: {file}: {}", reasons.join("; "))
            }
            Standing::Unknown { why } => format!("unknown: {file}: {why}"),
        }
    }
}

#[derive(Serialize)]
struct RuledOn {
    file: PathBuf,
    original: Option<String>,
    question: Option<i64>,
    #[serde(flatten)]
    standing: RulingStanding,
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(tag = "standing", rename_all = "snake_case")]
enum RulingStanding {
    Current,
    NeedsConfirmation,
    Unknown { why: String },
}

impl RuledOn {
    fn with(library: &Library, file: &Path) -> Vec<RuledOn> {
        let read = std::fs::read_to_string(file)
            .map_err(|error| error.to_string())
            .and_then(|written| Rulings::read(&written));
        match read {
            Ok(Rulings { function, rulings }) => {
                let of = |ruling: &Ruling| RuledOn {
                    file: file.to_owned(),
                    question: Some(ruling.question),
                    standing: match ruling.needs_confirmation(&function, library) {
                        true => RulingStanding::NeedsConfirmation,
                        false => RulingStanding::Current,
                    },
                    original: Some(function.clone()),
                };
                rulings.iter().map(of).collect()
            }
            Err(why) => vec![RuledOn {
                file: file.to_owned(),
                original: None,
                question: None,
                standing: RulingStanding::Unknown { why },
            }],
        }
    }

    fn line(&self) -> String {
        let file = self.file.display();
        match (&self.standing, &self.original, self.question) {
            (RulingStanding::NeedsConfirmation, Some(original), Some(question)) => {
                format!("{file}: {}", needs_confirmation(original, question))
            }
            (RulingStanding::Unknown { why }, ..) => format!("unknown: {file}: {why}"),
            (_, _, question) => format!(
                "current: {file}: the ruling on q:{}",
                question.unwrap_or_default()
            ),
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Row {
    Recorded(Compared),
    Ruled(RuledOn),
}

impl Row {
    fn line(&self) -> String {
        match self {
            Row::Recorded(compared) => compared.line(),
            Row::Ruled(ruled) => ruled.line(),
        }
    }

    fn is_current(&self) -> bool {
        match self {
            Row::Recorded(compared) => compared.standing == Standing::Current,
            Row::Ruled(ruled) => ruled.standing == RulingStanding::Current,
        }
    }
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let path = |name: &str| {
        matches
            .get_one::<PathBuf>(name)
            .with_context(|| format!("stale needs --{name}"))
    };
    let folder = path("recorded")?;
    let mut files = files_under(folder)?;
    files.sort();
    if files.is_empty() {
        bail!(
            "{} holds no recording: is --recorded the folder record wrote in?",
            folder.display()
        );
    }
    let library = Bench::default()
        .describe_what_parses(path("library")?)
        .map_err(anyhow::Error::msg)?;
    let folder = path(RULINGS)?;
    let mut ruled = match folder.try_exists()? {
        true => files_under(folder)?,
        false => Vec::new(),
    };
    ruled.sort();
    let recorded = files
        .into_iter()
        .map(|file| Row::Recorded(Compared::with(&library, file)));
    let ruled = ruled
        .iter()
        .flat_map(|file| RuledOn::with(&library, file))
        .map(Row::Ruled);
    let rows: Vec<Row> = recorded.chain(ruled).collect();
    hand.show_rows(&rows, Row::line)?;
    let all_current = rows.iter().all(Row::is_current);
    Ok(match all_current {
        true => ExitCode::SUCCESS,
        false => ExitCode::from(NOT_ALL_CURRENT),
    })
}

fn files_under(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let shown = || folder.display().to_string();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder).with_context(shown)? {
        let entry = entry.with_context(shown)?;
        match entry.file_type().with_context(shown)?.is_dir() {
            true => files.extend(files_under(&entry.path())?),
            false => files.push(entry.path()),
        }
    }
    Ok(files)
}
