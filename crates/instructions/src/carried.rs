use std::collections::BTreeSet;
use std::path::Path;

use crate::apps::{APPS, ReadAs};
use crate::files::Files;
use crate::paths::{file_name, parent};
use crate::{App, NotCounted, Part, Reading, When, front, markdown, reading};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    pub top: String,
    pub repository_files: BTreeSet<String>,
    pub parts: Vec<CarriedPart>,
    pub not_counted: Vec<NotCounted>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarriedPart {
    pub path: String,
    pub line: usize,
    pub apps: Vec<App>,
    pub begins: String,
    pub words: usize,
    pub code_spans: Vec<String>,
    pub opens: Option<Opens>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opens {
    pub names: BTreeSet<String>,
    pub paths: BTreeSet<String>,
}

pub fn carried_by_every_session(folder: &Path) -> anyhow::Result<Carried> {
    let files = Files::of(folder)?;
    let found = reading::read(&files);
    let mut parts = Vec::new();
    for file in &found.files {
        let text = found.texts.get(&file.path).map_or("", String::as_str);
        let (in_whole, described): (Vec<&Reading>, Vec<&Reading>) = file
            .readings
            .iter()
            .filter(|reading| reading.when == When::EverySession)
            .partition(|reading| reading.part == Part::Text);
        parts.extend(split_up(&file.path, text, &in_whole));
        parts.extend(description(&file.path, text, &described));
    }
    Ok(Carried {
        top: files.top().display().to_string(),
        repository_files: files.names().map(str::to_owned).collect(),
        parts,
        not_counted: found.not_counted,
    })
}

fn apps(readings: &[&Reading]) -> Vec<App> {
    let apps: BTreeSet<App> = readings.iter().map(|reading| reading.app).collect();
    apps.into_iter().collect()
}

fn split_up(path: &str, text: &str, readings: &[&Reading]) -> Vec<CarriedPart> {
    if readings.is_empty() {
        return Vec::new();
    }
    let rules = || {
        APPS.iter()
            .filter(|rules| readings.iter().any(|reading| reading.app == rules.app))
    };
    let leaves_out_front_matter = rules()
        .filter_map(|rules| rules.row_for(path))
        .any(|(row, _)| matches!(row.read_as, ReadAs::ClaudeRule | ReadAs::CursorRule));
    let body = if leaves_out_front_matter {
        front::split(text).1
    } else {
        text
    };
    let lines_before = text[..text.len() - body.len()].lines().count();
    let counts_comments = rules().any(|rules| !rules.drops_block_comments);
    markdown::sections(body, counts_comments)
        .into_iter()
        .map(|section| CarriedPart {
            path: path.to_owned(),
            line: lines_before + section.line,
            apps: apps(readings),
            begins: section.begins,
            words: section.words,
            code_spans: section.code_spans,
            opens: None,
        })
        .collect()
}

fn description(path: &str, text: &str, readings: &[&Reading]) -> Option<CarriedPart> {
    let words = readings.iter().map(|reading| reading.words).max()?;
    let (front, body) = front::split(text);
    let front = front.unwrap_or_default();
    let named = front.text("name");
    let begins = front
        .text("description")
        .unwrap_or_else(|| markdown::first_paragraph(body).to_owned());
    let paths: BTreeSet<String> = readings
        .iter()
        .map(|reading| reading.read_as.clone())
        .chain([path.to_owned()])
        .collect();
    let called = paths.iter().map(|path| {
        if file_name(path) == crate::apps::SKILL_FILE {
            file_name(parent(path)).to_owned()
        } else {
            file_name(path).trim_end_matches(".md").to_owned()
        }
    });
    Some(CarriedPart {
        path: path.to_owned(),
        line: 1,
        apps: apps(readings),
        begins,
        words,
        code_spans: Vec::new(),
        opens: Some(Opens {
            names: called.chain(named).collect(),
            paths,
        }),
    })
}
