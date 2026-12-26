use std::collections::BTreeMap;

use toml::de::{DeTable, DeValue};

use crate::mistake::Found;

pub(crate) struct Table<'t> {
    pub(crate) name: &'t str,
    path: String,
    pub(crate) at: usize,
    entries: Vec<Entry<'t>>,
}

pub(crate) struct Entry<'t> {
    pub(crate) name: &'t str,
    pub(crate) path: String,
    pub(crate) at: usize,
    pub(crate) value: &'t DeValue<'t>,
}

impl<'t> Entry<'t> {
    pub(crate) fn table(&self) -> Option<Table<'t>> {
        Some(Table {
            name: self.name,
            path: self.path.clone(),
            at: self.at,
            entries: entries(&self.path, self.value.as_table()?),
        })
    }
}

impl<'t> Table<'t> {
    pub(crate) fn root(table: &'t DeTable<'t>) -> Table<'t> {
        Table {
            name: "",
            path: String::new(),
            at: 0,
            entries: entries("", table),
        }
    }

    pub(crate) fn entry(&self, name: &str) -> Option<&Entry<'t>> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    pub(crate) fn entries(&self) -> &[Entry<'t>] {
        &self.entries
    }

    pub(crate) fn allow_only(&self, allowed: &[&str], found: &mut Found<'_>) {
        for entry in &self.entries {
            if allowed.contains(&entry.name) {
                continue;
            }
            let fix = match meant(entry.name, allowed) {
                Some(meant) => format!("write {meant}"),
                None => format!("the keys here are {}", allowed.join(", ")),
            };
            found.add(entry.at, &entry.path, "there is no such key", fix);
        }
    }

    pub(crate) fn is_missing(&self, name: &str, fix: &str, found: &mut Found<'_>) {
        let is_meant = |written: &str| meant(written, &[name]).is_some();
        if !self.entries.iter().any(|entry| is_meant(entry.name)) {
            found.add_missing(self.at, &below(&self.path, name), fix, is_meant);
        }
    }

    pub(crate) fn is_misspelt(&self, name: &str, found: &mut Found<'_>) {
        if self.entry(name).is_some() {
            return;
        }
        let mut entries = self.entries.iter();
        if let Some(entry) = entries.find(|entry| meant(entry.name, &[name]).is_some()) {
            let fix = format!("write {name}");
            found.add(entry.at, &entry.path, "there is no such key", fix);
        }
    }

    pub(crate) fn is_missing_each(&self, names: [&str; 3], fix: &str, found: &mut Found<'_>) {
        let is_meant = |written: &str| meant(written, &names).is_some();
        if !self.entries.iter().any(|entry| is_meant(entry.name)) {
            let [first, ..] = names;
            found.add_missing(self.at, &below(&self.path, first), fix, is_meant);
        }
    }

    pub(crate) fn listed_tables(
        &self,
        kind: &str,
        fix: &str,
        found: &mut Found<'_>,
    ) -> Vec<Table<'t>> {
        let Some(entry) = self.entry(kind) else {
            return Vec::new();
        };
        let tables: Option<Vec<Table<'t>>> = entry.value.as_array().and_then(|list| {
            let tables = list.iter().map(|item| {
                Some(Table {
                    name: entry.name,
                    path: entry.path.clone(),
                    at: item.span().start,
                    entries: entries(&entry.path, item.get_ref().as_table()?),
                })
            });
            tables.collect()
        });
        tables.unwrap_or_else(|| {
            found.add(entry.at, &entry.path, "this is not a list of tables", fix);
            Vec::new()
        })
    }

    pub(crate) fn named_tables(&self, kind: &str, found: &mut Found<'_>) -> Vec<Table<'t>> {
        let Some(entry) = self.entry(kind) else {
            return Vec::new();
        };
        let fix = format!("give each {kind} a table of its own that starts with [{kind}.NAME]");
        let Some(all) = entry.table() else {
            found.add(entry.at, &entry.path, "this is not a table", fix);
            return Vec::new();
        };
        let mut lines = BTreeMap::new();
        let mut tables = Vec::new();
        for entry in all.entries {
            let Some(table) = entry.table() else {
                found.add(entry.at, &entry.path, "this is not a table", &fix);
                continue;
            };
            if !is_one_word(entry.name) {
                found.add(
                    entry.at,
                    &entry.path,
                    "a name is one word",
                    "write it without spaces, such as unit-tests",
                );
            }
            let line = found.line_at(entry.at);
            if let Some((other, on)) =
                lines.insert(entry.name.to_lowercase(), (entry.path.clone(), line))
            {
                found.add(
                    entry.at,
                    &entry.path,
                    format!("only upper and lower case tell this name from {other} on line {on}"),
                    "rename one of the two",
                );
            }
            tables.push(table);
        }
        tables
    }
}

fn entries<'t>(path: &str, table: &'t DeTable<'t>) -> Vec<Entry<'t>> {
    let mut entries: Vec<Entry<'t>> = table
        .iter()
        .map(|(key, value)| Entry {
            name: key.get_ref(),
            path: below(path, key.get_ref()),
            at: key.span().start,
            value: value.get_ref(),
        })
        .collect();
    entries.sort_by_key(|entry| entry.at);
    entries
}

fn below(path: &str, name: &str) -> String {
    let is_bare = |it: char| it.is_ascii_alphanumeric() || it == '-' || it == '_';
    let name = if !name.is_empty() && name.chars().all(is_bare) {
        name.to_owned()
    } else {
        format!("{name:?}")
    };
    if path.is_empty() {
        name
    } else {
        format!("{path}.{name}")
    }
}

pub(crate) fn is_one_word(name: &str) -> bool {
    !name.is_empty() && !name.contains(|it: char| it.is_whitespace() || it.is_control())
}

pub(crate) fn meant<'k>(written: &str, allowed: &[&'k str]) -> Option<&'k str> {
    let written = written.to_lowercase();
    let most = (written.chars().count() / 3).max(1);
    allowed
        .iter()
        .map(|key| (strsim::damerau_levenshtein(&written, key), *key))
        .filter(|(apart, _)| *apart <= most)
        .min_by_key(|(apart, _)| *apart)
        .map(|(_, key)| key)
}
