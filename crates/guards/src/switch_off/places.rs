use std::path::{Path, PathBuf};

use wf::guard::{HOOK_LAUNCHER, HOOK_LAUNCHER_MARK, where_it_is_or_would_be};

use crate::git::{Git, fields, path_of};

struct AppFolder {
    folder: &'static str,
    files: &'static [&'static str],
    folders: &'static [&'static str],
    is_named_by: Option<Named>,
}

enum Named {
    Itself(&'static str),
    TheFolderAround(&'static str),
}

const APPS: [AppFolder; 6] = [
    AppFolder {
        folder: ".claude",
        files: &["settings.json", "settings.local.json"],
        folders: &["hooks"],
        is_named_by: Some(Named::Itself("CLAUDE_CONFIG_DIR")),
    },
    AppFolder {
        folder: ".codex",
        files: &["config.toml", "hooks.json"],
        folders: &["hooks", "rules"],
        is_named_by: Some(Named::Itself("CODEX_HOME")),
    },
    AppFolder {
        folder: ".cursor",
        files: &["hooks.json", "cli.json", "cli-config.json"],
        folders: &["hooks"],
        is_named_by: None,
    },
    AppFolder {
        folder: ".gemini",
        files: &["settings.json"],
        folders: &["hooks", "policies"],
        is_named_by: Some(Named::TheFolderAround("GEMINI_CLI_HOME")),
    },
    AppFolder {
        folder: ".copilot",
        files: &["config.json", "settings.json"],
        folders: &["hooks"],
        is_named_by: Some(Named::Itself("COPILOT_HOME")),
    },
    AppFolder {
        folder: ".github",
        files: &["copilot/settings.json", "copilot/settings.local.json"],
        folders: &["hooks"],
        is_named_by: None,
    },
];
const CLAUDE_CODES_OWN_RECORD: &str = ".claude.json";
const HOOK_FOLDERS_ARE_CALLED: [&str; 2] = ["hooks", "husky"];
const MADE_BY_HUSKY: &str = "_";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    Settings,
    HookLauncher,
    GitHooks,
}

impl Holds {
    pub fn in_words(self) -> &'static str {
        match self {
            Holds::Settings => {
                "belongs to this repository's settings and hooks for an agent app, and holds what sessions here may do"
            }
            Holds::HookLauncher => "starts the hooks that every session here is held by",
            Holds::GitHooks => "belongs to this repository's git hooks",
        }
    }
}

impl AppFolder {
    fn places(&self) -> impl Iterator<Item = &'static str> {
        self.files.iter().chain(self.folders).copied()
    }

    fn is_changed_by(&self, below: &Path) -> bool {
        self.files.iter().any(|file| below == Path::new(file))
            || self.folders.iter().any(|folder| below.starts_with(folder))
    }
}

pub fn settings_in(top: &Path) -> impl Iterator<Item = PathBuf> {
    APPS.iter()
        .flat_map(|app| app.places().map(|place| top.join(app.folder).join(place)))
}

