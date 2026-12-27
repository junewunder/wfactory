use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use packages::{BothEnds, BuiltFrom, Files, Package, Reads, Workspace};
use regex::Regex;
use tempfile::TempDir;

use crate::already_passed::OnFiles;
use crate::check::{Globs, RunCheck};
use crate::files_here::{git_tree_of, with_submodules_of};
use crate::git::Git;
use crate::listed_targets::TARGET_PLACE;
use crate::needed_checks::OperatorCheck;
use crate::ready_first::Readiness;
use crate::{DEFAULT_GIT_LIMIT, Error};

pub const PACKAGE_PLACE: &str = "{package}";
pub const DIRECTORY_PLACE: &str = "{directory}";
const BEFORE_ITS_PACKAGE: char = ':';
const BLOB: &str = "blob";
const LINK_MODE: &str = "120000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EachPackage {
    workspace: Workspace,
    reached_from_outside_by: Option<Vec<String>>,
    pass_holds_by_its_files: bool,
}

impl EachPackage {
    pub fn of_cargo() -> EachPackage {
        EachPackage::of(Workspace::Cargo)
    }

    pub fn of_javascript() -> EachPackage {
        EachPackage::of(Workspace::JavaScript)
    }

    fn of(workspace: Workspace) -> EachPackage {
        EachPackage {
            workspace,
            reached_from_outside_by: None,
            pass_holds_by_its_files: false,
        }
    }

    pub fn pass_holds_by_its_files(self) -> EachPackage {
        EachPackage {
            pass_holds_by_its_files: true,
            ..self
        }
    }

