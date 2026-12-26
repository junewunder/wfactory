use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use os::LetterCase;
use wf::guard::{HOOK_LAUNCHER, HOOK_LAUNCHER_MARK, where_it_is_or_would_be};

use crate::git::{Git, fields, path_of};

struct AppFolder {
    folder: &'static str,
    files: &'static [&'static str],
    folders: &'static [&'static str],
    beside_the_folder: &'static [&'static str],
    a_persons_are_in: &'static [Named],
}

enum Named {
    Itself(&'static str),
    Below(&'static str, &'static str),
}

const APPS: [AppFolder; 7] = [
    AppFolder {
        folder: ".claude",
        files: &["settings.json", "settings.local.json"],
        folders: &["hooks"],
        beside_the_folder: &[],
        a_persons_are_in: &[Named::Itself("CLAUDE_CONFIG_DIR")],
    },
    AppFolder {
        folder: ".codex",
        files: &["config.toml", "hooks.json"],
        folders: &["hooks", "rules"],
        beside_the_folder: &[],
        a_persons_are_in: &[Named::Itself("CODEX_HOME")],
    },
    AppFolder {
        folder: ".cursor",
        files: &["hooks.json", "cli.json", "cli-config.json"],
        folders: &["hooks"],
        beside_the_folder: &[],
        a_persons_are_in: &[],
    },
    AppFolder {
        folder: ".gemini",
        files: &["settings.json"],
        folders: &["hooks", "policies"],
        beside_the_folder: &[],
        a_persons_are_in: &[Named::Below("GEMINI_CLI_HOME", ".gemini")],
    },
    AppFolder {
        folder: ".copilot",
        files: &["config.json", "settings.json"],
        folders: &["hooks"],
        beside_the_folder: &[],
        a_persons_are_in: &[Named::Itself("COPILOT_HOME")],
    },
    AppFolder {
        folder: ".github",
        files: &["copilot/settings.json", "copilot/settings.local.json"],
        folders: &["hooks"],
        beside_the_folder: &[],
        a_persons_are_in: &[],
    },
    AppFolder {
        folder: ".opencode",
        files: &["opencode.json", "opencode.jsonc", "config.json"],
        folders: &["plugin", "plugins"],
        beside_the_folder: &["opencode.json", "opencode.jsonc"],
        a_persons_are_in: &[
            Named::Itself("OPENCODE_CONFIG_DIR"),
            Named::Below("XDG_CONFIG_HOME", "opencode"),
            Named::Below("HOME", ".config/opencode"),
        ],
    },
];
const CLAUDE_CODES_OWN_RECORD: &str = ".claude.json";
const HOOK_FOLDERS_ARE_CALLED: [&str; 2] = ["hooks", "husky"];
const MADE_BY_HUSKY: &str = "_";
const RUNS_THE_FILE: u32 = 0o111;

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

fn settings_in(top: &Path) -> impl Iterator<Item = PathBuf> {
    APPS.iter().flat_map(|app| {
        let beside = app.beside_the_folder.iter().map(|file| top.join(file));
        app.places()
            .map(|place| top.join(app.folder).join(place))
            .chain(beside)
    })
}

pub fn has_a_name_that_may_hold(file: &Path) -> bool {
    let file = LetterCase::around(file).as_compared(file);
    let is_called = |names: &[&str]| {
        file.file_name()
            .is_some_and(|name| names.iter().any(|called| name == *called))
    };
    let is_settings = APPS.iter().any(|app| {
        is_called(app.beside_the_folder)
            || file.ancestors().any(|above| {
                above.ends_with(app.folder)
                    && file
                        .strip_prefix(above)
                        .is_ok_and(|below| below == Path::new("") || app.is_changed_by(below))
            })
    });
    let is_by_the_git_hooks = file.iter().any(|part| {
        let part = part.to_string_lossy();
        HOOK_FOLDERS_ARE_CALLED
            .iter()
            .any(|called| part.contains(called))
    });
    is_settings || is_called(&[HOOK_LAUNCHER]) || is_by_the_git_hooks
}

pub fn checkout_around(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|above| above.join(".git").exists())
        .map(Path::to_path_buf)
}

pub struct PersonsFolders {
    folders: Vec<PathBuf>,
    places: Vec<PathBuf>,
    records: Vec<PathBuf>,
}

impl PersonsFolders {
    pub fn here() -> PersonsFolders {
        PersonsFolders::named_by(|name| std::env::var_os(name).map(PathBuf::from))
    }

