use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::before::Former;
use super::codex_entry::CODEX_CONFIG;
use super::json_in_place::is_an_empty_object;
use super::mcp_entry::without_the_pinned_server;
use super::pinned::{PINNED_LAUNCHER, PINNED_LAUNCHER_MARK};
use super::{
    BeforeInstall, HOOK_LAUNCHER_MARK, Install, LAUNCHER_MARK, MCP_JSON, MCP_SERVER, replace,
};

pub(super) type TakesOut<'a> = Box<dyn Fn(&str) -> anyhow::Result<String> + 'a>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    Entries,
    Launcher,
}

#[derive(Debug)]
enum Becomes {
    Gone,
    Text(String),
}

#[derive(Debug)]
pub(crate) struct Change {
    pub(crate) what: What,
    pub(crate) path: PathBuf,
    becomes: Becomes,
}

#[derive(Debug, Default)]
pub(crate) struct TakenOut {
    pub(crate) changes: Vec<Change>,
    pub(crate) stays: Vec<String>,
    pub(crate) refused: Vec<String>,
}

impl Change {
    pub(crate) fn is_the_end_of_the_file(&self) -> bool {
        matches!(self.becomes, Becomes::Gone)
    }

    pub(crate) fn make(&self, top: &Path) -> anyhow::Result<()> {
        let file = self.path.canonicalize();
        let file = file.as_deref().unwrap_or(&self.path);
        match &self.becomes {
            Becomes::Text(text) => replace(file, text, false),
            Becomes::Gone => {
                std::fs::remove_file(file)
                    .with_context(|| format!("cannot remove {}", file.display()))?;
                if let Some(folder) = self.path.parent().filter(|folder| *folder != top) {
                    let _stays_while_it_holds_files = std::fs::remove_dir(folder);
                }
                Ok(())
            }
        }
    }
}

pub(crate) fn take_out_of_a_checkout(
    top: &Path,
    install: Option<&Install>,
    before: &BeforeInstall,
) -> anyhow::Result<TakenOut> {
    let mut found = TakenOut::default();
    let mut files: Vec<(PathBuf, Vec<TakesOut<'_>>)> = Vec::new();
    let mut launchers = vec![(
        PathBuf::from(PINNED_LAUNCHER),
        String::from(PINNED_LAUNCHER_MARK),
    )];
    if let Some(install) = install {
        for (file, takes_out) in install.files_with_its_entries(top) {
            match files.iter_mut().find(|(other, _)| *other == file) {
                Some((_, all)) => all.push(takes_out),
                None => files.push((file, vec![takes_out])),
            }
        }
        files.retain(|(file, _)| !install.is_in_a_persons_own_folder(&top.join(file)));
        let of_the_crate = [
            (
                install.hook_launcher_path(),
                format!("{HOOK_LAUNCHER_MARK} {}", install.name),
            ),
            (
                install.launcher_path(),
                format!("{LAUNCHER_MARK} {}", install.name),
            ),
        ];
        launchers.extend(
            of_the_crate
                .into_iter()
                .filter(|_| !install.is_on_the_path()),
        );
    }
    let mut of_mcp_json: Vec<TakesOut<'_>> =
        vec![Box::new(|text| Ok(without_the_pinned_server(text)?))];
    if let Some(install) = install {
        of_mcp_json.push(Box::new(|text| {
            Ok(install.without_its_mcp_entry(top, text)?)
        }));
    }
    let (names, marks): (Vec<PathBuf>, Vec<String>) = launchers.into_iter().unzip();
    for (file, takes_out) in &files {
        found.look_at(top, file, takes_out, &names, before)?;
    }
    for (launcher, mark) in names.iter().zip(marks) {
        let path = top.join(launcher);
        if text_there(&path)?.is_some_and(|text| text.lines().nth(1) == Some(&mark)) {
            found.changes.push(Change {
                what: What::Launcher,
                path,
                becomes: Becomes::Gone,
            });
        }
    }
    found.look_at(top, Path::new(MCP_JSON), &of_mcp_json, &names, before)?;
    Ok(found)
}

impl TakenOut {
    fn look_at(
        &mut self,
        top: &Path,
        file: &Path,
        takes_out: &[TakesOut<'_>],
        launchers: &[PathBuf],
        before: &BeforeInstall,
    ) -> anyhow::Result<()> {
        let path = top.join(file);
        let Some(now) = text_there(&path)? else {
            return Ok(());
        };
        let becomes = match before.before_all_installs(file, &now) {
            Former::NoFile => Becomes::Gone,
            Former::Text(former) => {
                let without_wfs_lines = |text: String| {
                    takes_out
                        .iter()
                        .try_fold(text, |text, takes_out| takes_out(&text))
                };
                let left = match without_wfs_lines(former) {
                    Ok(left) => left,
                    Err(why) => {
                        if names_a_launcher(&now, launchers) {
                            self.refused.push(format!(
                                "{} cannot be edited in place, because {why:#}: take the {MCP_SERVER} server and wf's hooks out of it by hand",
                                path.display()
                            ));
                        }
                        return Ok(());
                    }
                };
                let holds_nothing = left.trim().is_empty() || is_an_empty_object(&left);
                let holds_wfs_lines = |text: &str| {
                    without_wfs_lines(text.to_owned()).is_ok_and(|without| without != text)
                };
                if left != now
                    && holds_nothing
                    && !before.held_a_persons_text(file, holds_wfs_lines)
                {
                    Becomes::Gone
                } else {
                    Becomes::Text(left)
                }
            }
        };
        if let Becomes::Text(left) = &becomes {
            if names_a_launcher(left, launchers) {
                self.stays.push(format!(
                    "{} still names a launcher of wf in lines that wf did not write: take them out by hand",
                    path.display()
                ));
            }
            if *left == now {
                return Ok(());
            }
        }
        self.changes.push(Change {
            what: What::Entries,
            path,
            becomes,
        });
        Ok(())
    }
}

fn names_a_launcher(text: &str, launchers: &[PathBuf]) -> bool {
    launchers.iter().any(|launcher| {
        let launcher = launcher.to_string_lossy();
        text.match_indices(&*launcher).any(|(at, _)| {
            !text[..at]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_alphanumeric() || matches!(before, '-' | '_' | '.'))
        })
    })
}

fn text_there(path: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8(bytes).ok()),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

impl Install {
    fn files_with_its_entries<'a>(&'a self, top: &'a Path) -> Vec<(PathBuf, TakesOut<'a>)> {
        let mut files = self.files_of_apps(top);
        files.push((
            PathBuf::from(CODEX_CONFIG),
            Box::new(move |text| Ok(self.without_the_codex_server(top, text)?)),
        ));
        for hooks in [self.codex_hooks(), self.claude_hooks()] {
            files.push((
                PathBuf::from(hooks.path),
                Box::new(move |text| Ok(hooks.without_these(text)?)),
            ));
        }
        files
    }
}
