use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::git::{AUTHOR, Git, ToolError};
use crate::resolver::{Settled, Staged, put};
use crate::workspace::TreesHeld;
use crate::{Cx, Error};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NumberedFiles {
    directory: String,
    pattern: String,
}

#[derive(Clone, Copy)]
struct Numbered<'a> {
    number: u64,
    digits: usize,
    about: &'a str,
}

impl Numbered<'_> {
    fn named_by(self, number: u64) -> String {
        format!("{number:0digits$}-{}", self.about, digits = self.digits)
    }
}

fn numbered(name: &str) -> Option<Numbered<'_>> {
    let (digits, about) = name.split_once('-')?;
    let named = digits.bytes().all(|byte| byte.is_ascii_digit())
        && !about.is_empty()
        && !about.contains('/');
    named.then_some(Numbered {
        number: digits.parse().ok()?,
        digits: digits.len(),
        about,
    })
}

#[derive(Default)]
struct Stages {
    merged: Option<Staged>,
    before_both: Option<Staged>,
    own: Option<Staged>,
    base: Option<Staged>,
}

enum Merged {
    Whole(Staged),
    AddedOnBothSides { own: Staged, base: Staged },
}

impl Stages {
    fn merged(self) -> Option<Merged> {
        match (self.merged, self.before_both, self.own, self.base) {
            (Some(merged), None, None, None) => Some(Merged::Whole(merged)),
            (None, None, Some(own), Some(base)) => Some(Merged::AddedOnBothSides { own, base }),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct GivenNumbers {
    pub(crate) files: Vec<Settled>,
    pub(crate) renamed: Vec<String>,
}

impl NumberedFiles {
    pub(crate) fn in_directory(directory: &str) -> NumberedFiles {
        let directory = directory.trim_end_matches('/').to_owned();
        NumberedFiles {
            pattern: format!("{directory}/[0-9]*-*"),
            directory,
        }
    }

    pub(crate) fn pattern(&self) -> &String {
        &self.pattern
    }

    pub(crate) fn holds(&self, path: &str) -> bool {
        self.name_of(path).and_then(numbered).is_some()
    }

    pub(crate) fn after_those_of(
        &self,
        base: &str,
        git: &Git<'_>,
        tree: &Path,
    ) -> Result<GivenNumbers, ToolError> {
        let of_base = self.names_at(base, git, tree)?;
        let mut own = Vec::new();
        let mut kept: BTreeMap<String, Option<Staged>> = BTreeMap::new();
        let mut merged_names = BTreeSet::new();
        for (name, stages) in self.staged(git, tree)? {
            merged_names.insert(name.clone());
            match stages.merged() {
                None => return Ok(GivenNumbers::default()),
                Some(Merged::Whole(_)) if of_base.contains(&name) => {}
                Some(Merged::Whole(staged)) => own.push((name, staged)),
                Some(Merged::AddedOnBothSides { own: ours, base }) => {
                    kept.insert(name.clone(), Some(base));
                    own.push((name, ours));
                }
            }
        }
        let numbers = |names: &mut dyn Iterator<Item = &String>| -> BTreeSet<u64> {
            names
                .filter_map(|name| Some(numbered(name)?.number))
                .collect()
        };
        let renamed_from_the_base = numbers(&mut of_base.difference(&merged_names));
        let latest = numbers(&mut of_base.iter()).last().copied().unwrap_or(0);
        let mut own: Vec<(Numbered<'_>, &str, Staged)> = own
            .iter()
            .filter_map(|(name, staged)| Some((numbered(name)?, name.as_str(), staged.clone())))
            .filter(|(own, ..)| !renamed_from_the_base.contains(&own.number))
            .collect();
        own.sort_by_key(|(own, name, _)| (own.number, *name));
        let mut renamed = Vec::new();
        let mut given = BTreeMap::new();
        for ((own, name, staged), number) in own.into_iter().zip(latest + 1..) {
            if own.number == number {
                continue;
            }
            let new_name = own.named_by(number);
            renamed.push(format!("{} to {new_name}", self.path_of(name)));
            kept.entry(name.to_owned()).or_insert(None);
            given.insert(new_name, Some(staged));
        }
        kept.extend(given);
        Ok(GivenNumbers {
            files: kept
                .into_iter()
                .map(|(name, staged)| Settled {
                    file: self.path_of(&name),
                    staged,
                })
                .collect(),
            renamed,
        })
    }

    fn path_of(&self, name: &str) -> String {
        format!("{}/{name}", self.directory)
    }

    fn name_of<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix(&self.directory)?.strip_prefix('/')
    }

    fn names_at(
        &self,
        commit: &str,
        git: &Git<'_>,
        tree: &Path,
    ) -> Result<BTreeSet<String>, ToolError> {
        let inside = self.path_of("");
        let listed = git.run(
            tree,
            &["ls-tree", "-z", "--name-only", commit, "--", &inside],
        )?;
        Ok(listed
            .split('\0')
            .filter_map(|path| self.name_of(path))
            .filter(|name| numbered(name).is_some())
            .map(str::to_owned)
            .collect())
    }

    fn staged(&self, git: &Git<'_>, tree: &Path) -> Result<BTreeMap<String, Stages>, ToolError> {
        let inside = self.path_of("");
        let list = ["--literal-pathspecs", "ls-files", "-s", "-z", "--", &inside];
        let listed = git.run(tree, &list)?;
        let mut found: BTreeMap<String, Stages> = BTreeMap::new();
        for entry in listed.split('\0') {
            let Some((described, path)) = entry.split_once('\t') else {
                continue;
            };
            let Some(name) = self.name_of(path).filter(|name| numbered(name).is_some()) else {
                continue;
            };
            let [mode, object, stage] = described.split(' ').collect::<Vec<_>>()[..] else {
                continue;
            };
            let staged = Some(Staged {
                mode: mode.to_owned(),
                object: object.to_owned(),
            });
            let stages = found.entry(name.to_owned()).or_default();
            match stage {
                "0" => stages.merged = staged,
                "1" => stages.before_both = staged,
                "2" => stages.own = staged,
                _ => stages.base = staged,
            }
        }
        Ok(found)
    }
}

impl Cx<'_> {
    pub(crate) fn base_branch_in(&self, path: &Path) -> Result<Option<String>, ToolError> {
        let upstream = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        let found = self.git().ran(path, &["merge-base", "HEAD", &upstream])?;
        Ok((found.code == Some(0)).then(|| found.stdout.trim().to_owned()))
    }

    pub(crate) fn number_what_a_session_left(
        &self,
        _trees: &TreesHeld,
        path: &Path,
        seq: u32,
    ) -> Result<(), Error> {
        let git = self.git();
        for by in &self.settings.resolvers {
            let Some(files) = by.numbered() else {
                continue;
            };
            if self.numbers_left_in(files, path)?.renamed.is_empty() {
                continue;
            }
            git.run(path, &["fetch", "-q", &self.repo.remote])?;
            let given = self.numbers_left_in(files, path)?;
            if given.renamed.is_empty() {
                continue;
            }
            let name = by.name();
            put(&git, path, &given.files)?;
            let renamed = given.renamed.join(", ");
            let title = self.later_commit_title(seq, "")?;
            let message = format!(
                "{title}\n\nGive {name} the numbers after those on {}: {renamed}",
                self.repo.branch
            );
            let mut commit: Vec<&str> = AUTHOR.to_vec();
            commit.extend(["commit", "-q", "-m", &message]);
            git.run(path, &commit)?;
            tracing::info!(
                name: "session.numbered_again",
                unit = self.unit.id.0,
                attempt = self.attempt,
                resolver = name,
                renamed,
                "session.numbered_again"
            );
        }
        Ok(())
    }

    fn numbers_left_in(
        &self,
        files: &NumberedFiles,
        path: &Path,
    ) -> Result<GivenNumbers, ToolError> {
        match self.base_branch_in(path)? {
            Some(base) => files.after_those_of(&base, &self.git(), path),
            None => Ok(GivenNumbers::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::NumberedFiles;
    use crate::git::Git;
    use crate::resolver::put;

    const GIT: Git<'static> = Git::limited_to(crate::DEFAULT_GIT_LIMIT);

    fn commits(dir: &Path, removed: &[&str], added: &[&str]) -> String {
        for name in removed {
            std::fs::remove_file(dir.join("notes").join(name)).unwrap();
        }
        for name in added {
            std::fs::write(dir.join("notes").join(name), name).unwrap();
        }
        assert!(GIT.commit_all(dir, "notes").unwrap());
        GIT.head(dir).unwrap()
    }

    fn numbered_after(base: &[&str], removed: &[&str], added: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        GIT.run(dir, &["init", "-q"]).unwrap();
        std::fs::create_dir(dir.join("notes")).unwrap();
        let base = commits(dir, &[], base);
        commits(dir, removed, added);
        let files = NumberedFiles::in_directory("notes/");
        let given = files.after_those_of(&base, &GIT, dir).unwrap();
        put(&GIT, dir, &given.files).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(dir.join("notes"))
            .unwrap()
            .map(|note| note.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        left
    }

    #[test]
    fn own_files_take_the_numbers_after_the_latest_of_the_base_in_their_order() {
        for (base, added, left) in [
            (vec!["0001-a"], vec!["0002-b"], vec!["0001-a", "0002-b"]),
            (
                vec!["0001-a", "0002-b"],
                vec!["0002-lamp", "0003-lamp"],
                vec!["0001-a", "0002-b", "0003-lamp", "0004-lamp"],
            ),
            (
                vec!["0001-a", "0002-b"],
                vec!["0001-c", "0002-d", "read-me", "1"],
                vec!["0001-a", "0002-b", "0003-c", "0004-d", "1", "read-me"],
            ),
            (vec!["9-a"], vec!["9-b"], vec!["10-b", "9-a"]),
            (vec!["read-me"], vec!["0001-a"], vec!["0001-a", "read-me"]),
        ] {
            assert_eq!(
                numbered_after(&base, &[], &added),
                left,
                "{base:?} {added:?}"
            );
        }
    }

    #[test]
    fn a_file_of_the_base_that_was_only_renamed_keeps_its_number() {
        assert_eq!(
            numbered_after(&["0001-a", "0002-b"], &["0001-a"], &["0001-c", "0002-d"]),
            ["0001-c", "0002-b", "0003-d"]
        );
    }

    #[test]
    fn only_a_numbered_file_right_in_the_directory_is_held() {
        let files = NumberedFiles::in_directory("a/notes");
        assert!(files.holds("a/notes/0001-lamp.txt"));
        for other in [
            "a/notes/lamp.txt",
            "a/notes/0001-",
            "a/notes/-lamp",
            "a/notes/old/0001-lamp.txt",
            "a/notes/0001-old/lamp.txt",
            "a/notes-2/0001-lamp.txt",
            "0001-lamp.txt",
        ] {
            assert!(!files.holds(other), "{other}");
        }
    }
}
