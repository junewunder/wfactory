mod c;
mod job;
mod minder;
mod systemctl;
mod unit;

use std::fmt::Display;
use std::io::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;

const ASK_FOR_THE_REAL_ONE: &str =
    "a test that needs this asks for the real systemd by name (World::on_real_systemd)";

pub struct Refused {
    why: String,
    code: u8,
}

impl Refused {
    fn because(why: impl Into<String>) -> Refused {
        Refused::with_code(why, 1)
    }

    fn with_code(why: impl Into<String>, code: u8) -> Refused {
        let why = why.into();
        Refused { why, code }
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Refused {
        Refused::because(format!("the stand-in for systemd failed: {error}"))
    }
}

pub struct Manager {
    owner: i32,
    environment: Vec<String>,
}

impl Manager {
    fn read() -> Result<Manager, Refused> {
        let path = here().join("manager");
        let cannot = |why: &dyn Display| {
            Refused::because(format!(
                "the stand-in for systemd cannot read {}, which StandIn::install writes: {why}",
                path.display()
            ))
        };
        let text = std::fs::read_to_string(&path).map_err(|error| cannot(&error))?;
        let mut entries = text.split('\0').map(String::from);
        let owner = entries.next().unwrap_or_default();
        Ok(Manager {
            owner: owner.parse().map_err(|error| cannot(&error))?,
            environment: entries.collect(),
        })
    }
}

fn called_as() -> &'static PathBuf {
    static CALLED_AS: OnceLock<PathBuf> = OnceLock::new();
    CALLED_AS.get_or_init(|| {
        let program = c::started_as();
        std::path::absolute(&program).unwrap_or_else(|_| program.into())
    })
}

fn here() -> PathBuf {
    called_as().parent().map(PathBuf::from).unwrap_or_default()
}

fn answers() -> Result<(), Refused> {
    let arguments = std::env::args_os()
        .skip(1)
        .map(|word| word.into_string())
        .collect::<Result<Vec<String>, _>>()
        .map_err(|word| {
            Refused::because(format!(
                "the stand-in for systemd reads UTF-8 only, not {word:?}: {ASK_FOR_THE_REAL_ONE}"
            ))
        })?;
    let manager = Manager::read()?;
    match called_as().file_name().and_then(|name| name.to_str()) {
        Some("systemd-run") => minder::start(&manager, &arguments),
        Some("systemctl") => systemctl::answers(&manager, &arguments),
        _ => Err(Refused::because(format!(
            "the stand-in for systemd is systemctl or systemd-run, not {}",
            called_as().display()
        ))),
    }
}

fn main() -> ExitCode {
    match answers() {
        Ok(()) => ExitCode::SUCCESS,
        Err(refused) => {
            eprintln!("{}", refused.why);
            ExitCode::from(refused.code)
        }
    }
}
