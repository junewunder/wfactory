mod version;

use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::OnceLock;

use anyhow::Context;
use clap::CommandFactory;
use os::Process;
use store::{Mover, Packed};

use self::version::is_newer;
use crate::cli::{FactoryCli, GIT_HOOK, UPDATE};
use crate::commands::DATABASE_FILE;
use crate::install::pinned::{
    PinnedHere, answer_in_the_servers_place, cached_program, fetches_with, is_a_version,
    this_program_is_packed_as,
};
use crate::logging::{RepositoryMain, state_dir, toplevel_by_files_or_git, worktrees_of};

const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");
const HANDED_OVER: &str = "WF_HANDED_OVER_IN_PROCESS";
const HOOK: &str = "hook";
const MCP: &str = "mcp";
const VERIFY: &str = "verify";
const DOCTOR: &str = "doctor";
const CHANGES_THE_PIN: [&str; 2] = ["write-launcher", UPDATE];
const GOES_ON_WITH_A_SERVER_OF_THIS_PROGRAM: [&str; 2] = ["--takes-over", "--review"];
const TAKES_A_VALUE: [&str; 2] = [STATE_DIR, "--by"];
const STATE_DIR: &str = "--state-dir";

static NOT_THE_PINNED_ONE: OnceLock<String> = OnceLock::new();

pub fn names_this_program() {
    Packed {
        packed_as: this_program_is_packed_as(),
        reads_formats: harness_file::READS_FORMATS,
    }
    .is_this_program();
}

pub fn told_to_a_session() -> Option<String> {
    NOT_THE_PINNED_ONE.get().cloned()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    command: Option<String>,
    state_dir: Option<PathBuf>,
    options: Vec<String>,
}

impl Asked {
    fn of(words: impl IntoIterator<Item = OsString>) -> Asked {
        let mut asked = Asked::default();
        let mut words = words.into_iter().take_while(|word| word != "--");
        while let Some(word) = words.next() {
            let text = word.to_string_lossy();
            if let Some(dir) = text
                .strip_prefix(STATE_DIR)
                .and_then(|rest| rest.strip_prefix('='))
            {
                asked.state_dir = Some(PathBuf::from(dir));
            } else if TAKES_A_VALUE.contains(&&*text) {
                let value = words.next();
                if text == STATE_DIR {
                    asked.state_dir = value.map(PathBuf::from);
                }
            } else if text.starts_with('-') {
                asked.options.push(text.into_owned());
            } else if asked.command.is_none() {
                asked.command = Some(text.into_owned());
            }
        }
        asked
    }

    fn is(&self, command: &str) -> bool {
        self.command.as_deref() == Some(command)
    }

    fn has(&self, options: &[&str]) -> bool {
        self.options.iter().any(|option| {
            let name = option.split('=').next().unwrap_or_default();
            options.contains(&name)
        })
    }

    fn is_a_hook(&self) -> bool {
        self.is(HOOK) || self.is(GIT_HOOK)
    }

    fn belongs_to_this_program(&self) -> bool {
        let Some(command) = &self.command else {
            return false;
        };
        let was_started_by_wf = || {
            FactoryCli::command()
                .find_subcommand(command)
                .is_some_and(clap::Command::is_hide_set)
        };
        self.is(VERIFY)
            || self.is("harness-anything")
            || CHANGES_THE_PIN.contains(&command.as_str())
            || (self.is("remove") && self.has(&["--machine"]))
            || (self.is(MCP) && self.has(&GOES_ON_WITH_A_SERVER_OF_THIS_PROGRAM))
            || (!self.is_a_hook() && was_started_by_wf())
    }

    fn serves_a_session(&self) -> bool {
        self.is(MCP) && !self.has(&["--install", "--help", "-h"])
    }

