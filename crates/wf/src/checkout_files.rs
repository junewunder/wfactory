use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::first_look::work_tree::{git_folder_of, repository_of};
use crate::logging::STATE_DIR_NAME;

const GIT: &str = ".git";
const CHANGES_WHERE_GIT_LOOKS: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];
const SETTINGS: &str = "config";
const SETTINGS_OF_ONE_TREE: &str = "config.worktree";

#[derive(Debug, PartialEq, Eq)]
pub struct SurelyFound {
    pub top: PathBuf,
    own: PathBuf,
    store: PathBuf,
}

impl SurelyFound {
    pub fn here() -> Option<SurelyFound> {
        let is_led_elsewhere = CHANGES_WHERE_GIT_LOOKS
            .iter()
            .any(|name| std::env::var_os(name).is_some());
        if is_led_elsewhere {
            return None;
        }
        match crate::logging::serving_superproject() {
            Some(top) => SurelyFound::around(top),
            None => SurelyFound::around(&std::env::current_dir().ok()?),
        }
    }

    pub fn around(folder: &Path) -> Option<SurelyFound> {
        let folder = folder.canonicalize().ok()?;
        let top = folder
            .ancestors()
            .find(|above| above.join(GIT).symlink_metadata().is_ok())?;
        let found = SurelyFound {
            own: git_folder_of(top)?.canonicalize().ok()?,
            store: repository_of(top)?,
            top: top.to_path_buf(),
        };
        let is_in_a_store = folder
            .ancestors()
            .take_while(|above| *above != top)
            .any(|above| is_store(above, above));
        let is_on_one_file_system =
            folder.metadata().ok()?.dev() == found.top.metadata().ok()?.dev();
        let is_sure = !is_in_a_store
            && is_on_one_file_system
            && is_store(&found.own, &found.store)
            && found.settings_keep_files_in_the_top();
        is_sure.then_some(found)
    }

    pub fn is_linked(&self) -> bool {
        self.own != self.store
    }

    pub fn superproject(&self) -> Option<SurelyFound> {
        let outer = Self::around(self.top.parent()?)?;
        self.own
            .starts_with(outer.own.join("modules"))
            .then_some(outer)
    }

    fn settings_keep_files_in_the_top(&self) -> bool {
        (self.is_linked() || keep_files_in(&self.store, SETTINGS, &self.top))
            && keep_files_in(&self.own, SETTINGS_OF_ONE_TREE, &self.top)
    }

    pub fn state_dir(&self) -> Option<PathBuf> {
        if !self.is_linked() {
            return Some(self.top.join(STATE_DIR_NAME));
        }
        let main = self.store.parent().filter(|_| self.store.ends_with(GIT))?;
        let holds_its_files = [SETTINGS, SETTINGS_OF_ONE_TREE]
            .iter()
            .all(|settings| keep_files_in(&self.store, settings, main));
        Some(main.join(STATE_DIR_NAME)).filter(|dir| holds_its_files && dir.is_dir())
    }
}

fn is_store(own: &Path, shared: &Path) -> bool {
    own.join("HEAD").is_file() && shared.join("objects").is_dir() && shared.join("refs").is_dir()
}