    pub fn reached_from_outside_by(
        self,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> EachPackage {
        EachPackage {
            reached_from_outside_by: Some(patterns.into_iter().map(Into::into).collect()),
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForPackages {
    pub(crate) workspace: Workspace,
    from_outside: Option<Globs>,
    pub(crate) pass_holds_by_its_files: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OnePackage {
    workspace: Workspace,
    directory: String,
}

#[derive(Clone, Copy)]
pub(crate) struct PackageFiles<'a> {
    pub(crate) files: OnFiles<'a>,
    pub(crate) of: &'a OnePackage,
    pub(crate) checkout: &'a Path,
}

impl PackageFiles<'_> {
    pub(crate) fn may_be_those_in(&self, check: &RunCheck, ran_on: &str) -> Result<bool, Error> {
        let tree = format!("{}^{{tree}}", git_tree_of(ran_on));
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let is_kept = git.ran(self.checkout, &["cat-file", "-e", &tree])?.code == Some(0);
        if !is_kept {
            return Ok(true);
        }
        let then = package_files_in(ran_on, self.checkout, check, self.of)?;
        Ok(then.is_none_or(|then| self.files.may_be_those_of_a_run_on(&then)))
    }
}

impl ForPackages {
    pub(crate) fn of(check: &RunCheck, each: EachPackage) -> Result<ForPackages, Error> {
        if !has_a_place(&check.command) {
            return Err(Error::NoPlaceForAPackage {
                check: check.name.clone(),
            });
        }
        let from_outside = each
            .reached_from_outside_by
            .map(|patterns| {
                Globs::new(patterns, |pattern, why| Error::BadCoveredPattern {
                    check: check.name.clone(),
                    pattern,
                    why,
                })
            })
            .transpose()?;
        Ok(ForPackages {
            workspace: each.workspace,
            from_outside,
            pass_holds_by_its_files: each.pass_holds_by_its_files,
        })
    }

    pub(crate) fn passing_on_exact_files_alone(self) -> ForPackages {
        ForPackages {
            pass_holds_by_its_files: false,
            ..self
        }
    }

    pub(crate) fn pass_holds_for(&self, package: &Package) -> Option<OnePackage> {
        self.pass_holds_by_its_files.then(|| OnePackage {
            workspace: self.workspace,
            directory: package.directory().to_owned(),
        })
    }

    pub(crate) fn is_reached_from_outside_by(&self, path: &str) -> bool {
        self.from_outside
            .as_ref()
            .is_none_or(|patterns| patterns.matches(path))
    }
}

pub(crate) fn name_with_a_place(check: &RunCheck) -> String {
    let place = match has_a_place_for_the_name(check) {
        true => PACKAGE_PLACE,
        false => DIRECTORY_PLACE,
    };
    format!("{}{BEFORE_ITS_PACKAGE}{place}", check.name)
}

fn has_a_place_for_the_name(check: &RunCheck) -> bool {
    check
        .command
        .iter()
        .any(|word| word.contains(PACKAGE_PLACE))
}

pub(crate) fn package_asked_for<'n>(check: &RunCheck, name: &'n str) -> Option<&'n str> {
    name.strip_prefix(&check.name)?
        .strip_prefix(BEFORE_ITS_PACKAGE)
}

pub fn has_a_place(command: &[String]) -> bool {
    [PACKAGE_PLACE, DIRECTORY_PLACE]
        .iter()
        .any(|place| command.iter().any(|word| word.contains(place)))
}

pub fn is_the_word_with_its_places_filled(word: &str, typed: &str) -> bool {
    let one_place = word
        .replace(PACKAGE_PLACE, DIRECTORY_PLACE)
        .replace(TARGET_PLACE, DIRECTORY_PLACE);
    let mut between: Vec<&str> = one_place.split(DIRECTORY_PLACE).collect();
    let after = between.pop().unwrap_or_default();
    let Some((before, between)) = between.split_first() else {
        return typed == word;
    };
    let mut left = typed.strip_prefix(before);
    for text in between {
        left = left.and_then(|left| {
            let filled = left.chars().next()?.len_utf8();
            Some(left[filled..].split_once(text)?.1)
        });
    }
    left.and_then(|left| left.strip_suffix(after))
        .is_some_and(|filled| !filled.is_empty())
}

fn in_places(word: &str, package: &str, directory: &str) -> String {
    let mut parts = word.split(PACKAGE_PLACE);
    let first = parts.next().unwrap_or_default();
    parts.fold(first.replace(DIRECTORY_PLACE, directory), |word, part| {
        word + package + &part.replace(DIRECTORY_PLACE, directory)
    })
}

fn filled(check: &RunCheck, package: &str, directory: &str) -> RunCheck {
    let called = match has_a_place_for_the_name(check) {
        true => package,
        false => directory,
    };
    RunCheck {
        name: format!("{}{BEFORE_ITS_PACKAGE}{called}", check.name),
        command: check
            .command
            .iter()
            .map(|word| in_places(word, package, directory))
            .collect(),
        ..check.clone()
    }
}

pub(crate) fn on_package(check: &RunCheck, package: &Package) -> RunCheck {
    filled(check, &package.name, package.directory())
}

pub(crate) fn readiness_on(readiness: &Readiness, package: &Package) -> Readiness {
    readiness.with_each_word(|word| in_places(word, &package.name, package.directory()))
}

pub(crate) fn started_as(check: &RunCheck, command: &[String]) -> Option<RunCheck> {
    let command = command.get(..check.command.len())?;
    let mut found: [Option<String>; 2] = [None, None];
    for (word, started) in check.command.iter().zip(command) {
        for (found, place) in found.iter_mut().zip([PACKAGE_PLACE, DIRECTORY_PLACE]) {
            if found.is_none() && word.contains(place) {
                *found = Some(in_its_place(word, place, started)?);
            }
        }
    }
    let [package, directory] = found.map(Option::unwrap_or_default);
    Some(filled(check, &package, &directory)).filter(|check| check.command == command)
}

fn in_its_place(word: &str, place: &str, started: &str) -> Option<String> {
    let (before, after) = word.split_once(place)?;
    let any = |text: &str| {
        regex::escape(text)
            .replace(&regex::escape(PACKAGE_PLACE), ".+")
            .replace(&regex::escape(DIRECTORY_PLACE), ".+")
    };
    let pattern = format!("(?s)^{}(.+){}$", any(before), any(after));
    let found = Regex::new(&pattern).ok()?.captures(started)?;
    Some(found[1].to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CalledFor {
    pub(crate) offered: usize,
    pub(crate) check: OperatorCheck,
    pub(crate) package: Option<String>,
    pub(crate) package_files: Option<String>,
    pub(crate) covers: Option<Vec<String>>,
    pub(crate) by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PackagesUnread {
    pub check: String,
    pub why: String,
}

impl PackagesUnread {
    pub fn in_words(&self) -> String {
        format!(
            "The packages {} runs for could not be told apart, so it is called for on every one that was found: {}.",
            self.check,
            self.why.trim_end_matches('.')
        )
    }
}

impl CalledFor {
    pub(crate) fn files_of_its_package<'a>(
        &'a self,
        checkout: &'a Path,
        on: fn(&'a str) -> OnFiles<'a>,
    ) -> Option<PackageFiles<'a>> {
        Some(PackageFiles {
            files: on(self.package_files.as_deref()?),
            of: self.check.pass_holds_for()?,
            checkout,
        })
    }
}

pub(crate) struct Calls {
    pub(crate) checks: Vec<CalledFor>,
    pub(crate) unread: Vec<PackagesUnread>,
}

pub(crate) fn calls_of(
    checks: &[OperatorCheck],
    checkout: &Path,
    (from, to): (&str, &str),
    changed: &[String],
) -> Result<Calls, Error> {
    let mut read: BTreeMap<Workspace, BothEnds> = BTreeMap::new();
    let mut entries = None;
    let mut calls = Calls {
        checks: Vec::new(),
        unread: Vec::new(),
    };
    for (offered, check) in checks.iter().enumerate() {
        let by = check.called_for_by(changed);
        if by.is_empty() {
            continue;
        }
        let covers = check.covered_patterns().map(<[String]>::to_vec);
        let Some(packages) = check.packages() else {
            calls.checks.push(CalledFor {
                offered,
                check: check.clone(),
                package: None,
                package_files: None,
                covers,
                by,
            });
            continue;
        };
        let workspace = packages.workspace;
        let ends = match read.entry(workspace) {
            std::collections::btree_map::Entry::Occupied(ends) => ends.into_mut(),
            std::collections::btree_map::Entry::Vacant(unread) => {
                let before = WrittenOut::of_tree(checkout, from, workspace)?;
                let after = WrittenOut::of_tree(checkout, git_tree_of(to), workspace)?;
                unread.insert(BothEnds::read(workspace, before.files(), after.files()))
            }
        };
        if let Some(why) = ends.unread() {
            warn_of_unread(&check.run, checkout);
            calls.unread.push(PackagesUnread {
                check: check.run.name.clone(),
                why: why.to_owned(),
            });
        }
        let reached = ends.reached_by(&by, |path| packages.is_reached_from_outside_by(path));
        for reached in reached {
            let on_it = check.on_one_package(reached.package);
            let package_files = match (on_it.pass_holds_for(), ends.packages_now()) {
                (Some(_), Some(now)) => {
                    let entries = match &mut entries {
                        Some(entries) => entries,
                        unread => unread.insert(Entries::of(checkout, to)?),
                    };
                    entries.of_package(reached.package, now)?
                }
                _ => None,
            };
            calls.checks.push(CalledFor {
                offered,
                check: on_it,
                package: Some(reached.package.name.clone()),
                package_files,
                covers: covers.clone(),
                by: reached.by,
            });
        }
    }
    Ok(calls)
}

fn warn_of_unread(check: &RunCheck, checkout: &Path) {
    tracing::warn!(
        name: "check.packages_unread",
        check = check.name,
        checkout = %checkout.display(),
        "check.packages_unread"
    );
}

pub(crate) fn package_files_in(
    files: &str,
    checkout: &Path,
    check: &RunCheck,
    of: &OnePackage,
) -> Result<Option<String>, Error> {
    let written = WrittenOut::of_tree(checkout, git_tree_of(files), of.workspace)?;
    let Ok(packages) = of.workspace.packages(written.files()) else {
        warn_of_unread(check, checkout);
        return Ok(None);
    };
    match packages
        .iter()
        .find(|package| package.directory() == of.directory)
    {
        Some(package) => Entries::of(checkout, files)?.of_package(package, &packages),
        None => Ok(None),
    }
}

struct Entries<'a> {
    checkout: &'a Path,
    files: &'a str,
    listed: Vec<u8>,
}

impl<'a> Entries<'a> {
    fn of(checkout: &'a Path, files: &'a str) -> Result<Entries<'a>, Error> {
        let args = ["ls-tree", "-r", "-z", "--full-tree", git_tree_of(files)];
        Ok(Entries {
            checkout,
            files,
            listed: Git::limited_to(DEFAULT_GIT_LIMIT).bytes(checkout, &args, None)?,
        })
    }

    fn of_package(&self, package: &Package, packages: &[Package]) -> Result<Option<String>, Error> {
        let Some(built_from) = BuiltFrom::of(package, packages) else {
            return Ok(None);
        };
        let mut kept = Vec::new();
        for entry in self.listed.split_inclusive(|byte| *byte == 0) {
            let path = entry.splitn(2, |byte| *byte == b'\t').nth(1);
            let path = String::from_utf8_lossy(path.unwrap_or_default());
            if built_from.or_no_package_holds(path.trim_end_matches('\0')) {
                kept.extend_from_slice(entry);
            }
        }
        let dir = tempfile::tempdir().map_err(io("make a folder in", &std::env::temp_dir()))?;
        let index = dir.path().join("index").to_string_lossy().into_owned();
        let env = [("GIT_INDEX_FILE", index.as_str())];
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let enter = ["update-index", "-z", "--index-info"];
        git.bytes_with(self.checkout, &enter, &env, Some(&kept))?;
        let written = git.bytes_with(self.checkout, &["write-tree", "--missing-ok"], &env, None)?;
        let tree = String::from_utf8_lossy(&written).trim_end().to_owned();
        Ok(Some(with_submodules_of(self.files, &tree)))
    }
}

pub(crate) fn packages_in(
    workspace: Workspace,
    checkout: &Path,
    tree: &str,
) -> Result<Vec<Package>, Error> {
    let written = WrittenOut::of_tree(checkout, tree, workspace)?;
    Ok(workspace.packages_or_every_manifests(written.files()))
}

struct WrittenOut {
    dir: TempDir,
    paths: Vec<String>,
}

impl WrittenOut {
    fn files(&self) -> Files<'_> {
        Files {
            root: self.dir.path(),
            paths: &self.paths,
        }
    }

