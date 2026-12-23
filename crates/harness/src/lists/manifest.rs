use super::entries::{self, Entry, Section};

pub const FILE_NAME: &str = "Cargo.toml";
const WORKSPACE: &str = include_str!("../../../../Cargo.toml");
const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

pub fn in_workspace() -> Vec<String> {
    patterns(WORKSPACE)
}

fn patterns(workspace: &str) -> Vec<String> {
    let manifest: toml::Table = toml::from_str(workspace).unwrap_or_default();
    let members = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("members")?.as_array());
    [String::from(FILE_NAME)]
        .into_iter()
        .chain(
            members
                .into_iter()
                .flatten()
                .filter_map(|member| Some(format!("{}/{FILE_NAME}", member.as_str()?))),
        )
        .collect()
}

pub fn merged(sides: [&str; 3]) -> Option<String> {
    let [base, ancestor, pr] = sides.map(tables);
    let sides = [base?, ancestor?, pr?];
    if a_setting_changed_beside_another_change(&sides) {
        return None;
    }
    let merged = entries::merged(sides.each_ref().map(Vec::as_slice))?;
    let [base, _, pr] = &sides;
    if entries::repeats_a_name([&merged, base, pr].map(|side| dependencies(side))) {
        return None;
    }
    let text = written(&merged);
    toml::from_str::<toml::Table>(&text).is_ok().then_some(text)
}

fn a_setting_changed_beside_another_change([base, ancestor, pr]: &[Vec<Section>; 3]) -> bool {
    ancestor
        .iter()
        .filter(|table| !holds_dependencies(&table.name))
        .any(|before| {
            let after = [base, pr].map(|side| side.iter().find(|table| table.name == before.name));
            let both_changed = after[0] != after[1] && !after.contains(&Some(before));
            let only_added_to = |table: &Section| {
                before
                    .entries
                    .iter()
                    .all(|entry| table.entries.contains(entry))
            };
            both_changed && !after.into_iter().flatten().all(only_added_to)
        })
}

fn tables(text: &str) -> Option<Vec<Section>> {
    let mut tables = vec![table(Vec::new(), "")];
    let mut pending = String::new();
    for line in text.lines() {
        if line.trim().is_empty() && pending.is_empty() {
            continue;
        }
        let read = toml::from_str::<toml::Table>(&pending);
        pending.push_str(line);
        if line.trim_start().starts_with('[') && read.is_ok() {
            tables.push(table(path(line)?, &pending));
            pending.clear();
            continue;
        }
        pending.push('\n');
        if let Ok(read) = toml::from_str::<toml::Table>(&pending)
            && let Some(name) = read.keys().next()
        {
            let entry = pending.trim_end();
            let table = tables.last_mut()?;
            if is_one_dependency(&table.name) {
                table.intro.push('\n');
                table.intro.push_str(entry);
            } else {
                table.entries.push(Entry {
                    name: name.clone(),
                    text: entry.to_owned(),
                });
            }
            pending.clear();
        }
    }
    (pending.is_empty() && written(&tables).trim_end() == text.trim_end()).then_some(tables)
}

fn table(name: Vec<String>, intro: &str) -> Section {
    Section {
        intro: intro.to_owned(),
        entries: Vec::new(),
        exists_for_its_entries: holds_dependencies(&name),
        name,
    }
}

fn path(header: &str) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut below: toml::Table = toml::from_str(header).ok()?;
    while let Some((name, value)) = below.into_iter().next() {
        path.push(name);
        below = match value {
            toml::Value::Table(table) => table,
            toml::Value::Array(tables) => tables.into_iter().next()?.try_into().ok()?,
            _ => return None,
        };
    }
    Some(path)
}

fn holds_dependencies(table: &[String]) -> bool {
    table
        .last()
        .is_some_and(|last| DEPENDENCY_TABLES.contains(&last.as_str()))
}

fn is_one_dependency(table: &[String]) -> bool {
    table
        .split_last()
        .is_some_and(|(_, parent)| holds_dependencies(parent))
}

fn dependencies(tables: &[Section]) -> Vec<&str> {
    let mut names = Vec::new();
    for table in tables {
        if holds_dependencies(&table.name) {
            names.extend(table.entries.iter().map(|entry| entry.name.as_str()));
        } else if is_one_dependency(&table.name) {
            names.extend(table.name.last().map(String::as_str));
        }
    }
    names
}

fn written(tables: &[Section]) -> String {
    let tables: Vec<String> = tables
        .iter()
        .map(|table| {
            [&table.intro]
                .into_iter()
                .chain(table.entries.iter().map(|entry| &entry.text))
                .filter(|text| !text.is_empty())
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|table| !table.is_empty())
        .collect();
    format!("{}\n", tables.join("\n\n"))
}