    fn named_by(variable: impl Fn(&str) -> Option<PathBuf>) -> PersonsFolders {
        let home = variable("HOME");
        let mut folders = Vec::new();
        let mut places = Vec::new();
        for app in &APPS {
            let named = app.a_persons_are_in.iter().filter_map(|named| match named {
                Named::Itself(name) => variable(name),
                Named::Below(name, folder) => variable(name).map(|around| around.join(folder)),
            });
            let usual = home.as_ref().map(|home| home.join(app.folder));
            for folder in named.chain(usual).filter(|folder| folder.is_absolute()) {
                places.extend(
                    app.places()
                        .map(|place| where_it_is_or_would_be(&folder.join(place))),
                );
                folders.push(where_it_is_or_would_be(&folder));
            }
        }
        let records = [home, variable("CLAUDE_CONFIG_DIR")]
            .into_iter()
            .flatten()
            .map(|folder| where_it_is_or_would_be(&folder.join(CLAUDE_CODES_OWN_RECORD)))
            .collect();
        PersonsFolders {
            folders,
            places,
            records,
        }
    }

    pub fn settings_changed_by(&self, file: &Path) -> bool {
        let case = LetterCase::around(file);
        let mut themselves = self.records.iter().chain(&self.folders);
        themselves.any(|place| is_the_same(case, place, file))
            || self
                .places
                .iter()
                .any(|place| case.below(place, file).is_some())
    }
}

fn is_the_same(case: LetterCase, one: &Path, other: &Path) -> bool {
    case.below(one, other)
        .is_some_and(|rest| rest.as_os_str().is_empty())
}

struct HooksFolder {
    folder: PathBuf,
    linked_from_it: Vec<PathBuf>,
    is_configured: bool,
}

impl HooksFolder {
    fn at(named: &Path, is_configured: bool) -> HooksFolder {
        let named = match named.parent() {
            Some(husky) if named.ends_with(MADE_BY_HUSKY) => husky,
            _ => named,
        };
        let folder = where_it_is_or_would_be(named);
        let linked_from_it = folder
            .read_dir()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
            .map(|entry| where_it_is_or_would_be(&entry.path()))
            .collect();
        HooksFolder {
            folder,
            linked_from_it,
            is_configured,
        }
    }

    fn is_changed_by(&self, file: &Path, top: Option<&Path>) -> bool {
        let holds_the_whole_checkout = top.is_some_and(|top| top.starts_with(&self.folder));
        let is_inside = if holds_the_whole_checkout {
            file.parent() == Some(&self.folder) && may_be_run(file)
        } else {
            file.starts_with(&self.folder)
        };
        let is_around_it = self.is_configured
            && top.is_some_and(|top| file != top && file.starts_with(top))
            && self.folder.starts_with(file);
        is_inside || is_around_it || self.linked_from_it.iter().any(|linked| linked == file)
    }
}

fn may_be_run(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|about| about.is_file() && about.permissions().mode() & RUNS_THE_FILE != 0)
}

struct Checkout {
    settings: Vec<PathBuf>,
    settings_lead_to: Vec<PathBuf>,
    hooks: Option<HooksFolder>,
}

impl Checkout {
    fn at(top: &Path, hooks_path: Option<&Path>) -> Checkout {
        let settings: Vec<PathBuf> = settings_in(top).collect();
        Checkout {
            settings_lead_to: settings
                .iter()
                .map(|place| where_it_is_or_would_be(place))
                .collect(),
            settings,
            hooks: hooks_path
                .filter(|set| !set.is_absolute())
                .map(|set| HooksFolder::at(&top.join(set), true)),
        }
    }

    fn has_settings_that_lead_to(&self, file: &Path) -> bool {
        let case = LetterCase::around(file);
        self.settings_lead_to
            .iter()
            .any(|place| case.below(place, file).is_some())
    }

    fn has_settings_changed_by(&self, file: &Path, top: &Path) -> bool {
        let case = LetterCase::around(file);
        self.has_settings_that_lead_to(file)
            || self.settings.iter().any(|place| {
                let is_around_it = || case.below(file, place).is_some();
                case.below(place, file).is_some() || is_around_it() && file != top && place.exists()
            })
    }
}

