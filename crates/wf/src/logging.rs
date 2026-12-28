use std::io::{ErrorKind, IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::Context;
use tracing::Level;
use tracing_subscriber::filter::{FilterExt, LevelFilter, filter_fn};
use tracing_subscriber::layer::{Filter, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, fmt};

use crate::checkout_files::SurelyFound;
use crate::no_state::{ChosenBy, StateDirFound};
use crate::steps::Steps;

pub const STATE_DIR_NAME: &str = ".wf";
pub const LOG_FILE: &str = "log.db";
pub const IGNORE_FILE: &str = ".gitignore";
pub(crate) const FIND_HARNESS: &str = include_str!("install/find_harness.sh");
static SERVING_SUPERPROJECT: OnceLock<PathBuf> = OnceLock::new();
const READABLE_BY_ALL: u32 = 0o644;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verbosity {
    pub verbose: u8,
    pub quiet: bool,
}

const COMMANDS_WHOSE_OUTPUT_FILE_IS_READ: [&str; 4] = ["lane", "lander", "stack-lander", "keep"];

const COMMANDS_THAT_SHOW_STEPS_ON_A_TERMINAL: [&str; 2] = ["lane", "lander"];

const EVENTS_THAT_SAY_WHY_A_COMMAND_WAITS: [&str; 3] = [
    jobs::WAITS_FOR_ROOM_EVENT,
    "up.waiting",
    "gh.waits_out_rate_limit",
];

const WARNINGS_ONLY_THE_STEPS_SHOW: &[&str] =
    &["lane.take_failed", "take.queued_issue_passed_over"];

impl Verbosity {
    pub fn stderr_level(self, command: &str) -> LevelFilter {
        match (self.quiet, self.verbose) {
            (true, _) => LevelFilter::WARN,
            (false, 0) if COMMANDS_WHOSE_OUTPUT_FILE_IS_READ.contains(&command) => {
                LevelFilter::INFO
            }
            (false, 0) => LevelFilter::WARN,
            (false, 1) => LevelFilter::INFO,
            (false, 2) => LevelFilter::DEBUG,
            (false, _) => LevelFilter::TRACE,
        }
    }

    fn shows_steps(self, command: &str, stderr_is_a_terminal: bool) -> bool {
        stderr_is_a_terminal
            && !self.quiet
            && self.verbose == 0
            && COMMANDS_THAT_SHOW_STEPS_ON_A_TERMINAL.contains(&command)
    }

    fn stderr_filter<S>(self, command: &str) -> impl Filter<S> + use<S> {
        self.stderr_level(command).or(filter_fn(move |event| {
            !self.quiet
                && *event.level() <= Level::INFO
                && EVENTS_THAT_SAY_WHY_A_COMMAND_WAITS.contains(&event.name())
        }))
    }

    fn filter_beside_the_steps<S>(
        self,
        command: &str,
        shows_steps: bool,
    ) -> impl Filter<S> + use<S> {
        let beside_the_steps = Verbosity {
            quiet: self.quiet || shows_steps,
            ..self
        };
        beside_the_steps
            .stderr_filter(command)
            .and(filter_fn(move |event| {
                !shows_steps || !WARNINGS_ONLY_THE_STEPS_SHOW.contains(&event.name())
            }))
    }
}

pub fn create_state_dir(dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create the state directory {}", dir.display()))?;
    if let Err(error) = keep_out_of_git(dir) {
        crate::output::state_dir_not_ignored(&dir.join(IGNORE_FILE), &error);
    }
    Ok(())
}

fn keep_out_of_git(dir: &Path) -> std::io::Result<()> {
    let is_there = |name: &str| dir.join(name).symlink_metadata().is_ok();
    let is_the_top_of_a_checkout = is_there(".git");
    if is_the_top_of_a_checkout || is_there(IGNORE_FILE) {
        return Ok(());
    }
    let mut whole = tempfile::Builder::new()
        .prefix(IGNORE_FILE)
        .permissions(std::fs::Permissions::from_mode(READABLE_BY_ALL))
        .tempfile_in(dir)?;
    whole.write_all(lane::IGNORES_ITSELF_AND_ALL_IT_HOLDS.as_bytes())?;
    match whole.persist_noclobber(dir.join(IGNORE_FILE)) {
        Err(error) if error.error.kind() != ErrorKind::AlreadyExists => Err(error.error),
        _ => Ok(()),
    }
}

pub fn state_dir(flag_or_env: Option<&Path>) -> anyhow::Result<PathBuf> {
    find_state_dir(flag_or_env).map(|found| found.dir)
}

pub fn find_state_dir(flag_or_env: Option<&Path>) -> anyhow::Result<StateDirFound> {
    if let Some(dir) = flag_or_env {
        let variable = std::env::var_os(lane::WF_STATE_DIR);
        return Ok(StateDirFound {
            dir: dir.to_path_buf(),
            chosen_by: ChosenBy::who_gave(dir, variable.as_deref()),
        });
    }
    let in_main = |dir| StateDirFound {
        dir,
        chosen_by: ChosenBy::MainCheckout,
    };
    if let Some(dir) = SurelyFound::here().and_then(|found| found.state_dir()) {
        return Ok(in_main(dir));
    }
    match main_checkout() {
        Ok(top) => Ok(in_main(top.join(STATE_DIR_NAME))),
        Err(NoMainCheckout::NotInCheckout) => Ok(StateDirFound {
            dir: std::env::current_dir()
                .context("cannot read the current directory")?
                .join(STATE_DIR_NAME),
            chosen_by: ChosenBy::CurrentDirectory,
        }),
        Err(unrecorded) => Err(unrecorded).context("cannot find the state directory, which defaults to .wf at the top of the main checkout: pass --state-dir to name it"),
    }
}

const STATE_DIR_LIMIT: Duration = Duration::from_secs(2);

pub fn find_state_dir_in_time(flag_or_env: Option<&Path>) -> anyhow::Result<StateDirFound> {
    let given = flag_or_env.map(Path::to_path_buf);
    let asked = crate::status::within(STATE_DIR_LIMIT, move || find_state_dir(given.as_deref()));
    match asked {
        Some(found) => found,
        None => std::env::current_dir()
            .ok()
            .filter(|_| std::env::var_os("GIT_DIR").is_none())
            .and_then(|from| state_dir_without_git(serving_superproject().unwrap_or(&from)))
            .map(|dir| StateDirFound {
                dir,
                chosen_by: ChosenBy::MainCheckout,
            })
            .with_context(|| {
                format!("git gave no answer within {STATE_DIR_LIMIT:?}, and no checkout around this directory holds a state directory: pass --state-dir to name it")
            }),
    }
}

fn state_dir_without_git(from: &Path) -> Option<PathBuf> {
    let git = from
        .ancestors()
        .find(|dir| os::has_checkout(dir))?
        .join(".git");
    let store = if git.is_dir() {
        git
    } else {
        let text = std::fs::read_to_string(&git).ok()?;
        let own = git.parent()?.join(text.strip_prefix("gitdir:")?.trim());
        let common = std::fs::read_to_string(own.join("commondir")).ok()?;
        std::fs::canonicalize(own.join(common.trim())).ok()?
    };
    let main = store.parent().filter(|_| store.ends_with(".git"))?;
    Some(main.join(STATE_DIR_NAME)).filter(|dir| dir.is_dir())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoMainCheckout {
    #[error("this directory is not in a git checkout")]
    NotInCheckout,
    #[error(
        "this is a linked worktree of {}, and git does not record where that repository's main checkout is, as after git init --separate-git-dir or in a bare repository: run it from the main checkout",
        store.display()
    )]
    Unrecorded { store: PathBuf },
    #[error("{0}")]
    GitTooOld(GitTooOld),
}

