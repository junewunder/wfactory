use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use clap::ValueEnum;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{Install, replace};
use crate::cli::{GIT_HOOK, GitHook};
use crate::factory::GIT_HOOK_REFUSES_EXIT;
use crate::output::Render;

const MARK: &str = "# a wf factory's git hook, written by its guards install-git-hooks:";
const DIGEST: &str = "# as written, the lines below have the sha256";
const HOOKS_PATH: &str = "core.hooksPath";
const A_HOOK_MANAGERS: [&str; 15] = [
    ".husky",
    ".huskyrc",
    ".huskyrc.json",
    ".overcommit.yml",
    ".pre-commit-config.yaml",
    ".pre-commit-config.yml",
    ".lefthook.toml",
    ".lefthook.yaml",
    ".lefthook.yml",
    "lefthook.toml",
    "lefthook.yaml",
    "lefthook.yml",
    ".simple-git-hooks.json",
    "simple-git-hooks.json",
    "captainhook.json",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Done {
    Added,
    Updated,
    Unchanged,
    Removed,
}

#[derive(Debug, Serialize)]
pub struct GitHooksInstalled {
    hooks: Vec<HookDone>,
    left_alone: Option<String>,
    lines_to_add: Vec<LineToAdd>,
}

#[derive(Debug, Serialize)]
struct HookDone {
    hook: GitHook,
    path: PathBuf,
    done: Done,
}

#[derive(Debug, Serialize)]
struct LineToAdd {
    hook: GitHook,
    line: String,
}

#[derive(Debug, Default)]
pub(crate) struct GitHooksThere {
    pub(crate) as_written: Vec<PathBuf>,
    pub(crate) changed_since: Vec<PathBuf>,
}

enum There {
    Nothing,
    AsWritten(String),
    ChangedSince,
    AnothersFile,
}

impl Render for GitHooksInstalled {
    fn human(&self) -> String {
        let mut lines: Vec<String> = self
            .hooks
            .iter()
            .map(|HookDone { path, done, .. }| {
                let path = path.display();
                match done {
                    Done::Added => format!("wrote {path}"),
                    Done::Updated => format!("updated {path}"),
                    Done::Unchanged => format!("{path} is already this hook: nothing changed"),
                    Done::Removed => format!("removed {path}"),
                }
            })
            .collect();
        lines.extend(self.left_alone.clone());
        for LineToAdd { hook, line } in &self.lines_to_add {
            let where_to = match hook {
                GitHook::PrePush => " before anything that reads stdin",
                GitHook::PreCommit => "",
            };
            lines.push(format!(
                "Add this line to your {hook} hook{where_to}:\n{line}"
            ));
        }
        if lines.is_empty() {
            lines.push(String::from(
                "there is no git hook of this factory: nothing changed",
            ));
        }
        lines.join("\n") + "\n"
    }
}

fn digest_of(body: &str) -> String {
    format!("{:x}", Sha256::digest(body))
}

fn asks_git(folder: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(folder)
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))?;
    match output.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&output.stdout)
                .trim_end_matches('\n')
                .to_owned(),
        )),
        Some(1) => Ok(None),
        _ => bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            folder.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

