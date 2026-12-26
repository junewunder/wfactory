mod just;
mod scripts;
mod xtask;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use wf::report::shell;

use super::history::History;
use super::spans::is_a_placeholder;

pub struct Repo<'a> {
    pub files: &'a [PathBuf],
    pub history: &'a History<'a>,
    pub past: &'a Past,
    pub only_what_it_once_had_is_stale: bool,
}

type FilesThatDefined = BTreeMap<String, Vec<String>>;

#[derive(Default)]
pub struct Past {
    recipes: OnceCell<FilesThatDefined>,
    scripts: OnceCell<FilesThatDefined>,
    xtask_manifests: OnceCell<Vec<String>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Judged {
    Stale(String),
    Unsure(String),
}

pub fn judged(span: &str, repo: &Repo<'_>) -> anyhow::Result<Vec<Judged>> {
    let mut found = Vec::new();
    let commands = shell::pipelines(span);
    for command in commands.iter().flat_map(|pipeline| &pipeline.commands) {
        if command.changes_directory_to().is_some_and(leads_outside) {
            break;
        }
        let words = command.program_and_arguments();
        found.extend(match words.as_slice() {
            ["just", args @ ..] => just::judge(args, repo)?,
            [manager @ ("npm" | "pnpm" | "yarn"), args @ ..] => {
                scripts::judge(manager, args, repo)?
            }
            ["cargo", args @ ..] => xtask::judge(args, repo)?,
            _ => None,
        });
    }
    Ok(found)
}

fn leads_outside(folder: impl AsRef<str>) -> bool {
    folder.as_ref().starts_with(['/', '~', '$']) || folder.as_ref().starts_with("..")
}

impl Repo<'_> {
    fn named(&self, is_one: impl Fn(&str) -> bool) -> Vec<&str> {
        self.files
            .iter()
            .filter_map(|file| file.to_str())
            .filter(|file| !is_a_dependencys(file) && is_one(file_name(file)))
            .collect()
    }

    fn text(&self, file: &str) -> anyhow::Result<String> {
        super::text_of(self.history, file)
    }

    fn has(&self, file: &str) -> bool {
        self.files.iter().any(|it| it.as_os_str() == file)
    }

    fn once_defined_in(
        &self,
        name: &str,
        known: &OnceCell<FilesThatDefined>,
        is_one: impl Fn(&str) -> bool,
        names_in: impl Fn(&str) -> BTreeSet<String>,
    ) -> anyhow::Result<Vec<String>> {
        let defined = found_once(known, || {
            let mut defined = FilesThatDefined::new();
            for (file, text) in self.history.every_text_of(is_one)? {
                for name in names_in(&text) {
                    let files = defined.entry(name).or_default();
                    if !files.contains(&file) {
                        files.push(file.clone());
                    }
                }
            }
            Ok(defined)
        })?;
        Ok(defined.get(name).cloned().unwrap_or_default())
    }

    fn removed_with(&self, what: &str, files: &[String]) -> anyhow::Result<Option<Judged>> {
        let gone = self.history.gone(
            files
                .iter()
                .map(String::as_str)
                .filter(|file| !self.has(file)),
        )?;
        let Some((file, gone)) = files.iter().find_map(|file| gone.get_key_value(file)) else {
            return Ok(None);
        };
        Ok(Some(Judged::Stale(format!(
            "{what} was defined in {file}, and {}",
            self.history.fate(file, gone)?
        ))))
    }

    fn nothing_removed_it(&self) -> &'static str {
        if self.history.is_whole {
            "no commit removed one, or git ignores its file now"
        } else {
            "history was not checked"
        }
    }
}

fn nothing_defines(what: &str) -> Judged {
    Judged::Unsure(format!("nothing here defines {what}"))
}

fn is_a_dependencys(file: &str) -> bool {
    file.split('/').any(|part| part == "node_modules")
}

fn file_name(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

fn found_once<T>(
    known: &OnceCell<T>,
    find: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<&T> {
    if let Some(found) = known.get() {
        return Ok(found);
    }
    let found = find()?;
    Ok(known.get_or_init(|| found))
}