pub struct Repository {
    shared: PathBuf,
    own_top: Option<PathBuf>,
    hooks_path: Option<PathBuf>,
    hooks_of_all_checkouts: Option<HooksFolder>,
    checkouts: BTreeMap<PathBuf, Option<Checkout>>,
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
        let hooks_path = set.pop();
        let hooks_of_all_checkouts = match &hooks_path {
            None => Some(HooksFolder::at(&shared.join("hooks"), false)),
            Some(set) => set.is_absolute().then(|| HooksFolder::at(set, true)),
        };
        let own_top = checkout_around(&where_it_is_or_would_be(folder));
        let checkouts = own_top
            .iter()
            .map(|top| {
                let own = Checkout::at(top, hooks_path.as_deref());
                (top.clone(), Some(own))
            })
            .collect();
        Ok(Repository {
            shared,
            own_top,
            hooks_path,
            hooks_of_all_checkouts,
            checkouts,
        })
    }

    pub fn holds_by(&mut self, file: &Path) -> anyhow::Result<Option<Holds>> {
        let top = checkout_around(file);
        if let Some(top) = &top
            && !self.checkouts.contains_key(top)
        {
            let is_here = shared_by_its_checkouts(top).is_ok_and(|shared| shared == self.shared);
            let checkout = is_here.then(|| Checkout::at(top, self.hooks_path.as_deref()));
            self.checkouts.insert(top.clone(), checkout);
        }
        let holds = self.is_held_by(file, top.as_deref());
        match holds {
            Some(_) if is_reviewed_before_it_holds(file, top.as_deref())? => Ok(None),
            holds => Ok(holds),
        }
    }

    fn is_held_by(&self, file: &Path, top: Option<&Path>) -> Option<Holds> {
        let checkout_at = |top: &Path| self.checkouts.get(top)?.as_ref();
        let own = self.own_top.as_deref().and_then(checkout_at);
        let around_it = top.and_then(|top| Some((top, checkout_at(top)?)));
        let is_settings = own.is_some_and(|own| own.has_settings_that_lead_to(file))
            || around_it.is_some_and(|(top, here)| here.has_settings_changed_by(file, top));
        let hooks = [
            self.hooks_of_all_checkouts.as_ref(),
            own.and_then(|own| own.hooks.as_ref()),
            around_it.and_then(|(_, here)| here.hooks.as_ref()),
        ];
        if is_settings {
            Some(Holds::Settings)
        } else if around_it.is_some() && is_wfs_hook_launcher(file) {
            Some(Holds::HookLauncher)
        } else if file.symlink_metadata().is_ok()
            && hooks
                .into_iter()
                .flatten()
                .any(|hooks| hooks.is_changed_by(file, top))
        {
            Some(Holds::GitHooks)
        } else {
            None
        }
    }
}

fn is_wfs_hook_launcher(file: &Path) -> bool {
    let is_called_so = file.file_name().is_some_and(|name| name == HOOK_LAUNCHER);
    is_called_so
        && std::fs::read(file).is_ok_and(|text| {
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
                "XDG_CONFIG_HOME" => "/no-config/xdg",
                "OPENCODE_CONFIG_DIR" => "/no-config/open",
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
            ("/no-config/xdg/opencode/opencode.json", true),
            ("/no-config/open/plugins/a.ts", true),
            ("/no-home/.config/opencode/opencode.jsonc", true),
            ("/no-home/.opencode/plugin/a.ts", true),
            ("/no-config/xdg/opencode/themes/a.json", false),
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

    #[test]
    fn a_persons_settings_are_theirs_in_any_case_only_where_case_does_not_matter() {
        let made = tempfile::tempdir().unwrap();
        let home = made.path().canonicalize().unwrap();
        std::fs::write(home.join(".git"), "gitdir: ../store").unwrap();
        let person = PersonsFolders::named_by(|name| (name == "HOME").then(|| home.clone()));
        let in_another_case = [
            ".claude/Settings.json",
            ".Claude/hooks/a.sh",
            ".CLAUDE",
            ".Claude.json",
        ];
        let is_theirs = |file: &str| {
            let file = home.join(file);
            person.settings_changed_by(&file)
        };
        if !home.join(".GIT").exists() {
            for file in in_another_case {
                assert!(!is_theirs(file), "{file}");
            }
            std::fs::hard_link(home.join(".git"), home.join(".GIT")).unwrap();
        }
        for file in in_another_case {
            assert!(is_theirs(file), "{file}");
        }
        assert!(!is_theirs(".claude/Projects/a.jsonl"));
    }
}
