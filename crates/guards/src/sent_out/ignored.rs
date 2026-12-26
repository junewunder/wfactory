use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use wf::guard::where_it_is_or_would_be;
use wf::report::shell::RanIn;

use crate::git::Git;

const IGNORES: &str = ".gitignore";
const A_VALUE: &str = "%s";
const FLAGS_OF_ECHO: [char; 3] = ['n', 'e', 'E'];

pub struct IgnoredByThen {
    git_dir: String,
    work_tree: TempDir,
}

impl IgnoredByThen {
    pub fn after<'a>(
        top: &Path,
        ran: impl Iterator<Item = &'a RanIn>,
    ) -> anyhow::Result<Option<IgnoredByThen>> {
        let mut patterns: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        for found in ran {
            let (Some(folder), Some(text)) = (&found.folder, text_it_writes(found)) else {
                continue;
            };
            let into = match found.ran.program.as_str() {
                "tee" => &found.ran.paths_named,
                _ => &found.redirected_into,
            };
            for file in into {
                let file = where_it_is_or_would_be(&folder.join(file));
                let Ok(inside) = file.strip_prefix(top) else {
                    continue;
                };
                if inside.ends_with(IGNORES) {
                    patterns
                        .entry(inside.to_owned())
                        .or_insert_with(|| std::fs::read(&file).unwrap_or_default())
                        .extend(text.as_bytes());
                }
            }
        }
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
        }))
    }

    pub fn holds(&self, file: &Path) -> anyhow::Result<bool> {
        let args = [
            "--git-dir",
            &self.git_dir,
            "--work-tree",
            ".",
            "check-ignore",
            "--quiet",
            "--no-index",
        ];
        Ok(Git::new(self.work_tree.path(), &args)
            .path(file)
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
                text = with_its_line_ends(&text);
            }
            if !flags.contains('n') {
                text.push('\n');
            }
            Some(text)
        }
        "printf" => {
            let (format, values) = args.split_first()?;
            let format = with_its_line_ends(format);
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

fn with_its_line_ends(text: &str) -> String {
    text.replace("\\n", "\n")
}