    fn mover(&self) -> Option<Mover> {
        let from_the_shell = std::env::var_os(lane::WF_STATE_DIR).map(PathBuf::from);
        let given = self.state_dir.clone().or(from_the_shell);
        let database = state_dir(given.as_deref()).ok()?.join(DATABASE_FILE);
        if !database.is_file() {
            return None;
        }
        store::mover_of(&database)
            .ok()
            .flatten()
            .filter(|mover| is_a_version(&mover.version))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Needed {
    Pinned(PinnedHere),
    Mover { mover: Mover, pinned: String },
}

impl Needed {
    fn of(pinned: PinnedHere, mover: Option<Mover>, format: Option<u64>) -> Needed {
        let goes_on = mover.filter(|mover| {
            let reads_the_file = format
                .zip(mover.reads_formats.as_ref())
                .is_none_or(|(format, reads)| reads.contains(&format));
            reads_the_file && is_newer(&mover.version, &pinned.version)
        });
        match goes_on {
            Some(mover) => Needed::Mover {
                mover,
                pinned: pinned.version,
            },
            None => Needed::Pinned(pinned),
        }
    }

    fn version(&self) -> &str {
        match self {
            Needed::Pinned(pinned) => &pinned.version,
            Needed::Mover { mover, .. } => &mover.version,
        }
    }

    fn packed_as(&self) -> Option<&str> {
        match self {
            Needed::Pinned(pinned) => pinned.packed_as.as_deref(),
            Needed::Mover { mover, .. } => mover.packed_as.as_deref(),
        }
    }

    fn missing(&self, top: &Path, pinned_in: Option<&Path>) -> String {
        let version = self.version();
        match (self, pinned_in) {
            (Needed::Pinned(_), _) => format!(
                "this repository pins wf {version} in its wf.sh, and that wf is not on this machine: `{}` fetches it",
                fetches_with(top)
            ),
            (Needed::Mover { pinned, .. }, Some(tree)) => format!(
                "wf {version} has moved the state of this repository, so the wf {pinned} that wf.sh pins here may not open it, and wf {version} is not on this machine: `{}` fetches it",
                fetches_with(tree)
            ),
            (Needed::Mover { mover, pinned }, None) => format!(
                "wf {version} has moved the state of this repository, so the wf {pinned} that wf.sh pins here may not open it, and wf {version} is not on this machine: `{}` installs it, to be started as `wf` and not through wf.sh",
                store::install_wf(&mover.revision)
            ),
        }
    }
}

fn tree_that_pins(version: &str, top: &Path) -> Option<(PathBuf, PinnedHere)> {
    let trees = worktrees_of(top).ok()?;
    let main = match trees.main {
        RepositoryMain::Checkout(main) => Some(main),
        RepositoryMain::Bare | RepositoryMain::Unrecorded { .. } => None,
    };
    main.into_iter().chain(trees.linked).find_map(|tree| {
        let pinned = PinnedHere::of_the_launcher_in(&tree).ok().flatten()?;
        (pinned.version == version).then_some((tree, pinned))
    })
}

fn this_process() -> String {
    let pid = std::process::id();
    let started = Process::running(pid).map(|process| process.started);
    format!("{pid} {}", started.unwrap_or_default())
}

fn was_handed_over() -> bool {
    std::env::var_os(HANDED_OVER).as_deref() == Some(OsStr::new(&this_process()))
}

fn is_this_program(program: &Path) -> bool {
    let this = os::executable()
        .ok()
        .and_then(|exe| exe.canonicalize().ok());
    this.is_some_and(|this| program.canonicalize().is_ok_and(|other| other == this))
}

fn start_in_place_of_this(program: &Path) -> anyhow::Result<ExitCode> {
    let failed = Command::new(program)
        .args(std::env::args_os().skip(1))
        .env(HANDED_OVER, this_process())
        .exec();
    Err(failed).with_context(|| format!("cannot start {}", program.display()))
}

pub fn verifying() -> bool {
    Asked::of(std::env::args_os().skip(1)).is(VERIFY)
}

pub fn hand_over() -> anyhow::Result<Option<ExitCode>> {
    let asked = Asked::of(std::env::args_os().skip(1));
    let Some(top) = toplevel_by_files_or_git() else {
        return Ok(None);
    };
    if asked.belongs_to_this_program() {
        return Ok(None);
    }
    let Some(pinned) = PinnedHere::of_the_launcher_in(&top)? else {
        return Ok(None);
    };
    let pinned_version = pinned.version.clone();
    let mover = asked.mover();
    let moved_the_state = mover
        .as_ref()
        .is_some_and(|mover| mover.version == THIS_VERSION);
    if !was_handed_over() {
        let format = std::fs::read_to_string(top.join(harness_file::FILE))
            .ok()
            .and_then(|text| harness_file::format_of(&text));
        let needed = Needed::of(pinned, mover, format);
        let mut program = needed.packed_as().and_then(cached_program);
        let mut pinned_in = None;
        if program.is_none()
            && needed.version() != THIS_VERSION
            && let Needed::Mover { mover, .. } = &needed
            && let Some((tree, pinned)) = tree_that_pins(&mover.version, &top)
        {
            program = pinned.packed_as.as_deref().and_then(cached_program);
            pinned_in = Some(tree);
        }
        match program {
            Some(program) if is_this_program(&program) => {}
            Some(program) => return start_in_place_of_this(&program).map(Some),
            None if needed.version() == THIS_VERSION => {}
            None => {
                let missing = needed.missing(&top, pinned_in.as_deref());
                if asked.command.is_none() || asked.is(DOCTOR) {
                    crate::output::step(&missing);
                    return Ok(None);
                }
                if asked.serves_a_session() {
                    crate::output::step(&missing);
                    return answer_in_the_servers_place(&format!(
                        "This repository has a harness that gives a session its checks, jobs, guides and guards, and this session has none of them: {missing}. Ask the person before you run that. A session started after it gets the tools."
                    ))
                    .map(Some);
                }
                anyhow::bail!(missing);
            }
        }
    }
    if pinned_version != THIS_VERSION {
        let why = if moved_the_state {
            ": it has moved the state of this repository, which all its worktrees share"
        } else {
            ""
        };
        let told = format!(
            "wf {THIS_VERSION} runs here and not the wf {pinned_version} that wf.sh pins{why}. This lasts until wf.sh here pins wf {THIS_VERSION} or a newer one."
        );
        if !asked.is_a_hook() {
            crate::output::step(&told);
        }
        let _ = NOT_THE_PINNED_ONE.set(told);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use store::Mover;

    use super::{Asked, Needed};
    use crate::install::pinned::PinnedHere;

    fn asked(line: &str) -> Asked {
        Asked::of(line.split(' ').map(OsString::from))
    }

    fn needed(pinned: &str, moved_by: &str, format: Option<u64>) -> String {
        let pinned = PinnedHere {
            version: pinned.to_owned(),
            packed_as: None,
        };
        let mover = Mover {
            schema: 1,
            version: moved_by.to_owned(),
            revision: String::new(),
            packed_as: None,
            reads_formats: Some(2..=3),
        };
        Needed::of(pinned, Some(mover), format).version().to_owned()
    }

    #[test]
    fn the_version_that_moved_the_state_is_needed_only_if_it_is_newer_and_reads_the_file() {
        for (pinned, moved_by, format, version) in [
            ("1.9.0", "1.10.0", Some(2), "1.10.0"),
            ("1.9.0", "1.10.0", None, "1.10.0"),
            ("1.9.0", "1.10.0", Some(1), "1.9.0"),
            ("1.9.0", "1.10.0", Some(4), "1.9.0"),
            ("1.10.0", "1.9.0", Some(2), "1.10.0"),
            ("1.9.0", "1.9.0", Some(2), "1.9.0"),
        ] {
            assert_eq!(
                needed(pinned, moved_by, format),
                version,
                "{pinned} {moved_by} {format:?}"
            );
        }
    }

    #[test]
    fn the_state_directory_and_the_command_are_found_wherever_they_stand() {
        for line in [
            "--state-dir /s --by me job list",
            "job list --state-dir=/s",
            "--json job --state-dir /s start -- wf --state-dir /other",
        ] {
            let asked = asked(line);
            assert_eq!(asked.command.as_deref(), Some("job"), "{line}");
            assert_eq!(asked.state_dir, Some(PathBuf::from("/s")), "{line}");
        }
        assert_eq!(asked("--version").command, None);
    }

    #[test]
    fn what_wf_starts_itself_and_what_raises_the_pin_stay_with_this_program() {
        for (line, stays) in [
            ("write-launcher SHA256SUMS", true),
            ("update --check", true),
            ("answer-update --after 1", true),
            ("supervise-job folder", true),
            ("mcp --takes-over=file", true),
            ("mcp", false),
            ("hook claude-code", false),
            ("status", false),
            ("doctor", false),
            ("verify", true),
            ("--json harness-anything", true),
            ("harness-anything --help", true),
            ("--version", false),
        ] {
            assert_eq!(asked(line).belongs_to_this_program(), stays, "{line}");
        }
    }
}
