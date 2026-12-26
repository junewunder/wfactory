mod just;
mod scripts;
mod xtask;

use std::path::PathBuf;

use wf::report::shell;

use super::history::History;
use super::spans::is_a_placeholder;

pub struct Repo<'a> {
    pub files: &'a [PathBuf],
    pub history: &'a History<'a>,
    pub only_what_it_once_had_is_stale: bool,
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
            .filter(|file| !file.split('/').any(|part| part == "node_modules"))
            .filter(|file| is_one(file.rsplit('/').next().unwrap_or(file)))
            .collect()
    }

    fn text(&self, file: &str) -> anyhow::Result<String> {
        super::text_of(self.history, file)
    }

    fn nothing_defines(&self, what: &str, would_be_in: &[&str]) -> anyhow::Result<Judged> {
        if self.only_what_it_once_had_is_stale {
            return Ok(Judged::Unsure(format!("nothing here defines {what}")));
        }
        let gone = self.history.gone(would_be_in.iter().copied())?;
        Ok(match gone.first_key_value() {
            Some((file, gone)) => Judged::Stale(format!(
                "{what} was defined in {file}, and {}",
                self.history.fate(file, gone)?
            )),
            None => Judged::Unsure(format!("nothing here defines {what}")),
        })
    }
}
