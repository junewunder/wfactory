use std::path::PathBuf;
use std::sync::Arc;

use toml::Spanned;
use toml::de::{DeTable, DeValue, ValueDeserializer};

use crate::mended;
use crate::mistake::{Found, Mistake};
use crate::runs::{self, Command};
use crate::table::Table;

pub(crate) const KEY: &str = "tool";
pub(crate) const FOLDER: &str = "tools";
const WRITE_FOLDER: &str = "write tools = \"FOLDER\", the folder that holds scripts with their declarations, or give one tool a table that starts with [tool.NAME]";

#[derive(Debug, Clone)]
pub struct Tool {
    pub name: String,
    pub command: Command,
    pub line: usize,
    at: usize,
    text: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMistake {
    pub tool: String,
    pub mistake: Mistake,
}

impl Tool {
    pub fn declaration(&self) -> ValueDeserializer<'_> {
        let (root, _) = DeTable::parse_recoverable(&self.text);
        let tools = root.into_inner().remove(KEY).map(Spanned::into_inner);
        let tool = match tools {
            Some(DeValue::Table(mut tools)) => tools.remove(self.name.as_str()),
            _ => None,
        };
        let mut keys = match tool.map(Spanned::into_inner) {
            Some(DeValue::Table(keys)) => keys,
            _ => DeTable::new(),
        };
        keys.remove(runs::COMMAND);
        ValueDeserializer::from(Spanned::new(self.at..self.at, DeValue::Table(keys)))
    }

    pub fn line_at(&self, at: usize) -> usize {
        mended::line_at(&self.text, at)
    }
}

pub(crate) fn read(root: &Table<'_>, text: &str, found: &mut Found<'_>) -> Vec<Tool> {
    let text: Arc<str> = Arc::from(text);
    let tables = root.named_tables(KEY, found);
    let read = tables.iter().filter_map(|table| {
        let command = runs::read_command(table, found)?;
        Some(Tool {
            name: table.name.to_owned(),
            command,
            line: found.line_at(table.at),
            at: table.at,
            text: Arc::clone(&text),
        })
    });
    read.collect()
}

pub(crate) fn read_folder(root: &Table<'_>, found: &mut Found<'_>) -> Option<PathBuf> {
    let entry = root.entry(FOLDER)?;
    let folder = entry.value.as_str().filter(|text| !text.trim().is_empty());
    if folder.is_none() {
        found.add(
            entry.at,
            &entry.path,
            "this is not the name of a folder",
            WRITE_FOLDER,
        );
    }
    let path = PathBuf::from(folder?);
    found.references.tool_folder = Some(crate::PathAt {
        key: entry.path.clone(),
        line: found.line_at(entry.at),
        path: path.clone(),
    });
    Some(path)
}
