use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::output::Render;

pub const MCP_JSON: &str = ".mcp.json";
pub const MCP_SERVER: &str = "wf";
pub const SHIM_MARK: &str = "# a wf factory's shim, written by its install command:";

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

    pub fn mcp_entry(&self) -> Value {
        json!({
            "command": "cargo",
            "args": [
                "run",
                "-q",
                "--release",
                "--manifest-path",
                self.manifest,
                "--bin",
                self.bin,
                "--",
                "mcp"
            ]
        })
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
        let (mut file, done) = match std::fs::read_to_string(&path) {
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
        Ok(McpInstalled { path, done })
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
                    Some(entry) if *entry == self.mcp_entry() => return None,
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
    match (built_from, top) {
        (Some(checkout), _) if !same_dir(checkout, main) => Some(refusal(checkout)),
        (None, Some(top)) if !same_dir(top, main) && exe.starts_with(top) => Some(refusal(top)),
        _ => None,
    }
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
    let written = std::fs::write(&fresh, text)
        .with_context(|| format!("cannot write {}", fresh.display()))
        .and_then(|()| {
            if executable {
                set_executable(&fresh)
            } else {
                Ok(())
            }
        })
        .and_then(|()| {
            std::fs::rename(&fresh, path)
                .with_context(|| format!("cannot move the new file to {}", path.display()))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    written
}

#[cfg(unix)]
fn set_executable(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("cannot make {} executable", path.display()))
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
}

impl Render for McpInstalled {
    fn human(&self) -> String {
        let path = self.path.display();
        match self.done {
            Written::Added => format!(
                "added the {MCP_SERVER} server to {path}: a session started in the repo from now on gets wf's tools; commit the file\n"
            ),
            Written::Updated => format!(
                "updated the {MCP_SERVER} server in {path}: a session started in the repo from now on gets the new one; commit the file\n"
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
