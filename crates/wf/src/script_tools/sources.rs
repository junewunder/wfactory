use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use harness_file::{HarnessFile, Tool, ToolMistake};

use super::declaration::{Declaration, Wrong};
use super::{LeftOut, StartedBy, files_in, tool_declared_in};

#[derive(Debug, Clone)]
pub(crate) struct ToolsOfAFile {
    pub(crate) file: PathBuf,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) tools: Vec<Tool>,
    pub(crate) mistaken: Vec<ToolMistake>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sources {
    pub(crate) folders: Vec<PathBuf>,
    pub(crate) files: Vec<ToolsOfAFile>,
}

#[derive(Debug, Clone)]
pub(crate) enum DeclaredIn {
    Beside(PathBuf),
    TheFile { file: PathBuf, tool: String },
}

impl ToolsOfAFile {
    pub(crate) fn of(file: &Path, read: &HarnessFile) -> ToolsOfAFile {
        ToolsOfAFile {
            file: file.to_owned(),
            folder: read.tool_folder.clone(),
            tools: read.tools.clone(),
            mistaken: read.tool_mistakes.clone(),
        }
    }

    fn named(&self) -> impl Iterator<Item = (&str, usize)> {
        let read = self
            .tools
            .iter()
            .map(|tool| (tool.name.as_str(), tool.line));
        let mistaken = self.mistaken.iter();
        read.chain(mistaken.map(|told| (told.tool.as_str(), told.mistake.line)))
    }

    pub(crate) fn names(&self) -> BTreeSet<&str> {
        self.named().map(|(name, _)| name).collect()
    }

    pub(super) fn left_out(&self) -> impl Iterator<Item = LeftOut> {
        self.mistaken
            .iter()
            .map(|ToolMistake { tool, mistake }| LeftOut {
                tool: Some(tool.clone()),
                file: self.file.clone(),
                line: Some(mistake.line),
                why: format!("{}: {}; {}", mistake.key, mistake.wrong, mistake.fix),
            })
    }
}

impl Sources {
    pub(crate) fn are_none(&self) -> bool {
        let holds_none = |file: &ToolsOfAFile| file.tools.is_empty() && file.mistaken.is_empty();
        self.folders.is_empty() && self.files.iter().all(holds_none)
    }

    pub(crate) fn names(&self, checkout: &Path) -> Vec<String> {
        let in_files = self.files.iter().flat_map(|file| &file.tools);
        let in_folders = self
            .folders
            .iter()
            .filter_map(|folder| files_in(&checkout.join(folder)).ok())
            .flatten()
            .filter_map(|file| tool_declared_in(&file));
        in_files
            .map(|tool| tool.name.clone())
            .chain(in_folders)
            .collect()
    }

    pub(super) fn place_of(&self, name: &str) -> Option<(&Path, usize)> {
        self.files.iter().find_map(|file| {
            let (_, line) = file.named().find(|(named, _)| *named == name)?;
            Some((file.file.as_path(), line))
        })
    }
}

pub(super) fn left_out_of_the_file(file: &Path, tool: &str, line: usize, why: &str) -> LeftOut {
    LeftOut {
        tool: Some(tool.to_owned()),
        file: file.to_owned(),
        line: Some(line),
        why: format!("tool.{tool}: {why}"),
    }
}

pub(super) fn declared_by(file: &Path, tool: &Tool) -> Result<Declaration, LeftOut> {
    Declaration::read(tool.declaration()).map_err(|Wrong { at, why }| {
        let line = at.map_or(tool.line, |at| tool.line_at(at));
        left_out_of_the_file(file, &tool.name, line, &why)
    })
}

pub(crate) fn is_declared_as(one: &Tool, other: &Tool) -> bool {
    let declared = |tool: &Tool| Declaration::read(tool.declaration()).ok();
    one.name == other.name && one.command == other.command && declared(one) == declared(other)
}

impl DeclaredIn {
    pub(crate) fn file(&self) -> &Path {
        match self {
            DeclaredIn::Beside(file) | DeclaredIn::TheFile { file, .. } => file,
        }
    }

    pub(crate) fn still_declares(&self, declared: &Declaration, started_by: &StartedBy) -> bool {
        let Ok(text) = std::fs::read_to_string(self.file()) else {
            return false;
        };
        match self {
            DeclaredIn::Beside(_) => Declaration::parse(&text).as_ref() == Ok(declared),
            DeclaredIn::TheFile { file, tool } => HarnessFile::parse(&text).is_ok_and(|read| {
                read.tools.iter().any(|now| {
                    now.name == *tool
                        && StartedBy::Command(now.command.clone()) == *started_by
                        && declared_by(file, now).as_ref() == Ok(declared)
                })
            }),
        }
    }
}