fn where_git_keeps_hooks(folder: &Path) -> anyhow::Result<PathBuf> {
    let store = asks_git(
        folder,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?
    .context("git does not say where this repository is")?;
    Ok(Path::new(&store).join("hooks"))
}

impl Install {
    fn no_build_notice(&self, hook: GitHook) -> String {
        format!(
            "{}: no build of this factory is here to ask, so this {} goes on without {}. This builds one: {}",
            self.name,
            hook.what_it_is_about(),
            match hook {
                GitHook::PreCommit => "its guards and with no look at its checks",
                GitHook::PrePush => "its guards",
            },
            self.build_words().join(" ")
        )
    }

    fn git_hook(&self, hook: GitHook) -> String {
        let body = self
            .filled(include_str!("git_hook.sh"))
            .replace("@NOTICE@", &self.no_build_notice(hook))
            .replace("@HOOK@", &hook.to_string())
            .replace("@ABOUT@", hook.what_it_is_about())
            .replace("@COMMAND@", GIT_HOOK)
            .replace("@REFUSES_EXIT@", &GIT_HOOK_REFUSES_EXIT.to_string());
        format!(
            "#!/bin/sh\n{MARK} {}\n{DIGEST} {}\n{body}",
            self.name,
            digest_of(&body)
        )
    }

    fn line_to_add(&self, hook: GitHook) -> String {
        let releases: Vec<String> = self
            .releases()
            .iter()
            .map(|release| format!("\"$(git rev-parse --git-common-dir)/../{release}\""))
            .collect();
        let line = format!(
            "wf=$(ls -t {} 2>/dev/null | head -n 1 || :); if [ -n \"$wf\" ]; then \"$wf\" {GIT_HOOK} {hook} \"$@\" || [ $? -ne {GIT_HOOK_REFUSES_EXIT} ] || exit 1; else echo \"{}\" >&2; fi",
            releases.join(" "),
            self.no_build_notice(hook)
        );
        match hook {
            GitHook::PreCommit => line,
            GitHook::PrePush => format!(
                r#"wf_refs=$(mktemp) || exit 1; cat > "$wf_refs" || {{ rm -f "$wf_refs"; exit 1; }}; exec < "$wf_refs"; (rm -f "$wf_refs"; {line}) < "$wf_refs" || exit 1; unset wf_refs"#
            ),
        }
    }

    fn there_at(&self, path: &Path) -> anyhow::Result<There> {
        match path.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(There::Nothing),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
            Ok(found) if !found.is_file() => return Ok(There::AnothersFile),
            Ok(_) => {}
        }
        let bytes =
            std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(There::AnothersFile);
        };
        let mut parts = text.splitn(4, '\n').skip(1);
        if parts.next() != Some(&format!("{MARK} {}", self.name)) {
            return Ok(There::AnothersFile);
        }
        let digest = parts.next().and_then(|line| line.strip_prefix(DIGEST));
        let body = parts.next().unwrap_or_default();
        Ok(
            if digest.map(str::trim_start) == Some(digest_of(body).as_str()) {
                There::AsWritten(text)
            } else {
                There::ChangedSince
            },
        )
    }

    fn has_hooks_already(&self, folder: &Path, hooks: &Path) -> anyhow::Result<Option<String>> {
        if let Some(elsewhere) = asks_git(folder, &["config", "--get", HOOKS_PATH])? {
            return Ok(Some(format!("git's {HOOKS_PATH} is set to {elsewhere:?}")));
        }
        for hook in GitHook::value_variants() {
            let path = hooks.join(hook.to_string());
            let why = match self.there_at(&path)? {
                There::Nothing | There::AsWritten(_) => continue,
                There::AnothersFile => "is there already",
                There::ChangedSince => "was changed since wf wrote it",
            };
            return Ok(Some(format!("{} {why}", path.display())));
        }
        let top = asks_git(folder, &["rev-parse", "--show-toplevel"])?.unwrap_or_default();
        let managers = A_HOOK_MANAGERS
            .iter()
            .map(|name| Path::new(&top).join(name))
            .find(|file| file.symlink_metadata().is_ok());
        Ok(managers.map(|file| format!("{} belongs to a hook manager", file.display())))
    }

    pub(crate) fn write_git_hooks(&self, folder: &Path) -> anyhow::Result<GitHooksInstalled> {
        let hooks = where_git_keeps_hooks(folder)?;
        if let Some(why) = self.has_hooks_already(folder, &hooks)? {
            return Ok(GitHooksInstalled {
                hooks: Vec::new(),
                left_alone: Some(format!("{why}, so nothing was written.")),
                lines_to_add: GitHook::value_variants()
                    .iter()
                    .map(|hook| LineToAdd {
                        hook: *hook,
                        line: self.line_to_add(*hook),
                    })
                    .collect(),
            });
        }
        std::fs::create_dir_all(&hooks)
            .with_context(|| format!("cannot make {}", hooks.display()))?;
        let mut written = Vec::new();
        for hook in GitHook::value_variants() {
            let path = hooks.join(hook.to_string());
            let text = self.git_hook(*hook);
            let done = match self.there_at(&path)? {
                There::AsWritten(there) if there == text => Done::Unchanged,
                There::AsWritten(_) => Done::Updated,
                _ => Done::Added,
            };
            if done != Done::Unchanged {
                replace(&path, &text, true)?;
            }
            written.push(HookDone {
                hook: *hook,
                path,
                done,
            });
        }
        Ok(GitHooksInstalled {
            hooks: written,
            left_alone: None,
            lines_to_add: Vec::new(),
        })
    }

    pub(crate) fn git_hooks_there(&self, folder: &Path) -> anyhow::Result<GitHooksThere> {
        let hooks = where_git_keeps_hooks(folder)?;
        let mut there = GitHooksThere::default();
        for hook in GitHook::value_variants() {
            let path = hooks.join(hook.to_string());
            match self.there_at(&path)? {
                There::Nothing | There::AnothersFile => {}
                There::ChangedSince => there.changed_since.push(path),
                There::AsWritten(_) => there.as_written.push(path),
            }
        }
        Ok(there)
    }

    pub(crate) fn remove_git_hooks(&self, folder: &Path) -> anyhow::Result<GitHooksInstalled> {
        let hooks = where_git_keeps_hooks(folder)?;
        let mut removed = Vec::new();
        let mut changed = Vec::new();
        for hook in GitHook::value_variants() {
            let path = hooks.join(hook.to_string());
            match self.there_at(&path)? {
                There::Nothing | There::AnothersFile => {}
                There::ChangedSince => changed.push(path.display().to_string()),
                There::AsWritten(_) => {
                    std::fs::remove_file(&path)
                        .with_context(|| format!("cannot remove {}", path.display()))?;
                    removed.push(HookDone {
                        hook: *hook,
                        path,
                        done: Done::Removed,
                    });
                }
            }
        }
        let left_alone = (!changed.is_empty()).then(|| {
            format!(
                "Left as it is, since it was changed after wf wrote it: {}. Take wf's lines out of it by hand.",
                changed.join(", ")
            )
        });
        Ok(GitHooksInstalled {
            hooks: removed,
            left_alone,
            lines_to_add: Vec::new(),
        })
    }
}