const OLDEST_GIT: (u32, u32) = (2, 36);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "this machine's git is {found}, and wf needs git {}.{} or newer: install a newer git, then run this again",
    OLDEST_GIT.0,
    OLDEST_GIT.1
)]
pub struct GitTooOld {
    found: String,
}

impl GitTooOld {
    pub(crate) fn in_checkout(dir: &Path) -> Option<GitTooOld> {
        git_lines(dir, &["rev-parse", "--git-dir"])?;
        GitTooOld::said_by(git_lines(dir, &["--version"])?.first()?)
    }

    fn said_by(answer: &str) -> Option<GitTooOld> {
        let found = answer.strip_prefix("git version ")?.split(' ').next()?;
        let mut numbers = found.split('.').map_while(|part| part.parse::<u32>().ok());
        let version = (numbers.next()?, numbers.next()?);
        (version < OLDEST_GIT).then(|| GitTooOld {
            found: found.to_owned(),
        })
    }
}

impl NoMainCheckout {
    fn unless_git_is_too_old(self, dir: &Path) -> NoMainCheckout {
        GitTooOld::in_checkout(dir).map_or(self, NoMainCheckout::GitTooOld)
    }
}

pub fn main_checkout() -> Result<PathBuf, NoMainCheckout> {
    main_checkout_of(serving_superproject().unwrap_or(Path::new(".")))
}

