use std::collections::BTreeSet;
use std::io::{ErrorKind, Write};
use std::path::Path;

use anyhow::{Context, bail};
use harness_file::{FILE, HarnessFile, NEWEST_FORMAT};
use toml_edit::{Array, DocumentMut, Item, RawString, Value};

use super::proposals::{Proposal, as_toml};
use crate::install::newline_of;

const SETUP: &str = "setup";
const DECLINED: &str = "declined";
const INDENT: &str = "    ";

pub fn read(file: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound && !file.is_symlink() => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", file.display())),
    }
}

pub fn with(
    before: Option<&str>,
    accepted: &[&Proposal],
    declined: &[String],
) -> anyhow::Result<String> {
    let first = format!("format = {NEWEST_FORMAT}\n");
    let before = before.unwrap_or(&first);
    let newline = newline_of(before);
    let mut text = if declined.is_empty() {
        before.to_owned()
    } else {
        with_declined(before, &declined.iter().map(String::as_str).collect())?
    };
    let mut add = |table: &str| {
        if !text.ends_with('\n') {
            text.push_str(newline);
        }
        text.push_str(newline);
        text.push_str(&table.replace('\n', newline));
    };
    for proposal in accepted {
        add(&proposal.table);
    }
    if !declined.is_empty() && !has_setup(before)? {
        let lines: String = declined
            .iter()
            .map(|place| format!("{INDENT}{},\n", as_toml(place)))
            .collect();
        add(&format!("[{SETUP}]\n{DECLINED} = [\n{lines}]\n"));
    }
    if let Err(mistakes) = HarnessFile::parse(&text) {
        let tables: Vec<&str> = accepted.iter().map(|it| it.table.as_str()).collect();
        bail!(
            "{FILE} is left as it was, since it could not be used with these tables at its end: write them in by hand, in the form the file has.\n\n{}\n{mistakes}",
            tables.join("\n")
        );
    }
    Ok(text)
}

fn document(text: &str) -> anyhow::Result<DocumentMut> {
    text.parse()
        .with_context(|| format!("cannot read {FILE} as TOML"))
}

pub(crate) fn has_setup(text: &str) -> anyhow::Result<bool> {
    Ok(document(text)?.contains_key(SETUP))
}

pub(crate) fn with_the_declined_of(before: &str, other: &str) -> anyhow::Result<String> {
    let other = document(other)?;
    let declined = other
        .get(SETUP)
        .and_then(|setup| setup.get(DECLINED))
        .and_then(Item::as_array);
    match declined {
        Some(declined) => with_declined(before, declined),
        None => Ok(before.to_owned()),
    }
}

fn comment_in(raw: Option<&RawString>) -> &str {
    raw.and_then(RawString::as_str)
        .unwrap_or_default()
        .trim_end()
}

fn with_declined(before: &str, declined: &Array) -> anyhow::Result<String> {
    let newline = newline_of(before);
    let mut document = document(before)?;
    let Some(setup) = document.get_mut(SETUP).and_then(Item::as_table_like_mut) else {
        return Ok(before.to_owned());
    };
    let list = setup
        .entry(DECLINED)
        .or_insert_with(|| Item::Value(Value::Array(Array::new())));
    let list = list
        .as_array_mut()
        .with_context(|| format!("{SETUP}.{DECLINED} in {FILE} is not a list"))?;
    let on_new_lines = format!("{newline}{INDENT}");
    let held: BTreeSet<String> = list.iter().filter_map(text_of).collect();
    let mut before_the_next = comment_in(Some(list.trailing())).to_owned();
    for value in declined {
        before_the_next.push_str(comment_in(value.decor().prefix()));
        if let Some(place) = text_of(value).filter(|place| !held.contains(place)) {
            let prefix = format!("{before_the_next}{on_new_lines}");
            before_the_next.clear();
            list.push_formatted(Value::from(place).decorated(prefix, ""));
        }
        before_the_next.push_str(comment_in(value.decor().suffix()));
    }
    before_the_next.push_str(comment_in(Some(declined.trailing())));
    list.set_trailing(format!("{before_the_next}{newline}"));
    list.set_trailing_comma(true);
    let written = document.to_string().replace("\r\n", "\n");
    Ok(written.replace('\n', newline))
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

pub fn write(file: &Path, text: &str) -> anyhow::Result<()> {
    let cannot = || format!("cannot write {}", file.display());
    let Ok(real) = file.canonicalize() else {
        return std::fs::write(file, text).with_context(cannot);
    };
    let folder = real.parent().with_context(cannot)?;
    let mut whole = tempfile::NamedTempFile::new_in(folder).with_context(cannot)?;
    whole.write_all(text.as_bytes()).with_context(cannot)?;
    let permissions = real.metadata().with_context(cannot)?.permissions();
    whole
        .as_file()
        .set_permissions(permissions)
        .with_context(cannot)?;
    whole.persist(&real).with_context(cannot)?;
    Ok(())
}

pub fn save<'a>(
    file: &Path,
    text: Option<&str>,
    guides: impl Iterator<Item = &'a super::guides::Guide>,
) -> anyhow::Result<()> {
    let top = file.parent().context("no checkout for the guides")?;
    let mut created = Vec::new();
    let result = (|| {
        for guide in guides {
            let path = top.join(&guide.destination);
            let folder = path.parent().context("no folder for the guide")?;
            if folder.is_symlink() {
                bail!(
                    "{} is a symbolic link: give the guides a folder in this checkout",
                    folder.display()
                );
            }
            std::fs::create_dir_all(folder)?;
            let mut new = std::fs::File::create_new(&path)
                .with_context(|| format!("cannot create {}", path.display()))?;
            created.push(path);
            new.write_all(guide.text().as_bytes())?;
        }
        if let Some(text) = text {
            write(file, text)?;
        }
        Ok(())
    })();
    if result.is_err() {
        for path in created {
            let _ = std::fs::remove_file(path);
        }
    }
    result
}