    fn of_tree(checkout: &Path, tree: &str, workspace: Workspace) -> Result<WrittenOut, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let listed = git.bytes(
            checkout,
            &["ls-tree", "-r", "-z", "--full-tree", tree],
            None,
        )?;
        let mut with_text = Vec::new();
        let mut paths = Vec::new();
        let mut files = Vec::new();
        for blob in listed.split(|byte| *byte == 0).filter_map(blob_in) {
            let path = blob.path.clone();
            match workspace.reads(&path) {
                Reads::Nothing => continue,
                Reads::ThatItIsThere => files.push((path.clone(), Holds::Text(Vec::new()))),
                Reads::ItsText => with_text.push(blob),
            }
            paths.push(path);
        }
        let mut asked = String::new();
        for blob in &with_text {
            asked.push_str(&blob.id);
            asked.push('\n');
        }
        let texts = git.bytes(checkout, &["cat-file", "--batch"], Some(asked.as_bytes()))?;
        let mut rest = texts.as_slice();
        for Blob {
            path, is_a_link, ..
        } in with_text
        {
            let (text, after) = next_blob(rest).ok_or_else(|| Error::Io {
                what: "read from git",
                path: path.clone().into(),
                source: std::io::Error::other("git cat-file answered with no such file"),
            })?;
            let holds = match is_a_link {
                true => Holds::LinkTo(OsStr::from_bytes(text).into()),
                false => Holds::Text(text.to_vec()),
            };
            files.push((path, holds));
            rest = after;
        }
        let dir = tempfile::tempdir().map_err(io("make a folder in", &std::env::temp_dir()))?;
        for (path, holds) in files {
            let path = dir.path().join(path);
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(io("create", folder))?;
            }
            match holds {
                Holds::Text(text) => std::fs::write(&path, text),
                Holds::LinkTo(target) => std::os::unix::fs::symlink(target, &path),
            }
            .map_err(io("write", &path))?;
        }
        Ok(WrittenOut { dir, paths })
    }
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    move |source| Error::Io {
        what,
        path: path.to_path_buf(),
        source,
    }
}

