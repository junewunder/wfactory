use std::path::Path;

use serde::{Deserialize, Serialize};

pub const KEPT_AS: &str = "longest lines";
pub const MEASURE: &str = "longest-line 1";

#[derive(Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub text: String,
}

pub fn of(source: &Source) -> usize {
    source.text.lines().map(str::len).max().unwrap_or(0)
}

pub fn sources(folder: &Path) -> std::io::Result<Vec<Source>> {
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        sources.push(Source {
            name: entry.file_name().to_string_lossy().into_owned(),
            text: std::fs::read_to_string(entry.path())?,
        });
    }
    sources.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(sources)
}

pub fn report(sources: &[Source], longest: &[usize], made: usize) -> String {
    let mut text: String = sources
        .iter()
        .zip(longest)
        .map(|(source, longest)| format!("{} {longest}\n", source.name))
        .collect();
    text.push_str(&format!("measured {made} of {}", sources.len()));
    text
}