fn keep_files_in(git_folder: &Path, settings: &str, top: &Path) -> bool {
    let file = git_folder.join(settings);
    if !file.exists() {
        return true;
    }
    std::fs::read_to_string(file).is_ok_and(|text| {
        text.lines().all(|line| {
            let line = line.rsplit(']').next().unwrap_or(line);
            let (key, value) = line.split_once('=').unwrap_or((line, "true"));
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "bare" => value == "false",
                "worktree" => git_folder
                    .join(value)
                    .canonicalize()
                    .is_ok_and(|named| named == top),
                _ => true,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::SurelyFound;

    fn world(script: &str) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let ran = std::process::Command::new("sh")
            .args(["-ec", script])
            .current_dir(temp.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_COUNT", "3")
            .env("GIT_CONFIG_KEY_0", "user.name")
            .env("GIT_CONFIG_VALUE_0", "a")
            .env("GIT_CONFIG_KEY_1", "user.email")
            .env("GIT_CONFIG_VALUE_1", "a@example.com")
            .env("GIT_CONFIG_KEY_2", "protocol.file.allow")
            .env("GIT_CONFIG_VALUE_2", "always")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{script}: {ran:?}");
        let top = temp.path().canonicalize().unwrap();
        (temp, top)
    }

    fn top_git_names(folder: &Path) -> Option<PathBuf> {
        let ran = std::process::Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(folder)
            .output()
            .unwrap();
        ran.status
            .success()
            .then(|| PathBuf::from(String::from_utf8(ran.stdout).unwrap().trim()))
    }

    const MAIN: &str = "git init -q main; cd main; mkdir sub; echo x > sub/a; git add .; git commit -qm first; git worktree add -q ../tree; cd ..";

    #[test]
    fn a_main_checkout_a_linked_tree_and_a_submodule_are_found_where_git_finds_them() {
        let (_temp, at) = world(&format!(
            "{MAIN}; git init -q --separate-git-dir store apart; git -C main submodule --quiet add ../main inner 2>/dev/null || git -C main submodule --quiet add \"$PWD/main\" inner"
        ));
        for folder in [
            "main",
            "main/sub",
            "tree",
            "tree/sub",
            "apart",
            "main/inner",
        ] {
            let folder = at.join(folder);
            let found = SurelyFound::around(&folder).map(|found| found.top);
            assert!(found.is_some(), "{folder:?}");
            assert_eq!(found, top_git_names(&folder), "{folder:?}");
        }
    }

    #[test]
    fn without_git_only_a_submodule_points_back_to_the_checkout_that_holds_it() {
        let (_temp, at) = world(&format!(
            r#"{MAIN}; git -C tree submodule --quiet add "$PWD/main" libs/inner; git init -q tree/independent"#
        ));
        let outer = |path: &str| {
            SurelyFound::around(&at.join(path))
                .unwrap()
                .superproject()
                .map(|found| found.top)
        };
        assert_eq!(outer("tree/libs/inner/sub"), Some(at.join("tree")));
        assert_eq!(outer("tree/independent"), None);
    }

    #[test]
    fn the_state_directory_is_the_main_checkouts_and_a_linked_tree_is_sure_of_it_once_it_is_there()
    {
        let (_temp, at) = world(MAIN);
        let state_dir = |folder: &str| SurelyFound::around(&at.join(folder)).unwrap().state_dir();
        let expected = at.join("main/.wf");
        assert_eq!(state_dir("main/sub"), Some(expected.clone()));
        assert_eq!(state_dir("tree"), None);
        std::fs::create_dir(&expected).unwrap();
        assert_eq!(state_dir("tree/sub"), Some(expected));
    }

    #[test]
    fn where_git_would_look_elsewhere_nothing_is_sure() {
        let (_temp, at) = world(&format!(
            "{MAIN}; mkdir -p main/empty/.git other; git init -q --bare main/bare; git init -q moved; git -C moved config core.worktree ../../other; git init -q turned; git -C turned config core.bare true"
        ));
        for folder in [
            "",
            "main/.git",
            "main/.git/refs",
            "main/bare",
            "main/empty",
            "moved",
            "turned",
        ] {
            assert_eq!(SurelyFound::around(&at.join(folder)), None, "{folder:?}");
        }
    }

    #[test]
    fn a_linked_tree_of_a_bare_store_named_dot_git_is_not_sure_of_a_state_directory() {
        let (_temp, at) = world(&format!(
            "{MAIN}; mkdir main/.wf; git -C main config core.bare true"
        ));
        let found = SurelyFound::around(&at.join("tree")).unwrap();
        assert_eq!(found.state_dir(), None);
    }
}