pub fn main_checkout_of(dir: &Path) -> Result<PathBuf, NoMainCheckout> {
    let outside = || NoMainCheckout::NotInCheckout.unless_git_is_too_old(dir);
    let asked = git_lines(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-toplevel",
        ],
    )
    .ok_or_else(outside)?;
    let [own, common, top] = asked.as_slice() else {
        return Err(outside());
    };
    if own == common {
        return Ok(PathBuf::from(top));
    }
    let store = PathBuf::from(common);
    listed_worktrees(dir)
        .and_then(|listed| first_worktree(&listed))
        .filter(|main| *main != store && holds_its_files(main))
        .ok_or_else(|| NoMainCheckout::Unrecorded { store }.unless_git_is_too_old(dir))
}

fn holds_its_files(checkout: &Path) -> bool {
    let Some(tracked) = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(checkout)
        .output()
        .ok()
        .filter(|output| output.status.success())
    else {
        return false;
    };
    let mut paths = tracked
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .peekable();
    paths.peek().is_none()
        || paths.any(|path| {
            use std::os::unix::ffi::OsStrExt;
            checkout
                .join(std::ffi::OsStr::from_bytes(path))
                .symlink_metadata()
                .is_ok()
        })
}

fn listed_worktrees(dir: &Path) -> Option<Vec<ListedWorktree>> {
    Command::new("git")
        .args(["worktree", "list", "--porcelain", "-z"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| parse_worktrees(&output.stdout))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListedWorktree {
    path: PathBuf,
    bare: bool,
}

fn parse_worktrees(porcelain: &[u8]) -> Vec<ListedWorktree> {
    use std::os::unix::ffi::OsStrExt;
    let mut listed: Vec<ListedWorktree> = Vec::new();
    for field in porcelain.split(|byte| *byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            listed.push(ListedWorktree {
                path: PathBuf::from(std::ffi::OsStr::from_bytes(path)),
                bare: false,
            });
        } else if field == b"bare"
            && let Some(last) = listed.last_mut()
        {
            last.bare = true;
        }
    }
    listed
}

fn first_worktree(listed: &[ListedWorktree]) -> Option<PathBuf> {
    listed
        .first()
        .filter(|first| !first.bare)
        .map(|first| first.path.clone())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryMain {
    Checkout(PathBuf),
    Bare,
    Unrecorded { store: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktrees {
    pub main: RepositoryMain,
    pub linked: Vec<PathBuf>,
}

pub fn worktrees_of(checkout: &Path) -> Result<Worktrees, NoMainCheckout> {
    let main = main_checkout_of(checkout);
    let listed = listed_worktrees(checkout)
        .ok_or_else(|| NoMainCheckout::NotInCheckout.unless_git_is_too_old(checkout))?;
    let bare = listed.first().is_some_and(|first| first.bare);
    let linked: Vec<PathBuf> = listed.into_iter().skip(1).map(|tree| tree.path).collect();
    let main = match main {
        Ok(main) => RepositoryMain::Checkout(main),
        Err(NoMainCheckout::Unrecorded { .. }) if bare => RepositoryMain::Bare,
        Err(NoMainCheckout::Unrecorded { store }) => main_with_a_state_dir_around(&linked, &store)
            .map_or(
                RepositoryMain::Unrecorded { store },
                RepositoryMain::Checkout,
            ),
        Err(outside) => return Err(outside),
    };
    Ok(Worktrees { main, linked })
}

fn main_with_a_state_dir_around(linked: &[PathBuf], store: &Path) -> Option<PathBuf> {
    linked
        .iter()
        .flat_map(|tree| tree.ancestors())
        .filter(|above| above.file_name().is_some_and(|name| name == STATE_DIR_NAME))
        .filter_map(Path::parent)
        .find_map(|holder| {
            let asked = git_lines(
                holder,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-dir",
                    "--show-toplevel",
                ],
            )?;
            match asked.as_slice() {
                [own, top] if Path::new(own) == store => Some(PathBuf::from(top)),
                _ => None,
            }
        })
}

fn git_lines(dir: &Path, args: &[&str]) -> Option<Vec<String>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.lines().map(str::to_owned).collect())
}

pub(crate) fn serving_superproject() -> Option<&'static Path> {
    SERVING_SUPERPROJECT.get().map(PathBuf::as_path)
}

