use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use anyhow::Context;
use machines::Machine;
use machines::stand_in::{Event, State};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::mcp::{METHOD_NOT_FOUND, PROTOCOL_VERSIONS};
use crate::output::Render;

pub const MCP_JSON: &str = ".mcp.json";
pub const MCP_SERVER: &str = "wf";
pub const SHIM_MARK: &str = "# a wf factory's shim, written by its install command:";
pub const LAUNCHER: &str = "mcp.sh";
pub const LAUNCHER_MARK: &str = "# a wf factory's MCP launcher, written by its mcp --install:";
const BUILD_AGAIN_TOOL: &str = "build_harness";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub name: String,
    pub manifest: String,
    pub bin: String,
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
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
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
            name: name.to_owned(),
            manifest: manifest.to_owned(),
            bin: bin.to_owned(),
        })
    }

    pub fn shim(&self) -> String {
        let Install {
            name,
            manifest,
            bin,
        } = self;
        format!(
            "#!/bin/sh\n\
             {SHIM_MARK} {name}\n\
             top=$(git rev-parse --show-toplevel 2>/dev/null) || {{\n  \
             echo \"{name}: run it inside a checkout of the factory's repo, main or a worktree: this directory is not in a git checkout\" >&2\n  \
             exit 1\n\
             }}\n\
             [ -f \"$top/{manifest}\" ] || {{\n  \
             echo \"{name}: run it inside a checkout of the factory's repo, main or a worktree: $top has no {manifest}\" >&2\n  \
             exit 1\n\
             }}\n\
             command -v cargo >/dev/null 2>&1 || {{\n  \
             echo \"{name}: the factory is a Rust program built where it runs, and there is no cargo on the PATH: install a Rust toolchain with rustup (https://rustup.rs), or put ~/.cargo/bin on the PATH if it is installed\" >&2\n  \
             exit 127\n\
             }}\n\
             export {BUILT_FROM_ENV}=\"$top\"\n\
             exec cargo run -q --release --manifest-path \"$top/{manifest}\" --bin {bin} -- \"$@\"\n"
        )
    }

    fn is_own_shim(&self, text: &str) -> bool {
        text.lines().nth(1) == Some(&format!("{SHIM_MARK} {}", self.name))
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
                if !self.is_own_shim(&text) {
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
            .is_some_and(|var| std::env::split_paths(var).any(|entry| same_dir(&entry, dir)));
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

    pub(crate) fn builds_in_the_launchers_order(
        &self,
        checkout: Option<&Path>,
        main: Option<&Path>,
        state_dir: &Path,
    ) -> Vec<PathBuf> {
        let releases_of = |checkout: Option<&Path>| {
            newest_first(checkout.into_iter().flat_map(|checkout| {
                self.releases()
                    .into_iter()
                    .map(|release| checkout.join(release))
            }))
        };
        let runs_copies = std::fs::read_dir(state_dir.join("run"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|folder| folder.path().join(&self.bin));
        let mut builds = releases_of(checkout);
        for build in releases_of(main)
            .into_iter()
            .chain(newest_first(runs_copies))
        {
            if !builds.contains(&build) {
                builds.push(build);
            }
        }
        builds
    }

    pub fn launcher(&self) -> String {
        let Install { name, bin, .. } = self;
        let releases = self.releases();
        let of_main = releases
            .iter()
            .map(|release| format!("\"$main\"/{release}"))
            .collect::<Vec<_>>()
            .join(" ");
        let transitions = State::TABLE
            .iter()
            .map(|(from, event, to)| format!("  '{from} {event}') state={to} ;;"))
            .collect::<Vec<_>>()
            .join("\n");
        let versions = PROTOCOL_VERSIONS
            .map(|version| format!("\\\"{version}\\\""))
            .join(" ");
        [
            ("@MARK@", String::from(LAUNCHER_MARK)),
            ("@OF_THIS@", releases.join(" ")),
            ("@OF_MAIN@", of_main),
            ("@CARGO_RUN@", self.cargo_run()),
            ("@CARGO_BUILD@", self.cargo_build()),
            ("@MACHINE@", String::from(State::NAME)),
            ("@TRANSITIONS@", transitions),
            ("@INITIAL@", State::INITIAL.to_string()),
            ("@BUILDING@", State::Building.to_string()),
            ("@READY@", State::Ready.to_string()),
            ("@FAILED@", State::Failed.to_string()),
            ("@BUILT@", Event::Built.to_string()),
            ("@BUILD_FAILED@", Event::BuildFailed.to_string()),
            ("@BUILD_ASKED_AGAIN@", Event::BuildAskedAgain.to_string()),
            ("@SERVER_TAKES_OVER@", Event::ServerTakesOver.to_string()),
            ("@CLIENT_CLOSED@", Event::ClientClosed.to_string()),
            ("@BUILD_AGAIN@", String::from(BUILD_AGAIN_TOOL)),
            ("@VERSIONS@", versions),
            ("@VERSION@", String::from(PROTOCOL_VERSIONS[0])),
            ("@METHOD_NOT_FOUND@", METHOD_NOT_FOUND.to_string()),
            ("@NAME@", name.clone()),
            ("@BIN@", bin.clone()),
        ]
        .into_iter()
        .fold(
            String::from(include_str!("install/launcher.sh")),
            |script, (blank, filled)| script.replace(blank, &filled),
        )
    }

    fn cargo_build(&self) -> String {
        format!(
            "cargo build --release --manifest-path {} --bin {}",
            self.manifest, self.bin
        )
    }

    pub fn cargo_run(&self) -> String {
        format!(
            "cargo run -q --release --manifest-path {} --bin {} --",
            self.manifest, self.bin
        )
    }

    pub fn mcp_entry(&self) -> Value {
        json!({ "command": "sh", "args": [self.launcher_path()] })
    }

    fn write_launcher(&self, top: &Path) -> anyhow::Result<bool> {
        let path = top.join(self.launcher_path());
        let launcher = self.launcher();
        match std::fs::read(&path) {
            Ok(bytes) if bytes == launcher.as_bytes() => return Ok(false),
            Ok(bytes) => {
                let mark = format!("{LAUNCHER_MARK} {}", self.name);
                if String::from_utf8_lossy(&bytes).lines().nth(1) != Some(&mark) {
                    anyhow::bail!(
                        "{} is there and is not {}'s launcher (its second line is not {mark:?}), so mcp --install leaves it: move it away, then run it again",
                        path.display(),
                        self.name
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        }
        replace(&path, &launcher, true)?;
        Ok(true)
    }

    fn checks_repo(&self, top: &Path) -> anyhow::Result<()> {
        if top.join(&self.manifest).is_file() {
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
        self.checks_repo(top)?;
        let path = top.join(MCP_JSON);
        let entry = self.mcp_entry();
        let (mut file, mut done) = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let file: Value = serde_json::from_str(&text).with_context(|| {
                    format!(
                        "{} is not JSON, so mcp --install leaves it: mend it or move it away, then run it again",
                        path.display()
                    )
                })?;
                let done = match file
                    .get("mcpServers")
                    .and_then(|servers| servers.get(MCP_SERVER))
                {
                    None => Written::Added,
                    Some(found) if *found == entry => Written::Unchanged,
                    Some(_) => Written::Updated,
                };
                (file, done)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (Value::Object(Map::new()), Written::Added)
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        if done != Written::Unchanged {
            let Value::Object(top_level) = &mut file else {
                anyhow::bail!(
                    "{} holds no object at its top, so mcp --install leaves it: make it {{\"mcpServers\": {{}}}}",
                    path.display()
                );
            };
            let servers = top_level
                .entry("mcpServers")
                .or_insert_with(|| Value::Object(Map::new()));
            let Value::Object(servers) = servers else {
                anyhow::bail!(
                    "{}'s mcpServers is not an object, so mcp --install leaves it: make it one",
                    path.display()
                );
            };
            servers.insert(String::from(MCP_SERVER), entry);
            let mut text = serde_json::to_string_pretty(&file)?;
            text.push('\n');
            replace(&path.canonicalize().unwrap_or(path.clone()), &text, false)?;
        }
        if self.write_launcher(top)? && done == Written::Unchanged {
            done = Written::Updated;
        }
        Ok(McpInstalled {
            path,
            done,
            launcher: self.launcher_path(),
        })
    }

    pub fn mcp_json_drift(&self, top: &Path) -> Option<McpJsonDrift> {
        self.checks_repo(top).ok()?;
        let found = match std::fs::read_to_string(top.join(MCP_JSON)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Found::NoFile,
            Err(_) => Found::Unreadable,
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Err(_) => Found::NotJson,
                Ok(file) => match file
                    .get("mcpServers")
                    .and_then(|servers| servers.get(MCP_SERVER))
                {
                    None => Found::NoEntry,
                    Some(entry) if *entry == self.mcp_entry() => {
                        if std::fs::read(top.join(self.launcher_path()))
                            .is_ok_and(|held| held == self.launcher().as_bytes())
                        {
                            return None;
                        }
                        Found::OtherLauncher
                    }
                    Some(_) => Found::Differs,
                },
            },
        };
        Some(McpJsonDrift {
            found,
            run: format!("{} mcp --install", self.name),
        })
    }
}

fn newest_first(builds: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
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
        Some(format!(
            "{what}, so its tools and commands may lack what changed. A session started after `{}` gets this checkout's, if that build can open the state.",
            self.cargo_build()
        ))
    }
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
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(checkout)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let git_dir = String::from_utf8(asked.stdout).ok()?;
    Path::new(git_dir.trim_end()).parent().map(Path::to_owned)
}

fn code_changed_at(checkout: &Path) -> Option<SystemTime> {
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
    let shim_says = built_from.filter(|checkout| !same_dir(checkout, main));
    let under_a_worktree = top.filter(|top| !same_dir(top, main) && exe.starts_with(top));
    shim_says.or(under_a_worktree).map(refusal)
}

fn same_dir(entry: &Path, dir: &Path) -> bool {
    entry == dir
        || matches!(
            (entry.canonicalize(), dir.canonicalize()),
            (Ok(entry), Ok(dir)) if entry == dir
        )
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
                "wrote {}: {} runs the factory built from the checkout you are in, main or a worktree\n",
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
}

impl Render for McpInstalled {
    fn human(&self) -> String {
        let path = self.path.display();
        let launcher = self.launcher.display();
        match self.done {
            Written::Added => format!(
                "added the {MCP_SERVER} server to {path}, started by {launcher}: a session started in the repo from now on gets wf's tools; commit both files\n"
            ),
            Written::Updated => format!(
                "updated the {MCP_SERVER} server in {path}, started by {launcher}: a session started in the repo from now on gets the new one; commit both files\n"
            ),
            Written::Unchanged => {
                format!("{path} already has this {MCP_SERVER} server: nothing changed\n")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    NoFile,
    NotJson,
    Unreadable,
    NoEntry,
    Differs,
    OtherLauncher,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpJsonDrift {
    pub found: Found,
    pub run: String,
}

impl McpJsonDrift {
    pub fn line(&self) -> String {
        let what = match self.found {
            Found::NoFile => format!("the repo has no {MCP_JSON}"),
            Found::NotJson => format!("the repo's {MCP_JSON} is not JSON"),
            Found::Unreadable => format!("the repo's {MCP_JSON} cannot be read"),
            Found::NoEntry => format!("the repo's {MCP_JSON} has no {MCP_SERVER} server"),
            Found::Differs => format!(
                "the repo's {MCP_JSON} has a {MCP_SERVER} server other than the one install writes"
            ),
            Found::OtherLauncher => format!(
                "the {LAUNCHER} the repo's {MCP_JSON} starts is missing or is not the one install writes"
            ),
        };
        format!(
            "{what}, so sessions you start here may not get wf's tools: run `{}`",
            self.run
        )
    }
}

impl Render for McpJsonDrift {
    fn human(&self) -> String {
        format!("{}\n", self.line())
    }
}

#[cfg(test)]
mod tests;
