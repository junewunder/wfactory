use instructions::{App, File, Listing, Part, Reading, When};

use crate::commands::table;
use crate::output::Render;

fn when(reading: &Reading) -> String {
    match &reading.when {
        When::EverySession => String::from("in every session"),
        When::WorkingInFolder { folder } => format!("working in {folder}"),
        When::StartedInFolder { folder } => format!("started in {folder}"),
        When::ForPaths { paths } => format!("for {}", paths.join(", ")),
        When::ModelPicksIt => String::from("when the model picks it"),
        When::AskedForByName => String::from("when asked for by name"),
        When::NotRead { why: None } => String::from("not read"),
        When::NotRead { why: Some(why) } => format!("not read: {why}"),
    }
}

fn reads(reading: &Reading) -> String {
    if matches!(reading.when, When::NotRead { .. }) {
        return String::from("-");
    }
    let part = match reading.part {
        Part::Text => "",
        Part::Description => " (description)",
        Part::NameAndPath => " (name and path)",
    };
    format!("{}{part}", reading.words)
}

fn read_as(file: &File, reading: &Reading) -> String {
    match &reading.imported_by {
        Some(importer) => format!("import of {importer}"),
        None if reading.read_as != file.path => reading.read_as.clone(),
        None => String::from("-"),
    }
}

fn rows(file: &File) -> Vec<[String; 6]> {
    let mut told: Vec<(Vec<App>, [String; 3])> = Vec::new();
    for reading in &file.readings {
        let cells = [when(reading), reads(reading), read_as(file, reading)];
        match told.iter_mut().find(|(_, earlier)| *earlier == cells) {
            Some((apps, _)) => apps.push(reading.app),
            None => told.push((vec![reading.app], cells)),
        }
    }
    told.into_iter()
        .enumerate()
        .map(|(n, (apps, [when, reads, read_as]))| {
            let (path, words) = if n == 0 {
                (file.path.clone(), file.words.to_string())
            } else {
                Default::default()
            };
            let apps: Vec<String> = apps.iter().map(App::to_string).collect();
            [path, words, apps.join(", "), reads, read_as, when]
        })
        .collect()
}

fn files(count: usize) -> String {
    match count {
        1 => String::from("1 file"),
        count => format!("{count} files"),
    }
}

impl Render for Listing {
    fn human(&self) -> String {
        if self.files.is_empty() && self.not_counted.is_empty() {
            return format!("No instruction file is in {}.", self.top);
        }
        let mut parts = Vec::new();
        let carried: Vec<Vec<String>> = self
            .every_session
            .iter()
            .map(|carried| {
                vec![
                    carried.app.to_string(),
                    format!("{} words", carried.words),
                    format!("from {}", files(carried.files)),
                ]
            })
            .collect();
        parts.push(format!(
            "Every session started in {} carries:\n{}",
            self.top,
            table(&carried)
        ));
        let heads = ["FILE", "WORDS", "APP", "READS", "READ AS", "WHEN"].map(String::from);
        let rows: Vec<[String; 6]> = std::iter::once(heads)
            .chain(self.files.iter().flat_map(rows))
            .collect();
        parts.push(table(&rows));
        if !self.copies.is_empty() {
            let lines: Vec<String> = self
                .copies
                .iter()
                .map(|copies| format!("{} words: {}", copies.words, copies.paths.join(", ")))
                .collect();
            parts.push(format!("Copies, the same text at:\n{}", lines.join("\n")));
        }
        if !self.not_counted.is_empty() {
            let lines: Vec<String> = self
                .not_counted
                .iter()
                .map(|not| format!("{}: {}", not.path, not.why))
                .collect();
            parts.push(format!("Not counted:\n{}", lines.join("\n")));
        }
        parts.join("\n\n")
    }
}