struct Blob {
    id: String,
    path: String,
    is_a_link: bool,
}

enum Holds {
    Text(Vec<u8>),
    LinkTo(PathBuf),
}

fn blob_in(line: &[u8]) -> Option<Blob> {
    let line = String::from_utf8_lossy(line);
    let (entry, path) = line.split_once('\t')?;
    let mut fields = entry.split(' ');
    let is_a_link = fields.next()? == LINK_MODE;
    (fields.next()? == BLOB).then_some(())?;
    Some(Blob {
        id: fields.next()?.to_owned(),
        path: path.to_owned(),
        is_a_link,
    })
}

fn next_blob(answer: &[u8]) -> Option<(&[u8], &[u8])> {
    let ends = answer.iter().position(|byte| *byte == b'\n')?;
    let head = std::str::from_utf8(&answer[..ends]).ok()?;
    let size: usize = head.rsplit_once(' ')?.1.parse().ok()?;
    let text = answer.get(ends + 1..)?;
    Some((text.get(..size)?, text.get(size + 1..)?))
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{filled, in_its_place, started_as};
    use crate::check::RunCheck;

    fn check(command: &[&str]) -> RunCheck {
        RunCheck {
            name: String::from("test"),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: crate::MustRunTests::OnATarget,
        }
    }

    #[test]
    fn the_check_of_a_package_is_known_again_by_the_command_it_was_started_with() {
        for (command, name) in [
            (vec!["cargo", "test", "-p", "{package}"], "test:@s/a"),
            (
                vec!["npm", "test", "--prefix={directory}"],
                "test:packages/a",
            ),
            (
                vec!["sh", "-c", "cd {directory} && test {package} {package}"],
                "test:@s/a",
            ),
        ] {
            let check = check(&command);
            let of_a = filled(&check, "@s/a", "packages/a");
            assert_eq!(of_a.name, name);
            assert_eq!(started_as(&check, &of_a.command).as_ref(), Some(&of_a));
            let with_a_target = [of_a.command.clone(), vec![String::from("--lib")]].concat();
            assert_eq!(started_as(&check, &with_a_target), Some(of_a));
            assert_eq!(started_as(&check, &[String::from("make")]), None);
        }
        assert_eq!(in_its_place("-p{package}", "{package}", "-q"), None);
    }

    #[test]
    fn a_package_named_as_a_place_is_put_in_as_it_is() {
        let check = check(&["{package}", "{directory}"]);
        let odd = filled(&check, "{directory}", "a");
        assert_eq!(odd.command, ["{directory}", "a"]);
    }
}
