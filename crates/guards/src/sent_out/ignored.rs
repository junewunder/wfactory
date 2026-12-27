use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use wf::guard::where_it_is_or_would_be;
use wf::report::shell::{RanIn, with_escapes_undone};

use super::tree::Tree;
use crate::git::{Git, fields, path_of};

pub(super) const IGNORES: &str = ".gitignore";
const A_VALUE: &str = "%s";
const FLAGS_OF_ECHO: [char; 3] = ['n', 'e', 'E'];

pub struct IgnoredByThen {
    git_dir: String,
    work_tree: TempDir,
    may_expose: BTreeSet<PathBuf>,
    unknown_output: BTreeSet<PathBuf>,
    edited: BTreeSet<PathBuf>,
}

enum Write<'a> {
    Replace(Option<&'a str>),
    Append(Option<&'a str>),
    Edit,
}

fn patterns_written(found: &RanIn) -> Option<String> {
    let mut command = found;
    let mut feeding = found.fed_by.iter().rev();
    loop {
        if command.has_unresolved_expansions || !command.filled_in_later.is_empty() {
            return None;
        }
        match command.ran.program.as_str() {
            "cat" if !command.ran.paths_named.is_empty() => return None,
            "cat" | "tee" if command.is_fed_by_a_pipe => {
                command = feeding
                    .next()
                    .filter(|next| next.redirected_into.is_empty())?;
            }
            "cat" | "tee" => return Some(format!("{}\n", command.given_on_its_input.as_ref()?)),
            _ => return text_it_writes(command),
        }
    }
}

fn each_write_before(tree: &Tree, ran: &[RanIn], mut write: impl FnMut(&Path, Write<'_>)) {
    for (nth, found) in ran.iter().enumerate() {
        let text = patterns_written(found);
        let output = |appends, takes_output| {
            let text = text.as_deref().filter(|_| takes_output);
            if appends {
                Write::Append(text)
            } else {
                Write::Replace(text)
            }
        };
        for target in &found.opened_for_writing {
            write(
                &target.file,
                output(target.appends, target.takes_this_commands_output),
            );
        }
        if nth + 1 == ran.len() {
            break;
        }
        if let Some(files) = tree.restored_ignores.get(&nth) {
            for file in files {
                write(file, Write::Edit);
            }
        }
        let files = found.files_written_by_program(&tree.top);
        for file in files.named {
            let change = match found.ran.program.as_str() {
                "touch" => continue,
                "tee" => {
                    let appends = found
                        .ran
                        .args
                        .iter()
                        .any(|arg| matches!(arg.as_str(), "-a" | "--append"));
                    output(appends, true)
                }
                _ if files.only_removed.contains(&file) => Write::Replace(Some("")),
                "cp" | "mv" | "install" => Write::Replace(None),
                _ => Write::Edit,
            };
            write(&file, change);
        }
    }
}

impl IgnoredByThen {
    pub fn before(tree: &Tree, ran: &[RanIn]) -> anyhow::Result<Option<IgnoredByThen>> {
        let mut patterns: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        let mut may_expose = BTreeSet::new();
        let mut unknown_output = BTreeSet::new();
        let mut edited = BTreeSet::new();
        let top = &tree.top;
        each_write_before(tree, ran, |file, change| {
            if !file.ends_with(IGNORES) {
                return;
            }
            let file = where_it_is_or_would_be(file);
            let Ok(inside) = file.strip_prefix(top) else {
                return;
            };
            let Some(folder) = inside.parent() else {
                return;
            };
            let rules = patterns.entry(inside.to_owned()).or_insert_with(|| {
                if matches!(change, Write::Replace(_)) {
                    Vec::new()
                } else {
                    std::fs::read(&file).unwrap_or_default()
                }
            });
            let output = match change {
                Write::Replace(output) => {
                    rules.clear();
                    unknown_output.remove(folder);
                    edited.remove(folder);
                    may_expose.insert(folder.to_owned());
                    output
                }
                Write::Append(output) => {
                    if !rules.ends_with(b"\n")
                        || output.is_none_or(|text| text.lines().any(|line| line.starts_with('!')))
                    {
                        may_expose.insert(folder.to_owned());
                    }
                    output
                }
                Write::Edit => {
                    edited.insert(folder.to_owned());
                    may_expose.insert(folder.to_owned());
                    return;
                }
            };
            if let Some(output) = output {
                rules.extend(output.as_bytes());
            } else {
                unknown_output.insert(folder.to_owned());
            }
        });
        if tree.may_change_any_ignore {
            may_expose.insert(PathBuf::new());
            edited.insert(PathBuf::new());
        } else if patterns.is_empty() {
            return Ok(None);
        }
        let work_tree = tempfile::tempdir()?;
        for (inside, text) in patterns {
            let file = work_tree.path().join(inside);
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(file, text)?;
        }
        Ok(Some(IgnoredByThen {
            git_dir: Git::new(top, &["rev-parse", "--absolute-git-dir"]).text()?,
            work_tree,
            may_expose,
            unknown_output,
            edited,
        }))
    }

    fn check_ignore(&self) -> Git<'_> {
        Git::new(
            self.work_tree.path(),
            &[
                "--git-dir",
                &self.git_dir,
                "--work-tree",
                ".",
                "check-ignore",
                "--no-index",
                "-z",
                "--stdin",
            ],
        )
    }

    pub fn may_expose(&self, file: &Path) -> bool {
        file.ancestors().any(|dir| self.may_expose.contains(dir))
    }

    pub fn may_expose_ignored(
        &self,
        top: &Path,
        folder: &Path,
        paths: &[String],
    ) -> anyhow::Result<bool> {
        if self.may_expose.is_empty() {
            return Ok(false);
        }
        let mut args = vec![
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
        ];
        args.extend(paths.iter().map(String::as_str));
        let ignored = Git::new(folder, &args).bytes()?;
        let mut affected = Vec::new();
        let mut folders = BTreeSet::new();
        for path in fields(&ignored) {
            let file = path_of(path);
            if self.output_is_unknown(&file)
                || file.ancestors().any(|dir| self.edited.contains(dir))
            {
                return Ok(true);
            }
            if self.may_expose(&file) {
                folders.extend(file.ancestors().skip(1).map(Path::to_owned));
                affected.extend_from_slice(path);
                affected.push(0);
            }
        }
        if affected.is_empty() {
            return Ok(false);
        }
        for dir in folders {
            let original = top.join(&dir).join(IGNORES);
            let folder = self.work_tree.path().join(dir);
            let copy = folder.join(IGNORES);
            if !copy.exists() && !original.is_symlink() && original.is_file() {
                std::fs::create_dir_all(folder)?;
                std::fs::copy(original, copy)?;
            }
        }
        let still_ignored = self
            .check_ignore()
            .told(&affected)?
            .bytes_or_none_at_exit_1()?;
        Ok(still_ignored.as_ref() != Some(&affected))
    }

    fn output_is_unknown(&self, file: &Path) -> bool {
        file.ancestors()
            .any(|dir| self.unknown_output.contains(dir))
    }

    pub fn holds(&self, file: &Path) -> anyhow::Result<bool> {
        if self.output_is_unknown(file) {
            return Ok(true);
        }
        let mut path = file.as_os_str().as_encoded_bytes().to_owned();
        path.push(0);
        Ok(self
            .check_ignore()
            .told(&path)?
            .bytes_or_none_at_exit_1()?
            .is_some())
    }
}

pub fn text_it_writes(found: &RanIn) -> Option<String> {
    let args = &found.ran.args;
    match found.ran.program.as_str() {
        "echo" => {
            let is_a_flag = |arg: &&String| {
                arg.strip_prefix('-')
                    .is_some_and(|flags| !flags.is_empty() && flags.chars().all(is_of_echo))
            };
            let flags: String = args.iter().take_while(is_a_flag).cloned().collect();
            let words: Vec<&str> = args
                .iter()
                .skip_while(is_a_flag)
                .map(String::as_str)
                .collect();
            let mut text = words.join(" ");
            if flags.contains('e') {
                text = with_escapes_undone(&text);
            }
            if !flags.contains('n') {
                text.push('\n');
            }
            Some(text)
        }
        "printf" => {
            let (format, values) = args.split_first()?;
            let format = with_escapes_undone(format);
            if values.is_empty() {
                return Some(format);
            }
            let at_once = format.matches(A_VALUE).count().max(1);
            let filled_in = |values: &[String]| {
                values.iter().fold(format.clone(), |text, value| {
                    text.replacen(A_VALUE, value, 1)
                })
            };
            Some(values.chunks(at_once).map(filled_in).collect())
        }
        "cat" if !found.ran.paths_named.is_empty() => None,
        "cat" | "tee" => found.given_on_its_input.clone(),
        _ => None,
    }
}

fn is_of_echo(letter: char) -> bool {
    FLAGS_OF_ECHO.contains(&letter)
}
