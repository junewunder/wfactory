use std::collections::BTreeSet;
use std::path::Path;

use globset::GlobBuilder;
use serde::Serialize;

use crate::apps::{APPS, ReadAs};
use crate::files::Files;
use crate::paths::{TOP, below, inside};
use crate::reading::{self, Found};
use crate::{App, File, Part, Reading, When, front, markdown};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BesideCode {
    pub path: String,
    pub about: Vec<String>,
    pub read_by: Vec<App>,
    pub words: usize,
    #[serde(skip)]
    pub folder: String,
    #[serde(skip)]
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Session<'a> {
    pub app: App,
    pub started_in: Option<&'a str>,
}

pub fn beside_code(folder: &Path) -> anyhow::Result<Vec<BesideCode>> {
    let files = Files::of(folder)?;
    let found = reading::read(&files);
    Ok(found
        .files
        .iter()
        .filter_map(|file| BesideCode::of(file, &found, &files))
        .collect())
}

pub fn not_loaded<'c>(
    top: &Path,
    session: Session<'_>,
    changed: &[&'c str],
) -> anyhow::Result<Vec<(BesideCode, &'c str)>> {
    let files = Files::that_may_be_about(top, changed);
    let found = reading::read(&files);
    let mut texts: BTreeSet<&str> = BTreeSet::new();
    let mut missed: Vec<(BesideCode, &str)> = Vec::new();
    for file in &found.files {
        let misses = |path: &&&str| file.is_about(path) && !session.loads(file, path);
        if let Some(path) = changed.iter().find(misses) {
            missed.extend(BesideCode::of(file, &found, &files).map(|it| (it, *path)));
        } else if changed.iter().any(|path| session.loads(file, path)) {
            texts.extend(found.texts.get(&file.path).map(|text| text.trim()));
        }
    }
    files.leave_out_rules_git_ignores(&mut missed)?;
    missed.sort_by(|(a, _), (b, _)| a.outermost_first().cmp(&b.outermost_first()));
    missed.retain(|(it, _)| {
        let text = found.texts.get(&it.path);
        text.is_some_and(|text| texts.insert(text.trim()))
    });
    Ok(missed)
}

impl File {
    fn is_about(&self, changed: &str) -> bool {
        self.readings
            .iter()
            .any(|reading| reading.is_about(changed))
    }
}

impl BesideCode {
    fn of(file: &File, found: &Found, files: &Files) -> Option<BesideCode> {
        let calling: Vec<&Reading> = file
            .readings
            .iter()
            .filter(|reading| !reading.about().is_empty())
            .collect();
        let folder = calling
            .iter()
            .map(|reading| reading.folder())
            .min_by_key(|folder| depth(folder))?;
        if is_replaced(&file.path, files) {
            return None;
        }
        let text = found.texts.get(&file.path)?;
        let text = if is_a_rule(&file.path) {
            front::split(text).1
        } else {
            text
        };
        if only_imports(text) {
            return None;
        }
        let about: BTreeSet<String> = calling.iter().flat_map(|it| it.about()).collect();
        let read_by: BTreeSet<App> = calling.iter().map(|reading| reading.app).collect();
        Some(BesideCode {
            path: file.path.clone(),
            about: about.into_iter().collect(),
            read_by: read_by.into_iter().collect(),
            words: text.split_whitespace().count(),
            folder: folder.to_owned(),
            text: text.trim().to_owned(),
        })
    }

    fn outermost_first(&self) -> (usize, &str) {
        (depth(&self.folder), &self.path)
    }
}

impl Session<'_> {
    fn loads(&self, file: &File, changed: &str) -> bool {
        file.readings
            .iter()
            .filter(|reading| reading.app == self.app && reading.part == Part::Text)
            .any(|reading| match &reading.when {
                When::EverySession => true,
                When::StartedInFolder { folder } => self
                    .started_in
                    .is_some_and(|started| started == folder || below(started, folder).is_some()),
                _ => reading.is_about(changed),
            })
    }
}

impl Reading {
    fn about(&self) -> Vec<String> {
        match &self.when {
            _ if self.part != Part::Text => Vec::new(),
            When::WorkingInFolder { folder } | When::StartedInFolder { folder } => {
                vec![inside(folder, "**")]
            }
            When::ForPaths { paths } => paths.clone(),
            _ => Vec::new(),
        }
    }

    fn folder(&self) -> &str {
        match &self.when {
            When::WorkingInFolder { folder } | When::StartedInFolder { folder } => folder,
            _ => {
                let source = self.imported_by.as_ref().unwrap_or(&self.read_as);
                APPS.iter()
                    .filter(|rules| rules.app == self.app)
                    .find_map(|rules| rules.row_for(source))
                    .map_or(TOP, |(_, base)| base)
            }
        }
    }

    fn is_about(&self, changed: &str) -> bool {
        let folder = self.folder();
        let Some(changed) = below(changed, folder).filter(|_| self.part == Part::Text) else {
            return false;
        };
        match &self.when {
            When::WorkingInFolder { .. } | When::StartedInFolder { .. } => true,
            When::ForPaths { paths } => paths
                .iter()
                .filter_map(|glob| below(glob, folder))
                .any(|glob| matches(glob, changed)),
            _ => false,
        }
    }
}

fn matches(glob: &str, path: &str) -> bool {
    let glob = glob.trim_start_matches("./").trim_start_matches('/');
    GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .is_ok_and(|glob| glob.compile_matcher().is_match(path))
}

fn depth(folder: &str) -> usize {
    folder.split('/').filter(|part| !part.is_empty()).count()
}

fn is_a_rule(path: &str) -> bool {
    APPS.iter()
        .filter_map(|rules| rules.row_for(path))
        .any(|(row, _)| matches!(row.read_as, ReadAs::ClaudeRule | ReadAs::CursorRule))
}

fn is_replaced(path: &str, files: &Files) -> bool {
    APPS.iter()
        .filter_map(|rules| rules.row_for(path))
        .any(|(row, base)| match row.read_as {
            ReadAs::InsteadOf {
                others,
                others_at_the_top_too: false,
            } => others.iter().any(|other| files.has(&inside(base, other))),
            _ => false,
        })
}

fn only_imports(text: &str) -> bool {
    markdown::without_block_comments(text)
        .split_whitespace()
        .all(|word| word.starts_with('@'))
}
