mod apps;
pub(crate) mod asks;
mod before;
mod codex_entry;
mod crate_for_the_file;
mod git_hooks;
mod hooks;
mod json_in_place;
mod mcp_entry;
pub(crate) mod pinned;
mod private_entries;
mod taken_out;
mod toml_in_place;
mod whose;

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use anyhow::Context;
use machines::Machine;
use machines::stand_in::{Event, State};
use os::is_same_folder;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::checkout_files::SurelyFound;
use crate::logging::NoMainCheckout;
use crate::mcp::{METHOD_NOT_FOUND, PROTOCOL_VERSIONS};
use crate::no_state::NO_STATE_EXIT;
use crate::output::Render;
use crate::own_build::FailedBuild;
pub use apps::AppInstalled;
pub(crate) use apps::a_persons_own_folders;
pub use asks::Asks;
pub(crate) use before::BeforeInstall;
pub use codex_entry::{CODEX_FOLDER, CodexDrift, CodexInstalled};
pub(crate) use crate_for_the_file::write_crate_for_the_file;
pub(crate) use hooks::{CLAUDE_SETTINGS, HooksFound, have_claude_ask};
pub(crate) use json_in_place::newline_of;
pub(crate) use mcp_entry::session_entry;
pub(crate) use pinned::{PINNED_LAUNCHER, Pinned, PinnedServer, write_pinned_launcher};
pub use private_entries::OwnApp;
pub(crate) use private_entries::{
    Edit, OwnSettings, PrivateLauncher, PrivateServer, SkillFile, text_of, write_launcher,
};
pub(crate) use taken_out::{TakenOut, What, take_out_of_a_checkout};
pub(crate) use whose::withheld_from_a_session;
pub use whose::without_a_sign_in;

pub const MCP_JSON: &str = ".mcp.json";
pub const MCP_SERVER: &str = "wf";
pub const SHIM_DIR: &str = ".local/bin";
pub const SHIM_MARK: &str = "# a wf factory's shim, written by its install command:";
pub const LAUNCHER: &str = "mcp.sh";
pub const LAUNCHER_MARK: &str = "# a wf factory's MCP launcher, written by its mcp --install:";
pub const HOOK_LAUNCHER: &str = "hook.sh";
pub const HOOK_LAUNCHER_MARK: &str =
    "# a wf factory's hook launcher, written by its mcp --install:";
const BUILD_LOCK: &str = "wf-build/lock";
pub(crate) const BUILD_AGAIN_TOOL: &str = "build_harness";

