use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use wf::guard::where_it_is_or_would_be;
use wf::report::shell::{RanIn, with_escapes_undone};

use crate::git::{Git, fields, path_of};

const IGNORES: &str = ".gitignore";
const A_VALUE: &str = "%s";
const FLAGS_OF_ECHO: [char; 3] = ['n', 'e', 'E'];

pub struct IgnoredByThen {
    git_dir: String,
    work_tree: TempDir,
    may_expose: BTreeSet<PathBuf>,
    unknown_output: BTreeSet<PathBuf>,
}

fn each_write_before(
    top: &Path,
    ran: &[RanIn],
    add: &RanIn,
    mut write: impl FnMut(&Path, bool, Option<&str>),
) {
    let mut passed_on = None;
    for found in ran {
        let program = found.ran.program.as_str();
        let tee = program == "tee";
        let passes_input = tee || (program == "cat" && found.ran.paths_named.is_empty());
        let text = if passes_input && found.is_fed_by_a_pipe {
            passed_on.take()
        } else {
            text_it_writes(found)
        };
        for output in &found.opened_for_writing {
            write(
                &output.file,
                output.appends,
                text.as_deref()
                    .filter(|_| output.takes_this_commands_output),
            );
        }
        if std::ptr::eq(found, add) {
            break;
        }
        let appends = tee
            && found
                .ran
                .args
                .iter()
                .any(|arg| matches!(arg.as_str(), "-a" | "--append"));
        for file in found.files_written_by_program(top).named {
            write(&file, appends, if tee { text.as_deref() } else { Some("") });
        }
        passed_on = text.filter(|_| found.redirected_into.is_empty());
    }
}

impl IgnoredByThen {
    pub fn before(top: &Path, ran: &[RanIn], add: &RanIn) -> anyhow::Result<Option<IgnoredByThen>> {
        let mut patterns: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        let mut may_expose = BTreeSet::new();
        let mut unknown_output = BTreeSet::new();
        each_write_before(top, ran, add, |file, appends, output| {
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
                if appends {
                    std::fs::read(&file).unwrap_or_default()
                } else {
                    Vec::new()
                }
            });
            if !appends {
                rules.clear();
                unknown_output.remove(folder);
            }
            if !appends
                || !rules.ends_with(b"\n")
                || output.is_none_or(|text| text.lines().any(|line| line.starts_with('!')))
            {
                may_expose.insert(folder.to_owned());
            }
            if let Some(output) = output {
                rules.extend(output.as_bytes());
            } else {
                unknown_output.insert(folder.to_owned());
            }
        });
        if patterns.is_empty() {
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

    pub fn may_expose_ignored(&self, folder: &Path, paths: &[String]) -> anyhow::Result<bool> {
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
        for path in fields(&ignored) {
            let file = path_of(path);
            if self.output_is_unknown(&file) {
                return Ok(true);
            }
            if self.may_expose(&file) {
                affected.extend_from_slice(path);
                affected.push(0);
            }
        }
        if affected.is_empty() {
            return Ok(false);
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
