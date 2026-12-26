use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;

pub const FOLDER: &str = "plans";
const ENDING: &str = "toml";

pub fn path_of(name: &str) -> anyhow::Result<PathBuf> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
        anyhow::bail!("{name:?} names no plan: give the NAME of {FOLDER}/NAME.{ENDING}");
    }
    Ok(Path::new(FOLDER).join(format!("{name}.{ENDING}")))
}

pub fn text_of(root: &Path, name: &str) -> anyhow::Result<String> {
    let path = path_of(name)?;
    match std::fs::read_to_string(root.join(&path)) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let names = names_in(root)?;
            let there = match names.is_empty() {
                true => format!("there is no plan in {FOLDER}/"),
                false => format!("the plans are {}", names.join(", ")),
            };
            anyhow::bail!("there is no {}: {there}", path.display())
        }
        read => read.with_context(|| format!("cannot read {}", path.display())),
    }
}

pub fn names_in(root: &Path) -> anyhow::Result<Vec<String>> {
    let entries = match std::fs::read_dir(root.join(FOLDER)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.with_context(|| format!("cannot read {FOLDER}/"))?,
    };
    let mut names = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ending| ending == ENDING)
            && let Some(name) = path.file_stem()
        {
            names.push(name.to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}