pub fn may_hold(file: &Path) -> Vec<Holds> {
    let is_settings = file.ancestors().any(|above| {
        APPS.iter().any(|app| {
            above.ends_with(app.folder)
                && file
                    .strip_prefix(above)
                    .is_ok_and(|below| below == Path::new("") || app.is_changed_by(below))
        })
    });
    let is_a_launcher = file.file_name().is_some_and(|name| name == HOOK_LAUNCHER);
    let is_by_the_git_hooks = file.iter().any(|part| {
        let part = part.to_string_lossy();
        HOOK_FOLDERS_ARE_CALLED
            .iter()
            .any(|called| part.contains(called))
    });
    [
        is_settings.then_some(Holds::Settings),
        is_a_launcher.then_some(Holds::HookLauncher),
        is_by_the_git_hooks.then_some(Holds::GitHooks),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn checkout_around(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|above| above.join(".git").exists())
        .map(Path::to_path_buf)
}

pub struct PersonsFolders {
    folders: Vec<(PathBuf, &'static AppFolder)>,
    records: Vec<PathBuf>,
}

impl PersonsFolders {
    pub fn here() -> PersonsFolders {
        PersonsFolders::named_by(|name| std::env::var_os(name).map(PathBuf::from))
    }

    fn named_by(variable: impl Fn(&str) -> Option<PathBuf>) -> PersonsFolders {
        let home = variable("HOME");
        let mut folders = Vec::new();
        let mut records: Vec<PathBuf> = Vec::new();
        for app in &APPS {
            let named = match app.is_named_by {
                Some(Named::Itself(name)) => variable(name),
                Some(Named::TheFolderAround(name)) => {
                    variable(name).map(|around| around.join(app.folder))
                }
                None => None,
            };
            let usual = home.as_ref().map(|home| home.join(app.folder));
            let absolute = [named, usual].into_iter().flatten();
            folders.extend(
                absolute
                    .filter(|folder| folder.is_absolute())
                    .map(|folder| (folder, app)),
            );
        }
        let beside = [home, variable("CLAUDE_CONFIG_DIR")];
        for folder in beside.into_iter().flatten() {
            records.push(where_it_is_or_would_be(
                &folder.join(CLAUDE_CODES_OWN_RECORD),
            ));
        }
        PersonsFolders { folders, records }
    }

    pub fn settings_changed_by(&self, file: &Path) -> bool {
        self.records.iter().any(|record| record == file)
            || self.folders.iter().any(|(folder, app)| {
                where_it_is_or_would_be(folder) == file
                    || app
                        .places()
                        .any(|place| file.starts_with(where_it_is_or_would_be(&folder.join(place))))
            })
    }
}

pub struct Repository {
    shared: PathBuf,
    hooks_path: Option<PathBuf>,
}

fn shared_by_its_checkouts(folder: &Path) -> anyhow::Result<PathBuf> {
    let asks = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let answer = Git::new(folder, &asks).bytes()?;
    let answer = path_of(answer.strip_suffix(b"\n").unwrap_or(&answer));
    Ok(where_it_is_or_would_be(&answer))
}

impl Repository {
    pub fn around(folder: &Path) -> anyhow::Result<Repository> {
        let shared = shared_by_its_checkouts(folder)?;
        let asks = [
            "config",
            "--null",
            "--type=path",
            "--get-all",
            "core.hooksPath",
        ];
        let set = Git::new(folder, &asks).bytes()?;
        let mut set: Vec<PathBuf> = fields(&set).map(path_of).collect();
        let _ours_that_runs_no_hook = set.pop();
        Ok(Repository {
            shared,
            hooks_path: set.pop(),
        })
    }

    pub fn is_held_by(&self, file: &Path, holds: Holds) -> anyhow::Result<bool> {
        let top = checkout_around(file);
        let is_here = match &top {
            Some(top) => shared_by_its_checkouts(top)? == self.shared,
            None => false,
        };
        let is_it = match holds {
            Holds::Settings => is_here && self.changes_settings(file, top.as_deref()),
            Holds::HookLauncher => is_here && is_wfs_hook_launcher(file),
            Holds::GitHooks => {
                file.symlink_metadata().is_ok()
                    && self.has_among_its_hooks(file, top.as_deref().filter(|_| is_here))
            }
        };
        Ok(is_it && !is_reviewed_before_it_holds(file, top.as_deref())?)
    }

    fn changes_settings(&self, file: &Path, top: Option<&Path>) -> bool {
        top.is_some_and(|top| {
            settings_in(top).any(|place| {
                file.starts_with(where_it_is_or_would_be(&place))
                    || place.starts_with(file) && file != top && place.exists()
            })
        })
    }

    fn has_among_its_hooks(&self, file: &Path, top: Option<&Path>) -> bool {
        let hooks = match (&self.hooks_path, top) {
            (None, _) => self.shared.join("hooks"),
            (Some(set), _) if set.is_absolute() => set.clone(),
            (Some(set), Some(top)) => top.join(set),
            (Some(_), None) => return false,
        };
        let hooks = match hooks.parent() {
            Some(husky) if hooks.ends_with(MADE_BY_HUSKY) => husky,
            _ => &hooks,
        };
        file.starts_with(where_it_is_or_would_be(hooks))
    }
}

fn is_wfs_hook_launcher(file: &Path) -> bool {
    std::fs::read(file).is_ok_and(|text| {
        String::from_utf8_lossy(&text)
            .lines()
            .nth(1)
            .is_some_and(|line| line.starts_with(HOOK_LAUNCHER_MARK))
    })
}

fn is_reviewed_before_it_holds(file: &Path, top: Option<&Path>) -> anyhow::Result<bool> {
    let Some(tree) = top.filter(|top| lane::state_dir_of(top).is_some()) else {
        return Ok(false);
    };
    let committed = Git::new(tree, &["ls-files", "-z"]).path(file).bytes()?;
    Ok(!committed.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_persons_settings_are_found_where_the_apps_variables_put_them() {
        let person = PersonsFolders::named_by(|name| {
            let folder = match name {
                "HOME" => "/no-home",
                "CLAUDE_CONFIG_DIR" => "/no-config/claude",
                "GEMINI_CLI_HOME" => "/no-config/around",
                _ => return None,
            };
            Some(PathBuf::from(folder))
        });
        for (file, is_theirs) in [
            ("/no-home/.claude/settings.json", true),
            ("/no-home/.claude/hooks/a/b.sh", true),
            ("/no-home/.claude", true),
            ("/no-home/.claude.json", true),
            ("/no-config/claude/settings.json", true),
            ("/no-config/around/.gemini/settings.json", true),
            ("/no-home/.codex/config.toml", true),
            ("/no-home/.claude/projects/a.jsonl", false),
            ("/no-home/settings.json", false),
            ("/no-home", false),
        ] {
            assert_eq!(
                person.settings_changed_by(Path::new(file)),
                is_theirs,
                "{file}"
            );
        }
    }
}