fn checkouts_to_search(here: &Path) -> Option<Vec<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;

    let script = format!(
        r#"{FIND_HARNESS}
top=$(pwd -P) || exit 1
list_checkout() {{ printf '%s\0' "$top"; return 1; }}
find_harness list_checkout
"#
    );
    let asked = os::RunsWithInput::default()
        .run(&os::WithInput {
            program: Path::new("sh"),
            args: &["-c".into(), script],
            dir: here,
            env: &Default::default(),
            input: &[],
            limit: STATE_DIR_LIMIT,
            stdout_kept_from_its_start: usize::MAX,
            stderr_kept_from_its_end: 0,
        })
        .ok()?;
    Some(
        asked
            .stdout
            .bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|bytes| PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
            .collect(),
    )
}

fn has_shared_harness(top: &Path, manifest: Option<&str>) -> bool {
    match manifest {
        Some(manifest) => top.join(manifest).is_file(),
        None => {
            top.join(harness_file::FILE).symlink_metadata().is_ok()
                || crate::install::Install::that_wrote_the_entry_in(top)
                    .is_some_and(|install| top.join(install.manifest).is_file())
        }
    }
}

fn superproject_without_git(manifest: Option<&str>) -> Option<PathBuf> {
    let mut found = SurelyFound::here()?;
    loop {
        found = found.superproject()?;
        if has_shared_harness(&found.top, manifest)
            || manifest.is_none() && crate::own_harness::private_file_of(&found).is_some()
        {
            return Some(found.top);
        }
    }
}

pub(crate) fn look_for_harness(manifest: Option<&str>) -> Option<String> {
    let from = std::env::current_dir().ok()?;
    let mut enclosing = from.ancestors().filter(|dir| dir.join(".git").exists());
    enclosing.nth(1)?;
    let name = manifest.map(str::to_owned);
    let searched =
        crate::status::within(STATE_DIR_LIMIT, move || search_for_harness(name.as_deref()));
    let top = match searched {
        Some(Ok(top)) => top?,
        Some(Err(missing)) => return Some(missing),
        None => superproject_without_git(manifest)?,
    };
    if !crate::cli::FactoryCli::manages_this_checkouts_harness(manifest.is_some()) {
        let _ = SERVING_SUPERPROJECT.set(top);
    }
    None
}