pub(crate) fn is_a_launcher_wf_wrote(text: &str) -> bool {
    text.lines().nth(1).is_some_and(|line| {
        [
            LAUNCHER_MARK,
            HOOK_LAUNCHER_MARK,
            pinned::PINNED_LAUNCHER_MARK,
        ]
        .iter()
        .any(|mark| line.starts_with(mark))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Starts {
    ByLaunchers,
    OnThePath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    starts: Starts,
    pub name: String,
    pub manifest: String,
    pub bin: String,
    pub remote: String,
    pub code_also_on: BTreeSet<String>,
    pub codex_homes: Vec<PathBuf>,
    pub own_app_folders: Vec<PathBuf>,
    pub job_variables: Vec<String>,
    pub personal_variables: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum App {
    Codex,
    Cursor,
    #[value(name = "opencode")]
    OpenCode,
    Gemini,
}

struct Plans {
    server: Vec<Planned>,
    hooks: Vec<Planned>,
    codex: Option<Planned>,
    codex_hooks: Option<Planned>,
    apps: Vec<apps::PlannedFor>,
}

fn plain(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

impl Install {
    pub fn new(name: &str, manifest: &str, bin: &str) -> anyhow::Result<Install> {
        if !plain(name) || name.contains('/') {
            anyhow::bail!(
                "the factory's name {name:?} is its command's name, so install writes ~/.local/bin/{name}: give Factory::new a name of letters, digits, '-', '_' and '.'"
            );
        }
        let relative = Path::new(manifest);
        if !plain(manifest)
            || relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || relative.file_name().is_none_or(|file| file != "Cargo.toml")
        {
            anyhow::bail!(
                "the factory's manifest {manifest:?} must be its Cargo.toml relative to the repo's top, such as harness/Cargo.toml, in letters, digits, '-', '_', '.' and '/', with no '..': pass that to .built_from()"
            );
        }
        if !plain(bin) || bin.contains('/') {
            anyhow::bail!(
                "the factory's binary is named {bin:?}, which the shim cannot pass to cargo run --bin: name the binary in letters, digits, '-', '_' and '.'"
            );
        }
        Ok(Install {
            starts: Starts::ByLaunchers,
            name: name.to_owned(),
            manifest: manifest.to_owned(),
            bin: bin.to_owned(),
            remote: String::from("origin"),
            code_also_on: BTreeSet::new(),
            codex_homes: Vec::new(),
            own_app_folders: Vec::new(),
            job_variables: Vec::new(),
            personal_variables: Vec::new(),
        })
    }

    pub fn on_the_path(program: &str) -> anyhow::Result<Install> {
        if !plain(program) || program.contains('/') {
            anyhow::bail!(
                "the program is named {program:?}, which a hook's line cannot start from the PATH: give installed_as the name a person types, in letters, digits, '-', '_' and '.'"
            );
        }
        Ok(Install {
            starts: Starts::OnThePath,
            ..Install::new(program, "Cargo.toml", program)?
        })
    }

    pub(crate) fn is_on_the_path(&self) -> bool {
        self.starts == Starts::OnThePath
    }

    pub(crate) fn has_its_crate_in(&self, top: &Path) -> bool {
        !self.is_on_the_path() && top.join(&self.manifest).is_file()
    }

    pub(crate) fn may_write_in(&self, top: &Path) -> bool {
        self.is_on_the_path() || self.has_its_crate_in(top)
    }

    fn started_by(&self, launcher: PathBuf) -> PathBuf {
        match self.starts {
            Starts::ByLaunchers => launcher,
            Starts::OnThePath => PathBuf::from(&self.name),
        }
    }

    pub(crate) fn server_is_started_by(&self) -> PathBuf {
        self.started_by(self.launcher_path())
    }

    pub(crate) fn hooks_are_answered_by(&self) -> PathBuf {
        self.started_by(self.hook_launcher_path())
    }

    pub(crate) fn own_command(&self) -> String {
        match self.starts {
            Starts::ByLaunchers => self.cargo_run(),
            Starts::OnThePath => self.name.clone(),
        }
    }

    pub(crate) fn beside_this_persons_own_settings(self) -> Install {
        let set = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Install {
            codex_homes: set("CODEX_HOME")
                .into_iter()
                .chain(set("HOME").map(|home| home.join(CODEX_FOLDER)))
                .filter(|home| home.is_absolute())
                .collect(),
            own_app_folders: a_persons_own_folders(&set),
            ..self
        }
    }

    pub fn shim(&self) -> String {
        self.filled(include_str!("install/shim.sh"))
            .replace("@FIND_HARNESS@", crate::logging::FIND_HARNESS)
            .replace("@MARK@", SHIM_MARK)
            .replace("@BUILT_FROM@", BUILT_FROM_ENV)
            .replace("@STAND_IN@", crate::cli::STAND_IN)
            .replace("@FOR_ITS_RUN@", crate::cli::FOR_ITS_RUN)
    }

    fn filled(&self, script: &str) -> String {
        let filled = [
            ("@WHOSE@", self.whose_script().as_str()),
            ("@REMOTE@", &self.remote_in_quotes()),
            ("@OF_THIS@", &self.releases_under("top")),
            ("@OF_MAIN@", &self.releases_under("main")),
            ("@ON_PURPOSE@", whose::ON_PURPOSE),
            ("@ANSWERS_ITSELF@", crate::factory::ANSWERS_ITSELF_ENV),
            ("@MAY_PASS@", crate::hook::which_build::MAY_PASS_ENV),
            (
                "@PASSES_EXIT@",
                &crate::hook::which_build::PASSES_EXIT.to_string(),
            ),
            ("@NO_STATE_EXIT@", &NO_STATE_EXIT.to_string()),
            ("@MANIFEST@", &self.manifest),
            ("@NAME@", &self.name),
            ("@BIN@", &self.bin),
        ]
        .into_iter()
        .fold(String::from(script), |script, (blank, filled)| {
            script.replace(blank, filled)
        });
        git_places::filled_in(&filled)
    }

    pub(crate) fn is_shim(name: &str, text: &str) -> bool {
        text.lines().nth(1) == Some(&format!("{SHIM_MARK} {name}"))
    }

    pub fn shim_in(&self, dir: &Path) -> Option<PathBuf> {
        let path = dir.join(&self.name);
        let text = std::fs::read(&path).ok()?;
        Self::is_shim(&self.name, &String::from_utf8_lossy(&text)).then_some(path)
    }

    pub fn install_shim(
        &self,
        dir: &Path,
        path_var: Option<&str>,
    ) -> anyhow::Result<ShimInstalled> {
        let path = dir.join(&self.name);
        let shim = self.shim();
        let wrote = match std::fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                if !Self::is_shim(&self.name, &text) {
                    anyhow::bail!(
                        "{} is there and is not {}'s shim (its second line is not {:?}), so install leaves it: move it away, or remove it if it is an old copy of the factory, then run install again",
                        path.display(),
                        self.name,
                        format!("{SHIM_MARK} {}", self.name)
                    );
                }
                text != shim
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        if wrote {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot make {}", dir.display()))?;
            replace(&path, &shim, true)?;
        }
        let on_path = path_var
            .is_some_and(|var| std::env::split_paths(var).any(|entry| is_same_folder(&entry, dir)));
        Ok(ShimInstalled {
            path,
            changed: wrote,
            on_path,
            name: self.name.clone(),
        })
    }

    pub fn launcher_path(&self) -> PathBuf {
        Path::new(&self.manifest).with_file_name(LAUNCHER)
    }

    pub(crate) fn launchers(&self) -> Vec<PathBuf> {
        match self.starts {
            Starts::ByLaunchers => vec![self.launcher_path(), self.hook_launcher_path()],
            Starts::OnThePath => Vec::new(),
        }
    }

    fn releases(&self) -> Vec<String> {
        let Install { manifest, bin, .. } = self;
        let mut releases = vec![format!("target/release/{bin}")];
        if let Some(crate_dir) = Path::new(manifest)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
        {
            releases.push(format!("{}/target/release/{bin}", crate_dir.display()));
        }
        releases
    }

    pub(crate) fn releases_in(&self, checkout: &Path) -> Vec<PathBuf> {
        self.releases()
            .into_iter()
            .map(|release| checkout.join(release))
            .collect()
    }

    pub(crate) fn builds_in_the_launchers_order(
        &self,
        checkout: Option<&Path>,
        main: Option<&Path>,
        state_dir: &Path,
    ) -> Vec<PathBuf> {
        let releases_of = |checkout: Option<&Path>| {
            newest_first(
                checkout
                    .into_iter()
                    .flat_map(|checkout| self.releases_in(checkout)),
            )
        };
        let checkout = checkout.filter(|checkout| self.strangers(checkout).is_none());
        let own_main = main.filter(|main| self.strangers(main).is_none());
        let may_use_copies =
            own_main.is_some() || main.is_none_or(|main| self.brings_no_copies(main));
        let runs_copies = std::fs::read_dir(state_dir.join("run"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|folder| folder.path().join(&self.bin))
            .filter(|_| may_use_copies);
        let mut builds = releases_of(checkout);
        for build in releases_of(own_main)
            .into_iter()
            .chain(newest_first(runs_copies))
        {
            if !builds.contains(&build) {
                builds.push(build);
            }
        }
        builds
    }

    pub(super) fn climb_from_launcher_to_top(&self) -> String {
        Path::new(&self.manifest)
            .parent()
            .into_iter()
            .flat_map(Path::components)
            .filter(|part| matches!(part, Component::Normal(_)))
            .map(|_| "/..")
            .collect()
    }

    fn releases_under(&self, shell_variable: &str) -> String {
        self.releases()
            .iter()
            .map(|release| format!("\"${shell_variable}\"/{release}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn launcher(&self) -> String {
        let transitions = State::TABLE
            .iter()
            .map(|(from, event, to)| format!("  '{from} {event}') state={to} ;;"))
            .collect::<Vec<_>>()
            .join("\n");
        let versions = PROTOCOL_VERSIONS
            .map(|version| format!("\"{version}\""))
            .join(" ");
        let script = [
            (
                "@STAND_IN@",
                String::from(include_str!("install/stand_in.sh")),
            ),
            ("@MARK@", String::from(LAUNCHER_MARK)),
            ("@TO_TOP@", self.climb_from_launcher_to_top()),
            ("@LAUNCHER@", self.launcher_path().display().to_string()),
            ("@CARGO_RUN@", self.cargo_run()),
            ("@CARGO_BUILD@", self.cargo_build()),
            ("@MACHINE@", String::from(State::NAME)),
            ("@TRANSITIONS@", transitions),
            ("@INITIAL@", State::INITIAL.to_string()),
            ("@BUILDING@", State::Building.to_string()),
            ("@READY@", State::Ready.to_string()),
            ("@FAILED@", State::Failed.to_string()),
            ("@WITHHELD@", State::Withheld.to_string()),
            ("@CODE_IS_A_STRANGERS@", Event::CodeIsAStrangers.to_string()),
            ("@NO_TOOLCHAIN@", State::NoToolchain.to_string()),
            ("@TOOLCHAIN_MISSING@", Event::ToolchainMissing.to_string()),
            ("@BUILT@", Event::Built.to_string()),
            ("@BUILD_FAILED@", Event::BuildFailed.to_string()),
            ("@BUILD_ASKED_AGAIN@", Event::BuildAskedAgain.to_string()),
            ("@SERVER_TAKES_OVER@", Event::ServerTakesOver.to_string()),
            ("@CLIENT_CLOSED@", Event::ClientClosed.to_string()),
            ("@BUILD_AGAIN@", String::from(BUILD_AGAIN_TOOL)),
            ("@VERSIONS@", versions),
            ("@VERSION@", String::from(PROTOCOL_VERSIONS[0])),
            ("@METHOD_NOT_FOUND@", METHOD_NOT_FOUND.to_string()),
        ]
        .into_iter()
        .fold(
            String::from(include_str!("install/launcher.sh")),
            |script, (blank, filled)| script.replace(blank, &filled),
        );
        self.filled(&script)
    }

    fn cargo_build(&self) -> String {
        self.build_words().join(" ")
    }

    pub(crate) fn build_words(&self) -> Vec<String> {
        [
            "cargo",
            "build",
            "--release",
            "--manifest-path",
            &self.manifest,
            "--bin",
            &self.bin,
        ]
        .map(String::from)
        .to_vec()
    }

    pub fn cargo_run(&self) -> String {
        format!(
            "cargo run -q --release --manifest-path {} --bin {} --",
            self.manifest, self.bin
        )
    }

    fn plan_launcher(&self, top: &Path, which: Which) -> anyhow::Result<Planned> {
        let (launcher, text, mark, called) = match which {
            Which::Mcp => (
                self.launcher_path(),
                self.launcher(),
                LAUNCHER_MARK,
                "launcher",
            ),
            Which::Hook => (
                self.hook_launcher_path(),
                self.hook_launcher(),
                HOOK_LAUNCHER_MARK,
                "hook launcher",
            ),
        };
        let path = top.join(launcher);
        let done = match std::fs::read(&path) {
            Ok(bytes) if bytes == text.as_bytes() => Written::Unchanged,
            Ok(bytes) => {
                let mark = format!("{mark} {}", self.name);
                if String::from_utf8_lossy(&bytes).lines().nth(1) != Some(&mark) {
                    anyhow::bail!(
                        "{} is there and is not {}'s {called} (its second line is not {mark:?}), so mcp --install leaves it: move it away, then run it again",
                        path.display(),
                        self.name
                    );
                }
                Written::Updated
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Written::Added,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        Ok(Planned {
            path,
            done,
            text,
            executable: true,
        })
    }

    fn checks_repo(&self, top: &Path) -> anyhow::Result<()> {
        if self.may_write_in(top) {
            return Ok(());
        }
        anyhow::bail!(
            "{} is not a checkout of {}'s repo: it has no {} at its top; run it inside one, main or a worktree",
            top.display(),
            self.name,
            self.manifest
        )
    }

    pub fn write_mcp_json(&self, top: &Path) -> anyhow::Result<McpInstalled> {
        self.write_entries(top, &[])
    }

    pub fn write_entries(&self, top: &Path, named: &[App]) -> anyhow::Result<McpInstalled> {
        self.write_entries_and_keep(top, named, None)
    }

    fn plans(&self, top: &Path, named: &[App]) -> anyhow::Result<Plans> {
        self.checks_repo(top)?;
        let with_its_launcher = |entries: Planned, which: Which| -> anyhow::Result<Vec<Planned>> {
            Ok(match self.starts {
                Starts::ByLaunchers => vec![entries, self.plan_launcher(top, which)?],
                Starts::OnThePath => vec![entries],
            })
        };
        Ok(Plans {
            server: with_its_launcher(
                self.plan_mcp_json(top, &self.says_to_install())?,
                Which::Mcp,
            )?,
            hooks: with_its_launcher(self.claude_hooks().plan(top)?, Which::Hook)?,
            codex: self.plan_codex_config(top, named.contains(&App::Codex))?,
            codex_hooks: self.plan_codex_hooks(top)?,
            apps: self.plan_apps(top, named)?,
        })
    }

    pub(crate) fn why_mcp_install_would_refuse(&self, top: &Path) -> Option<String> {
        let refused = self.plans(top, &[]).err()?;
        Some(format!("{refused:#}"))
    }

    pub(crate) fn write_entries_and_keep(
        &self,
        top: &Path,
        named: &[App],
        before: Option<&BeforeInstall>,
    ) -> anyhow::Result<McpInstalled> {
        let Plans {
            server,
            hooks,
            codex,
            codex_hooks,
            apps,
        } = self.plans(top, named)?;
        for planned in server
            .iter()
            .chain(&hooks)
            .chain(&codex)
            .chain(&codex_hooks)
            .chain(apps.iter().flat_map(|app| &app.files))
        {
            if let Some(before) = before {
                before.keep(top, planned)?;
            }
            planned.write()?;
        }
        let asks = std::iter::once(asks::CLAUDE_CODE)
            .chain((codex.is_some() || codex_hooks.is_some()).then_some(asks::CODEX))
            .chain(apps.iter().map(apps::PlannedFor::asks))
            .collect();
        Ok(McpInstalled {
            path: server[0].path.clone(),
            done: done_with(&server[0], server.get(1)),
            launcher: self.server_is_started_by(),
            hooks: HooksInstalled {
                path: hooks[0].path.clone(),
                done: done_with(&hooks[0], hooks.get(1)),
                launcher: self.hooks_are_answered_by(),
            },
            codex_hooks: codex_hooks.map(|planned| CodexHooksInstalled {
                path: planned.path,
                done: planned.done,
                launcher: self.hooks_are_answered_by(),
            }),
            codex: codex.map(|planned| CodexInstalled {
                path: planned.path,
                done: planned.done,
            }),
            apps: apps.into_iter().map(apps::PlannedFor::installed).collect(),
            asks,
            checked_line: None,
        })
    }
}

pub(crate) fn is_being_built(top: &Path) -> bool {
    let found = std::process::Command::new("git")
        .args(git_places::absolute(&["--git-dir"]))
        .current_dir(top)
        .output();
    let Some(git_dir) = found
        .ok()
        .filter(|found| found.status.success())
        .and_then(|found| String::from_utf8(found.stdout).ok())
    else {
        return false;
    };
    std::fs::File::open(Path::new(git_dir.trim_end()).join(BUILD_LOCK)).is_ok_and(|lock| {
        matches!(
            lock.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        )
    })
}

pub(crate) fn newest_first(builds: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut dated: Vec<(SystemTime, PathBuf)> = builds
        .filter_map(|build| {
            let file = build.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some((file.modified().ok()?, build))
        })
        .collect();
    dated.sort_by(|a, b| b.cmp(a));
    dated.into_iter().map(|(_, build)| build).collect()
}

const BUILT_OF: [&str; 3] = ["*.rs", "*.toml", "Cargo.lock"];

impl Install {
    pub fn other_code_than(&self, checkout: &Path, revision: &str, exe: &Path) -> Option<String> {
        let what = what_differs(checkout, revision, exe)?;
        Some(format!(
            "{what}, so its tools and commands may lack what changed. A session started after `{}` gets this checkout's, if that build can open the state.",
            self.cargo_build()
        ))
    }
}

pub(crate) fn other_code_that_wf_builds(
    checkout: &Path,
    revision: &str,
    exe: &Path,
    failed: Option<&FailedBuild>,
) -> Option<String> {
    let what = what_differs(checkout, revision, exe)?;
    let its_build = match failed {
        None => String::from(
            "and this server moves to that build between two calls once it is there and this session holds no unit, so build nothing for it.",
        ),
        Some(failed) => format!(
            "but its build at {} failed: {}. This server stays on the build it has, and no other build is started until the code changes. The whole output is in {} (job {}).",
            crate::checks::short(&failed.commit),
            failed.why,
            failed.output.display(),
            failed.job
        ),
    };
    Some(format!(
        "{what}, so its tools and commands may lack what changed. This factory builds the code committed here by itself, {its_build}"
    ))
}

fn what_differs(checkout: &Path, revision: &str, exe: &Path) -> Option<String> {
    let built_here = exe.starts_with(checkout);
    let what = match differs_from(checkout, revision) {
        Some(false) => return None,
        Some(true) => format!(
            "This server was built from commit {}, and the code in this checkout differs from it",
            revision.get(..12).unwrap_or(revision)
        ),
        None if !built_here && differs_from(checkout, "main-worktree/HEAD") == Some(true) => {
            String::from(
                "This server was not built in this checkout, whose code differs from the main checkout's",
            )
        }
        None => {
            let built_in = if built_here {
                checkout.to_owned()
            } else {
                main_of(checkout)?
            };
            let built_at = exe.metadata().ok()?.modified().ok()?;
            if code_changed_at(&built_in)? <= built_at {
                return None;
            }
            String::from("The code was written after this server was built")
        }
    };
    Some(what)
}

pub(crate) fn is_the_same_code(checkout: &Path, one: &str, other: &str) -> bool {
    Command::new("git")
        .args(["diff", "--quiet", one, other, "--"])
        .args(BUILT_OF)
        .current_dir(checkout)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|compared| compared.success())
}

fn differs_from(checkout: &Path, revision: &str) -> Option<bool> {
    let compared = Command::new("git")
        .args(["diff", "--quiet", revision, "--"])
        .args(BUILT_OF)
        .current_dir(checkout)
        .stderr(Stdio::null())
        .status()
        .ok()?;
    match compared.code() {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    }
}

fn main_of(checkout: &Path) -> Option<PathBuf> {
    let asked = Command::new("git")
        .args(git_places::absolute(&["--git-common-dir"]))
        .current_dir(checkout)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let git_dir = String::from_utf8(asked.stdout).ok()?;
    Path::new(git_dir.trim_end()).parent().map(Path::to_owned)
}

pub(crate) fn code_changed_at(checkout: &Path) -> Option<SystemTime> {
    let listed = Command::new("git")
        .args(["ls-files", "-z", "--"])
        .args(BUILT_OF)
        .current_dir(checkout)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&listed.stdout)
        .split_terminator('\0')
        .filter_map(|file| checkout.join(file).metadata().ok()?.modified().ok())
        .max()
}

pub const BUILT_FROM_ENV: &str = "WF_BUILT_FROM";

pub fn a_worktrees_build(
    exe: &Path,
    built_from: Option<&Path>,
    top: Option<&Path>,
    main: &Path,
) -> Option<String> {
    let refusal = |checkout: &Path| {
        format!(
            "{} was built from the checkout {}, not the main checkout {}, and the lanes would keep running that build after the worktree is gone: run up from the main checkout {}, where the factory's command builds main's factory",
            exe.display(),
            checkout.display(),
            main.display(),
            main.display()
        )
    };
    if whose::was_built_on_purpose(exe) {
        return Some(format!(
            "{} was built on purpose from code that is not the project's own, for one command, and the lanes would keep running that build: run up from the main checkout {} on a branch of the project",
            exe.display(),
            main.display()
        ));
    }
    let shim_says = built_from.filter(|checkout| !is_same_folder(checkout, main));
    let under_a_worktree = top.filter(|top| !is_same_folder(top, main) && exe.starts_with(top));
    shim_says.or(under_a_worktree).map(refusal)
}

pub fn runs_the_main_checkouts_code(state_dir: &Path) -> bool {
    let found = SurelyFound::here();
    if found.as_ref().is_some_and(SurelyFound::is_linked) {
        return false;
    }
    let main = match found.map(|found| found.top) {
        Some(main) => Some(main),
        None => match crate::logging::main_checkout() {
            Err(NoMainCheckout::NotInCheckout) => None,
            Err(
                NoMainCheckout::Unrecorded { .. }
                | NoMainCheckout::GitTooOld(_)
                | NoMainCheckout::UnclearTrees(_),
            ) => return false,
            Ok(main) => {
                if crate::logging::git_toplevel().is_some_and(|top| !is_same_folder(&top, &main)) {
                    return false;
                }
                Some(main)
            }
        },
    };
    let is_said_to_be_of_another = main
        .zip(built_from_by_the_shim())
        .is_some_and(|(main, checkout)| !is_same_folder(&checkout, &main));
    !is_said_to_be_of_another
        && os::executable()
            .is_ok_and(|exe| is_built_where_the_main_checkout_builds(&exe, state_dir))
}

fn is_built_where_the_main_checkout_builds(exe: &Path, state_dir: &Path) -> bool {
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_owned());
    let is_a_runs_copy = state_dir
        .join("run")
        .canonicalize()
        .is_ok_and(|copies| exe.starts_with(copies));
    let is_in_a_worktree_of_this_state = || {
        exe.parent()
            .and_then(SurelyFound::around)
            .filter(SurelyFound::is_linked)
            .and_then(|tree| tree.state_dir())
            .is_some_and(|of_the_tree| is_same_folder(&of_the_tree, state_dir))
    };
    !is_a_runs_copy && !whose::was_built_on_purpose(&exe) && !is_in_a_worktree_of_this_state()
}

pub fn built_from_by_the_shim() -> Option<PathBuf> {
    std::env::var_os(BUILT_FROM_ENV)
        .filter(|checkout| !checkout.is_empty())
        .map(PathBuf::from)
}

#[derive(Clone, Copy)]
enum Which {
    Mcp,
    Hook,
}

struct Planned {
    path: PathBuf,
    done: Written,
    text: String,
    executable: bool,
}

impl Planned {
    fn json(path: PathBuf, done: Written, file: Map<String, Value>) -> anyhow::Result<Planned> {
        Ok(Planned {
            path,
            done,
            text: serde_json::to_string_pretty(&Value::Object(file))? + "\n",
            executable: false,
        })
    }

    fn write(&self) -> anyhow::Result<()> {
        if self.done == Written::Unchanged {
            return Ok(());
        }
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)
                .with_context(|| format!("cannot make {}", folder.display()))?;
        }
        rewrite(&self.path, &self.text, self.executable)
    }
}

pub(crate) fn rewrite(path: &Path, text: &str, executable: bool) -> anyhow::Result<()> {
    let through_a_link = path.canonicalize();
    replace(through_a_link.as_deref().unwrap_or(path), text, executable)
}

fn done_with(entries: &Planned, launcher: Option<&Planned>) -> Written {
    match (entries.done, launcher.map(|launcher| launcher.done)) {
        (Written::Unchanged, Some(Written::Added | Written::Updated)) => Written::Updated,
        (done, _) => done,
    }
}

fn read_json_object(path: &Path, empty: &str) -> anyhow::Result<Map<String, Value>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };
    let file = serde_json::from_str(&text).with_context(|| {
        format!(
            "{} is not JSON, so mcp --install leaves it: mend it or move it away, then run it again",
            path.display()
        )
    })?;
    match file {
        Value::Object(file) => Ok(file),
        _ => anyhow::bail!(
            "{} holds no object at its top, so mcp --install leaves it: make it {empty}",
            path.display()
        ),
    }
}

fn replace(path: &Path, text: &str, executable: bool) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let fresh = path.with_file_name(format!(".{name}.wf-install"));
    let written = if executable {
        os::write_program(&fresh, text)
    } else {
        std::fs::write(&fresh, text)
    };
    let written = written
        .with_context(|| format!("cannot write {}", fresh.display()))
        .and_then(|()| {
            std::fs::rename(&fresh, path)
                .with_context(|| format!("cannot move the new file to {}", path.display()))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    written
}

#[derive(Debug, Serialize)]
pub struct ShimInstalled {
    pub path: PathBuf,
    pub changed: bool,
    pub on_path: bool,
    #[serde(skip)]
    name: String,
}

impl Render for ShimInstalled {
    fn human(&self) -> String {
        let mut text = if self.changed {
            format!(
                "wrote {}: {} runs the factory built from the checkout you are in, main or a worktree, and on a stranger's branch the main checkout's build\n",
                self.path.display(),
                self.name
            )
        } else {
            format!(
                "{} is already this shim: nothing changed\n",
                self.path.display()
            )
        };
        if !self.on_path {
            text.push_str(&format!(
                "{} is not on your PATH: add it, so that {} runs\n",
                self.path.parent().unwrap_or(&self.path).display(),
                self.name
            ));
        }
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Written {
    Added,
    Updated,
    Unchanged,
}

#[derive(Debug, Serialize)]
pub struct McpInstalled {
    pub path: PathBuf,
    pub done: Written,
    pub launcher: PathBuf,
    pub hooks: HooksInstalled,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_hooks: Option<CodexHooksInstalled>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<CodexInstalled>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<AppInstalled>,
    pub asks: Vec<Asks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_line: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HooksInstalled {
    pub path: PathBuf,
    pub done: Written,
    pub launcher: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct CodexHooksInstalled {
    pub path: PathBuf,
    pub done: Written,
    pub launcher: PathBuf,
}

const CLAUDE_CODE_HAS_RUN_IT: &str = "This entry has run in real Claude Code sessions; nobody has tried it in Copilot CLI, which by its documentation reads the same file\n";

const COPILOT_READS_THEM_TOO: &str = "Copilot CLI, by its documentation, runs the hooks of that same file, so it gets none of its own: wf knows its events and answers in its form, which nobody has seen in a real session yet\n";

impl CodexHooksInstalled {
    fn line(&self) -> String {
        let path = self.path.display();
        let launcher = self.launcher.display();
        let did = match self.done {
            Written::Added => format!(
                "added wf's hooks for Codex in {path}, answered by the same {launcher}: commit the file"
            ),
            Written::Updated => format!(
                "updated wf's hooks for Codex in {path}, answered by the same {launcher}: commit the file"
            ),
            Written::Unchanged => {
                format!("{path} already has wf's hooks for Codex: nothing changed")
            }
        };
        format!("{did}\n")
    }
}

impl HooksInstalled {
    fn line(&self) -> String {
        let path = self.path.display();
        let launcher = self.launcher.display();
        let did = match self.done {
            Written::Added => "added",
            Written::Updated => "updated",
            Written::Unchanged => {
                return format!("{path} already has wf's hooks: nothing changed\n");
            }
        };
        format!(
            "{did} wf's hooks in {path}, answered by {launcher}: what the factory registers with on_hook, guard and start_line reaches every Claude Code session started at the top of a checkout from now on; commit what it wrote\n"
        )
    }
}

impl McpInstalled {
    pub fn in_words(&self) -> String {
        self.human()
    }
}

impl Render for McpInstalled {
    fn human(&self) -> String {
        let path = self.path.display();
        let launcher = self.launcher.display();
        let server = match self.done {
            Written::Added => format!(
                "added the {MCP_SERVER} server to {path}, started by {launcher}: a session started in the repo from now on gets wf's tools; commit what it wrote\n"
            ),
            Written::Updated => format!(
                "updated the {MCP_SERVER} server in {path}, started by {launcher}: a session started in the repo from now on gets the new one; commit what it wrote\n"
            ),
            Written::Unchanged => {
                format!("{path} already has this {MCP_SERVER} server: nothing changed\n")
            }
        };
        let codex = self.codex.as_ref().map(CodexInstalled::line);
        let codex_hooks = self.codex_hooks.as_ref().map(CodexHooksInstalled::line);
        server
            + CLAUDE_CODE_HAS_RUN_IT
            + &self.hooks.line()
            + COPILOT_READS_THEM_TOO
            + &codex.unwrap_or_default()
            + &codex_hooks.unwrap_or_default()
            + &self.apps.iter().map(AppInstalled::line).collect::<String>()
            + &self.asks.iter().map(Asks::part).collect::<String>()
            + self.checked_line.as_deref().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    NoFile,
    NotJson,
    NotToml,
    Unreadable,
    NoEntry,
    Differs,
    NotOurs,
    Twice,
    OtherLauncher,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpJsonDrift {
    pub found: Found,
    pub run: String,
}

impl McpJsonDrift {
    pub fn line(&self) -> String {
        drift_line(MCP_JSON, self.found, "sessions you start here", &self.run)
    }

    pub(crate) fn what(&self) -> String {
        what_and_what_first(MCP_JSON, self.found).0
    }
}

fn drift_line(file: &str, found: Found, sessions: &str, run: &str) -> String {
    let (what, first) = what_and_what_first(file, found);
    format!("{what}, so {sessions} may not get wf's tools: {first}run `{run}`")
}

fn what_and_what_first(file: &str, found: Found) -> (String, &'static str) {
    match found {
        Found::NoFile => (format!("the repo has no {file}"), ""),
        Found::NotJson => (format!("the repo's {file} is not JSON"), ""),
        Found::NotToml => (format!("the repo's {file} is not TOML"), ""),
        Found::Unreadable => (format!("the repo's {file} cannot be read"), ""),
        Found::NoEntry => (format!("the repo's {file} has no {MCP_SERVER} server"), ""),
        Found::Differs => (
            format!(
                "the repo's {file} has a {MCP_SERVER} server other than the one install writes"
            ),
            "",
        ),
        Found::NotOurs => (
            format!("the repo's {file} has a {MCP_SERVER} server that install did not write"),
            "rename or remove that server, then ",
        ),
        Found::Twice => (
            format!("the repo's {file} holds mcpServers or its {MCP_SERVER} server twice"),
            "keep one of them, then ",
        ),
        Found::OtherLauncher => (
            format!(
                "the launcher the repo's {file} starts is missing or is not the one install writes"
            ),
            "",
        ),
    }
}

impl Render for McpJsonDrift {
    fn human(&self) -> String {
        format!("{}\n", self.line())
    }
}

#[cfg(test)]
mod tests;
