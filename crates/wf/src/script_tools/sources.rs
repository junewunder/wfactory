use std::path::{Path, PathBuf};

use harness_file::{FILE, HarnessFile, Tool, ToolMistake};

use super::declaration::{Declaration, Wrong};
use super::{LeftOut, StartedBy, files_in, is_a_declaration, name_of};

#[derive(Debug, Clone, Default)]
pub(crate) struct Sources {
    pub(crate) folders: Vec<PathBuf>,
    pub(crate) in_the_file: Vec<Tool>,
    pub(crate) mistaken: Vec<ToolMistake>,
}

#[derive(Debug, Clone)]
pub(crate) enum DeclaredIn {
    Beside(PathBuf),
    TheFile { file: PathBuf, tool: String },
}

impl Sources {
    pub(crate) fn are_none(&self) -> bool {
        self.folders.is_empty() && self.in_the_file.is_empty() && self.mistaken.is_empty()
    }

    pub(crate) fn names(&self, checkout: &Path) -> Vec<String> {
        let in_the_file = self.in_the_file.iter().map(|tool| tool.name.clone());
        let in_folders = self
            .folders
            .iter()
            .filter_map(|folder| files_in(&checkout.join(folder)).ok())
            .flatten()
            .filter(|file| is_a_declaration(file))
            .map(|file| name_of(&file));
        in_the_file.chain(in_folders).collect()
    }

    pub(super) fn line_of(&self, name: &str) -> Option<usize> {
        let read = self.in_the_file.iter();
        let read = read.filter(|tool| tool.name == name).map(|tool| tool.line);
        let mistaken = self.mistaken.iter().filter(|told| told.tool == name);
        read.chain(mistaken.map(|told| told.mistake.line)).next()
    }
}

impl From<&ToolMistake> for LeftOut {
    fn from(ToolMistake { tool, mistake }: &ToolMistake) -> LeftOut {
        LeftOut {
            tool: Some(tool.clone()),
            file: PathBuf::from(FILE),
            line: Some(mistake.line),
            why: format!("{}: {}; {}", mistake.key, mistake.wrong, mistake.fix),
        }
    }
}

pub(super) fn left_out_of_the_file(tool: &str, line: usize, why: &str) -> LeftOut {
    LeftOut {
        tool: Some(tool.to_owned()),
        file: PathBuf::from(FILE),
        line: Some(line),
        why: format!("tool.{tool}: {why}"),
    }
}

pub(super) fn declared_by(tool: &Tool) -> Result<Declaration, LeftOut> {
    Declaration::read(tool.declaration()).map_err(|Wrong { at, why }| {
        let line = at.map_or(tool.line, |at| tool.line_at(at));
        left_out_of_the_file(&tool.name, line, &why)
    })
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
            DeclaredIn::TheFile { tool, .. } => HarnessFile::parse(&text).is_ok_and(|read| {
                read.tools.iter().any(|now| {
                    now.name == *tool
                        && StartedBy::Command(now.command.clone()) == *started_by
                        && declared_by(now).as_ref() == Ok(declared)
                })
            }),
        }
    }
}