fn search_for_harness(manifest: Option<&str>) -> Result<Option<PathBuf>, String> {
    let Some(here) = toplevel_by_files_or_git() else {
        return Ok(None);
    };
    let has_harness = |top: &Path| {
        has_shared_harness(top, manifest)
            || manifest.is_none() && crate::own_harness::file_in(top).is_some()
    };
    if has_harness(&here) {
        return Ok(None);
    }
    let checkouts = checkouts_to_search(&here).unwrap_or_default();
    if checkouts.len() <= 1 {
        return Ok(None);
    }
    if let Some(top) = checkouts.iter().skip(1).find(|top| has_harness(top)) {
        return Ok(Some(top.clone()));
    }
    let file = manifest.unwrap_or(harness_file::FILE);
    let looked = checkouts
        .iter()
        .map(|top| top.display().to_string())
        .collect::<Vec<_>>();
    Err(format!("No {file} was found in {}", looked.join(", ")))
}

pub fn toplevel_by_files_or_git() -> Option<PathBuf> {
    SurelyFound::here().map_or_else(git_toplevel, |found| Some(found.top))
}

pub fn git_toplevel() -> Option<PathBuf> {
    if let Some(top) = serving_superproject() {
        return Some(top.to_owned());
    }
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let top = String::from_utf8(output.stdout).ok()?;
    let top = top.trim();
    if top.is_empty() {
        None
    } else {
        Some(PathBuf::from(top))
    }
}

pub fn log_path(state_dir: &Path) -> PathBuf {
    state_dir.join(LOG_FILE)
}

#[must_use = "dropping the guard flushes the log before the command has run"]
pub struct LogGuard {
    _flushes_on_drop: (),
}

static NOT_LOGGED: Mutex<Option<NotLogged>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotLogged {
    pub why: String,
    pub write_was_refused: bool,
}

fn dropped(path: &str, error: &logdb::Error) {
    crate::output::log_dropped(path, error);
    *NOT_LOGGED.lock().unwrap_or_else(PoisonError::into_inner) = Some(NotLogged {
        why: error.to_string(),
        write_was_refused: matches!(error, logdb::Error::Sqlite(error) if store::is_a_refused_write(error)),
    });
}

pub fn wait_until_logged(limit: Duration) {
    if let Some(database) = &*DATABASE.lock().unwrap_or_else(PoisonError::into_inner) {
        database.wait_for_the_writer(limit);
    }
}

pub fn not_logged_so_far(limit: Duration) -> Option<NotLogged> {
    wait_until_logged(limit);
    NOT_LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

static DATABASE: Mutex<Option<logdb::Guard>> = Mutex::new(None);

pub fn flush_the_log() {
    let mut held = DATABASE.lock().unwrap_or_else(PoisonError::into_inner);
    drop(held.take());
    drop(held);
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        flush_the_log();
    }
}

static HELD: Mutex<Option<logdb::Held>> = Mutex::new(None);

pub fn hold_until_the_log_opens(verbosity: Verbosity, command: &str) -> anyhow::Result<()> {
    let held = install_subscriber(None, (verbosity, command))?;
    *HELD.lock().unwrap_or_else(PoisonError::into_inner) = Some(held);
    Ok(())
}

pub fn init(
    state_dir: &Path,
    (verbosity, command): (Verbosity, &str),
    invocation: &str,
) -> anyhow::Result<LogGuard> {
    let held_before = HELD.lock().unwrap_or_else(PoisonError::into_inner).take();
    let held = match held_before {
        Some(held) => held,
        None => install_subscriber(Some(state_dir), (verbosity, command))?,
    };
    let path = log_path(state_dir);
    let shown = path.display().to_string();
    let opened = held.open(&path, invocation.to_owned(), move |error| {
        dropped(&shown, &error);
    });
    let database = opened
        .inspect_err(|error| dropped(&path.display().to_string(), error))
        .ok();
    *DATABASE.lock().unwrap_or_else(PoisonError::into_inner) = database;
    store::before_a_moved_store_ends(flush_the_log);
    Ok(LogGuard {
        _flushes_on_drop: (),
    })
}

fn install_subscriber(
    state_dir: Option<&Path>,
    (verbosity, command): (Verbosity, &str),
) -> anyhow::Result<logdb::Held> {
    let (database_layer, held) = logdb::hold();
    let database_layer = database_layer.hiding(logdb::Hides {
        in_a_call: lane::a_call_without_listed_words,
        in_a_reason: lane::a_reason_without_listed_words,
    });
    let stderr_is_a_terminal = std::io::stderr().is_terminal();
    let shows_steps = verbosity.shows_steps(command, stderr_is_a_terminal);
    let steps_layer = state_dir.filter(|_| shows_steps).map(|state_dir| {
        Steps::new(
            state_dir,
            std::io::stdout().is_terminal(),
            crate::output::step,
        )
    });
    let stderr_layer = fmt::layer()
        .compact()
        .with_ansi(stderr_is_a_terminal)
        .with_writer(std::io::stderr)
        .with_filter(verbosity.filter_beside_the_steps(command, shows_steps));

    tracing_subscriber::registry()
        .with(database_layer)
        .with(steps_layer)
        .with(stderr_layer)
        .try_init()
        .context("cannot install the log subscriber")?;
    Ok(held)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_git_before_the_oldest_that_works_is_named_with_the_version_to_install() {
        for old in ["2.20.1", "2.35.8", "1.9"] {
            let why = super::GitTooOld::said_by(&format!("git version {old}"))
                .unwrap()
                .to_string();
            assert!(why.contains(old) && why.contains("2.36 or newer"), "{why}");
        }
        for enough in [
            "2.36.0",
            "2.39.5 (Apple Git-154)",
            "2.54.GIT",
            "3.0.1",
            "odd",
        ] {
            let said = super::GitTooOld::said_by(&format!("git version {enough}"));
            assert_eq!(said, None, "{enough}");
        }
    }

    use std::io::Write;
    use std::sync::Mutex;

    use tracing_subscriber::filter::LevelFilter;
    use tracing_subscriber::{Layer, fmt};

    use super::Verbosity;
    use crate::steps::Steps;

    fn shown_on_stderr(verbose: u8, quiet: bool, log: impl FnOnce()) -> String {
        let dir = tempfile::tempdir().unwrap();
        let shown = dir.path().join("stderr");
        let layer = fmt::layer()
            .with_ansi(false)
            .with_writer(Mutex::new(std::fs::File::create(&shown).unwrap()))
            .with_filter(Verbosity { verbose, quiet }.stderr_filter("up"));
        test_log::captured_by(layer, log);
        std::fs::read_to_string(shown).unwrap()
    }

    #[test]
    fn why_a_command_waits_is_shown_once_without_a_flag_and_its_beats_and_other_info_are_not() {
        let log = || {
            tracing::info!(name: "job.waits_for_room", "room");
            tracing::info!(name: "up.waiting", "quiet");
            tracing::info!(name: "gh.waits_out_rate_limit", "limit");
            tracing::debug!(name: "job.waits_for_room", "beat");
            tracing::info!(name: "job.found_room", "found");
        };
        let count = |verbose, quiet| {
            let shown = shown_on_stderr(verbose, quiet, log);
            ["room", "quiet", "limit", "beat", "found"]
                .map(|said| shown.lines().filter(|line| line.ends_with(said)).count())
        };
        assert_eq!(count(0, false), [1, 1, 1, 0, 0]);
        assert_eq!(count(1, false), [1, 1, 1, 0, 1]);
        assert_eq!(count(2, false), [1, 1, 1, 1, 1]);
        assert_eq!(count(0, true), [0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_failed_look_and_a_queued_issue_passed_over_are_steps_beside_the_steps_and_warnings_without_them()
     {
        let shown = |verbosity: Verbosity, terminal: bool| {
            let dir = tempfile::tempdir().unwrap();
            let shown = dir.path().join("stderr");
            let shows_steps = verbosity.shows_steps("lane", terminal);
            let stderr = std::fs::File::create(&shown).unwrap();
            let beside = stderr.try_clone().unwrap();
            let steps = shows_steps.then(|| {
                let write = move |line: &str| writeln!(&stderr, "{line}").unwrap();
                Steps::new(dir.path(), true, write)
            });
            let layer = fmt::layer()
                .with_ansi(false)
                .without_time()
                .with_target(false)
                .with_writer(Mutex::new(beside))
                .with_filter(verbosity.filter_beside_the_steps("lane", shows_steps));
            test_log::captured_by(Layer::and_then(steps, layer), || {
                for _ in 0..2 {
                    tracing::warn!(name: "lane.take_failed", error = "signed out", "failed");
                    tracing::warn!(name: "take.queued_issue_passed_over", why = "signed out", "passed");
                    tracing::warn!(name: "lane.probe_failed", "probe");
                }
            });
            let shown = std::fs::read_to_string(shown).unwrap();
            shown
                .lines()
                .map(|line| line.trim().to_owned())
                .collect::<Vec<_>>()
        };
        let plain = Verbosity {
            verbose: 0,
            quiet: false,
        };
        let failed = r#"WARN failed error="signed out""#;
        let passed = r#"WARN passed why="signed out""#;
        assert_eq!(
            shown(plain, true),
            [
                "idle: looking for work failed: signed out",
                "passed over a queued issue: signed out",
                "WARN probe",
                "WARN probe"
            ]
        );
        for (verbosity, terminal) in [
            (plain, false),
            (
                Verbosity {
                    verbose: 1,
                    ..plain
                },
                true,
            ),
            (
                Verbosity {
                    quiet: true,
                    ..plain
                },
                true,
            ),
        ] {
            assert_eq!(
                shown(verbosity, terminal),
                [failed, passed, "WARN probe", failed, passed, "WARN probe"],
                "{verbosity:?}"
            );
        }
    }

    #[test]
    fn only_commands_whose_output_file_is_read_show_info_without_a_flag() {
        let level = |command, verbose, quiet| Verbosity { verbose, quiet }.stderr_level(command);
        for command in ["lane", "lander", "stack-lander", "keep"] {
            assert_eq!(level(command, 0, false), LevelFilter::INFO, "{command}");
        }
        for command in ["status", "tracker add", "up", "goal-lane", "factory"] {
            assert_eq!(level(command, 0, false), LevelFilter::WARN, "{command}");
        }
        for command in ["lane", "status"] {
            assert_eq!(level(command, 1, false), LevelFilter::INFO, "{command}");
            assert_eq!(level(command, 2, false), LevelFilter::DEBUG, "{command}");
            assert_eq!(level(command, 3, false), LevelFilter::TRACE, "{command}");
            assert_eq!(level(command, 0, true), LevelFilter::WARN, "{command}");
        }
    }

    #[test]
    fn only_a_lane_and_a_lander_on_a_terminal_without_a_flag_show_steps() {
        let shows = |command, verbose, quiet, terminal| {
            Verbosity { verbose, quiet }.shows_steps(command, terminal)
        };
        for command in ["lane", "lander"] {
            assert!(shows(command, 0, false, true), "{command}");
            assert!(!shows(command, 0, false, false), "{command}");
            assert!(!shows(command, 1, false, true), "{command}");
            assert!(!shows(command, 0, true, true), "{command}");
        }
        for command in ["stack-lander", "keep", "status"] {
            assert!(!shows(command, 0, false, true), "{command}");
        }
    }

    #[test]
    fn a_given_state_dir_is_created() {
        let temp = tempfile::tempdir().unwrap();
        let wanted = temp.path().join("nested").join("state");
        let found = super::find_state_dir(Some(&wanted)).unwrap();
        assert_eq!(found.dir, wanted);
        assert!(!wanted.exists());
        super::create_state_dir(&found.dir).unwrap();
        assert!(wanted.is_dir());
    }

    #[test]
    fn a_state_dir_that_is_the_top_of_a_checkout_does_not_make_git_ignore_the_checkout() {
        let temp = tempfile::tempdir().unwrap();
        git(temp.path(), &["init", "-q"]);
        super::create_state_dir(temp.path()).unwrap();
        assert!(!temp.path().join(super::IGNORE_FILE).exists());
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let ran = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    #[test]
    fn with_a_separate_git_dir_the_main_checkout_finds_itself_and_a_linked_worktree_says_git_does_not_record_it()
     {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let main = temp.join("main");
        let store = temp.join("store").join("main.git");
        let tree = temp.join("tree");
        std::fs::create_dir_all(main.join("sub")).unwrap();
        std::fs::create_dir_all(temp.join("store")).unwrap();
        git(
            &main,
            &["init", "-q", "--separate-git-dir", store.to_str().unwrap()],
        );
        git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                tree.to_str().unwrap(),
            ],
        );
        for from in [&main, &main.join("sub")] {
            assert_eq!(super::main_checkout_of(from), Ok(main.clone()), "{from:?}");
        }
        let unrecorded = super::main_checkout_of(&tree).unwrap_err();
        assert_eq!(
            unrecorded,
            super::NoMainCheckout::Unrecorded {
                store: store.clone()
            }
        );
        assert!(
            unrecorded
                .to_string()
                .ends_with("run it from the main checkout"),
            "{unrecorded}"
        );
        assert_eq!(
            super::main_checkout_of(&temp),
            Err(super::NoMainCheckout::NotInCheckout)
        );
    }

    #[test]
    fn the_main_checkout_is_found_from_itself_a_subdirectory_and_a_linked_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let main = temp.join("main");
        let tree = temp.join("tree");
        std::fs::create_dir_all(main.join("sub")).unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                tree.to_str().unwrap(),
            ],
        );
        for from in [&main, &main.join("sub"), &tree] {
            assert_eq!(super::main_checkout_of(from), Ok(main.clone()), "{from:?}");
        }
        assert_eq!(super::state_dir_without_git(&main), None);
        let state = main.join(super::STATE_DIR_NAME);
        std::fs::create_dir(&state).unwrap();
        for from in [&main, &main.join("sub"), &tree] {
            assert_eq!(
                super::state_dir_without_git(from),
                Some(state.clone()),
                "{from:?}"
            );
        }
    }

    #[test]
    fn a_separate_store_named_dot_git_is_not_taken_for_the_main_checkout_git_names_after_it() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let main = temp.join("main");
        let store = temp.join("store").join(".git");
        let tree = temp.join("tree");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(temp.join("store")).unwrap();
        std::fs::write(main.join("tracked"), "x").unwrap();
        git(
            &main,
            &["init", "-q", "--separate-git-dir", store.to_str().unwrap()],
        );
        git(&main, &["add", "tracked"]);
        git(&main, &["commit", "-q", "-m", "first"]);
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                tree.to_str().unwrap(),
            ],
        );
        assert_eq!(super::main_checkout_of(&main), Ok(main.clone()));
        assert_eq!(
            super::main_checkout_of(&tree),
            Err(super::NoMainCheckout::Unrecorded { store })
        );
    }

    #[test]
    fn a_linked_worktree_of_a_bare_repository_has_no_main_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let seed = temp.join("seed");
        let bare = temp.join("bare.git");
        let tree = temp.join("tree");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q"]);
        git(&seed, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(
            &temp,
            &[
                "clone",
                "-q",
                "--bare",
                seed.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        git(
            &bare,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                tree.to_str().unwrap(),
            ],
        );
        assert_eq!(
            super::main_checkout_of(&tree),
            Err(super::NoMainCheckout::Unrecorded { store: bare })
        );
    }

    #[test]
    fn a_bare_repository_has_no_main_checkout_in_its_worktree_list() {
        assert_eq!(
            super::first_worktree(&super::parse_worktrees(b"worktree /store/x.git\0bare\0\0worktree /trees/a\0HEAD 1\0branch refs/heads/a\0\0")),
            None
        );
        assert_eq!(
            super::first_worktree(&super::parse_worktrees(
                b"worktree /repo\0HEAD 1\0branch refs/heads/main\0\0worktree /trees/a\0bare\0\0"
            )),
            Some(std::path::PathBuf::from("/repo"))
        );
    }
}
