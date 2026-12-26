use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::apps::{APPS, AppRules, BelowTheTop, KeptFromTheModel, ReadAs, Row, SKILL_FILE};
use crate::files::{Files, Real};
use crate::front::{self, Front};
use crate::markdown;
use crate::named::IMPORT_HOPS;
use crate::paths::{TOP, above, file_name, inside, joined, parent};
use crate::{File, NotCounted, Part, Reading, When};

const OUTSIDE: &str = "it links to a file outside the repository, whose words are not counted";

#[derive(Default)]
pub struct Found {
    pub files: Vec<File>,
    pub texts: BTreeMap<String, String>,
    pub not_counted: Vec<NotCounted>,
}

struct Named {
    name: String,
    real: String,
}

struct Reader<'a> {
    files: &'a Files,
    readings: BTreeMap<String, Vec<Reading>>,
    texts: BTreeMap<String, String>,
    not_counted: BTreeSet<NotCounted>,
}

pub fn read(files: &Files) -> Found {
    let mut reader = Reader {
        files,
        readings: BTreeMap::new(),
        texts: BTreeMap::new(),
        not_counted: BTreeSet::new(),
    };
    for name in files.names() {
        if APPS.iter().all(|rules| rules.row_for(name).is_none()) {
            continue;
        }
        let Some(named) = reader.open(name) else {
            continue;
        };
        for rules in APPS {
            if let Some((row, base)) = rules.row_for(name) {
                reader.read(rules, row, base, &named);
            }
        }
    }
    let Reader {
        readings,
        texts,
        not_counted,
        ..
    } = reader;
    let files = readings
        .into_iter()
        .map(|(path, readings)| File {
            words: words(texts.get(&path).map_or("", String::as_str)),
            readings: settled(&path, readings),
            path,
        })
        .collect();
    Found {
        files,
        texts,
        not_counted: not_counted.into_iter().collect(),
    }
}

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn settled(path: &str, readings: Vec<Reading>) -> Vec<Reading> {
    let mut settled = Vec::new();
    for rules in APPS {
        let mut own: Vec<Reading> = readings
            .iter()
            .filter(|reading| reading.app == rules.app)
            .cloned()
            .collect();
        if own.iter().any(Reading::happens) {
            own.retain(Reading::happens);
        }
        own.sort_by(|a, b| {
            (a.part, &a.when, a.imported_by.is_some(), &a.read_as).cmp(&(
                b.part,
                &b.when,
                b.imported_by.is_some(),
                &b.read_as,
            ))
        });
        if rules.reads_a_linked_file_once {
            let mut once: Vec<Reading> = Vec::new();
            for reading in own {
                let is_there = once.iter().any(|earlier| {
                    earlier.part == reading.part
                        && (earlier.when == When::EverySession || earlier.when == reading.when)
                });
                if !is_there {
                    once.push(reading);
                }
            }
            own = once;
        }
        if own.is_empty() {
            own.push(Reading {
                app: rules.app,
                when: When::NotRead { why: None },
                part: Part::Text,
                words: 0,
                read_as: path.to_owned(),
                imported_by: None,
            });
        }
        settled.extend(own);
    }
    settled
}

impl Reading {
    fn happens(&self) -> bool {
        !matches!(self.when, When::NotRead { .. })
    }
}

fn not_read(why: impl Into<String>) -> When {
    When::NotRead {
        why: Some(why.into()),
    }
}

impl Reader<'_> {
    fn open(&mut self, name: &str) -> Option<Named> {
        match self.files.real(name) {
            Ok(Real::File(real)) => self.load(&real).then(|| Named {
                name: name.to_owned(),
                real,
            }),
            Ok(Real::Outside) => {
                self.leave_out(name, OUTSIDE);
                None
            }
            Ok(Real::NoFile) => {
                if self.files.top().join(name).is_symlink() {
                    self.leave_out(name, "it links to nothing that can be read as a file");
                }
                None
            }
            Err(error) => {
                self.leave_out(name, &error);
                None
            }
        }
    }

    fn load(&mut self, real: &str) -> bool {
        if self.texts.contains_key(real) {
            return true;
        }
        match self.files.text(real) {
            Ok(text) => {
                self.texts.insert(real.to_owned(), text);
                true
            }
            Err(error) => {
                self.leave_out(real, &error);
                false
            }
        }
    }

    fn leave_out(&mut self, path: &str, why: &str) {
        self.not_counted.insert(NotCounted {
            path: path.to_owned(),
            why: why.to_owned(),
        });
    }

    fn text(&self, real: &str) -> &str {
        self.texts.get(real).map_or("", String::as_str)
    }

    fn add(&mut self, rules: &AppRules, file: &Named, when: When, part: Part, words: usize) {
        self.readings
            .entry(file.real.clone())
            .or_default()
            .push(Reading {
                app: rules.app,
                words: if matches!(when, When::NotRead { .. }) {
                    0
                } else {
                    words
                },
                when,
                part,
                read_as: file.name.clone(),
                imported_by: None,
            });
    }

    fn read(&mut self, rules: &AppRules, row: &Row, base: &str, file: &Named) {
        let at_hand = match (base == TOP, row.below_the_top) {
            (true, _) => When::EverySession,
            (false, BelowTheTop::WorkingInFolder) => When::WorkingInFolder {
                folder: base.to_owned(),
            },
            (false, BelowTheTop::StartedInFolder) => When::StartedInFolder {
                folder: base.to_owned(),
            },
            (false, BelowTheTop::NotRead) => When::NotRead { why: None },
        };
        let is_listed_only = matches!(at_hand, When::NotRead { .. });
        match row.read_as {
            ReadAs::Nothing(why) => self.add(rules, file, not_read(why), Part::Text, 0),
            _ if is_listed_only => self.add(rules, file, at_hand, Part::Text, 0),
            ReadAs::Instructions => self.instructions(rules, base, at_hand, file),
            ReadAs::InsteadOf {
                others,
                others_at_the_top_too,
            } => {
                let mut folders = vec![base];
                if others_at_the_top_too {
                    folders.insert(0, TOP);
                }
                let other = folders
                    .iter()
                    .flat_map(|folder| others.iter().map(|other| inside(folder, other)))
                    .find(|other| self.files.has(other));
                match other {
                    Some(other) => {
                        let why = format!("{} reads {other} and so not this", rules.app);
                        self.add(rules, file, not_read(why), Part::Text, 0);
                    }
                    None => self.instructions(rules, base, at_hand, file),
                }
            }
            ReadAs::ClaudeRule => {
                let (front, body) = front::split(self.text(&file.real));
                let when = for_paths(front.as_ref(), &["paths"], base).unwrap_or(at_hand);
                let body = body.to_owned();
                self.whole(rules, when, file, &body);
            }
            ReadAs::CursorRule => self.cursor_rule(rules, base, at_hand, file),
            ReadAs::Command => self.for_the_model_to_pick(rules, at_hand, file),
            ReadAs::Skill => self.in_a_skill(rules, row, base, at_hand, file),
        }
    }

    fn instructions(&mut self, rules: &AppRules, base: &str, at_hand: When, file: &Named) {
        let mut text = self.text(&file.real).to_owned();
        if let Some(limit) = rules.reads_at_most_bytes {
            let above: usize = above(base)
                .filter(|_| base != TOP)
                .map(|folder| self.bytes_read_in(rules, folder))
                .sum();
            let left = limit.saturating_sub(above);
            if left == 0 {
                let why = format!(
                    "the files above it fill the {limit} bytes {} reads",
                    rules.app
                );
                return self.add(rules, file, not_read(why), Part::Text, 0);
            }
            text = String::from_utf8_lossy(&text.as_bytes()[..left.min(text.len())]).into_owned();
        }
        self.whole(rules, at_hand, file, &text);
    }

    fn bytes_read_in(&self, rules: &AppRules, folder: &str) -> usize {
        rules
            .rows
            .iter()
            .filter(|row| matches!(row.read_as, ReadAs::Instructions | ReadAs::InsteadOf { .. }))
            .filter_map(|row| row.place.name())
            .map(|name| self.files.top().join(inside(folder, name)))
            .find(|path| path.is_file())
            .and_then(|path| path.metadata().ok())
            .map_or(0, |found| {
                usize::try_from(found.len()).unwrap_or(usize::MAX)
            })
    }

    fn whole(&mut self, rules: &AppRules, when: When, file: &Named, text: &str) {
        let count = if rules.drops_block_comments {
            words(&markdown::without_block_comments(text))
        } else {
            words(text)
        };
        self.add(rules, file, when.clone(), Part::Text, count);
        if rules.follows_imports {
            let mut seen = BTreeSet::from([file.real.clone()]);
            self.imports(rules, &when, &file.name, text, IMPORT_HOPS, &mut seen);
        }
    }

    fn imports(
        &mut self,
        rules: &AppRules,
        when: &When,
        from: &str,
        text: &str,
        hops_left: usize,
        seen: &mut BTreeSet<String>,
    ) {
        if hops_left == 0 {
            return;
        }
        for path in markdown::imports(text) {
            let real = match self.files.real_at(&self.imported(from, &path)) {
                Ok(Real::File(real)) => real,
                Ok(Real::Outside) => {
                    let why = format!(
                        "it imports {path}, a file outside the repository, whose words are not counted"
                    );
                    self.leave_out(from, &why);
                    continue;
                }
                Ok(Real::NoFile) | Err(_) => continue,
            };
            if !seen.insert(real.clone()) || !self.load(&real) {
                continue;
            }
            let text = self.text(&real).to_owned();
            let name = joined(parent(from), &path)
                .filter(|name| self.files.has(name))
                .unwrap_or_else(|| real.clone());
            self.readings.entry(real).or_default().push(Reading {
                app: rules.app,
                when: when.clone(),
                part: Part::Text,
                words: words(&markdown::without_block_comments(&text)),
                read_as: name.clone(),
                imported_by: Some(from.to_owned()),
            });
            self.imports(rules, when, &name, &text, hops_left - 1, seen);
        }
    }

    fn imported(&self, from: &str, path: &str) -> PathBuf {
        match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
            (Some(path), Some(home)) => Path::new(&home).join(path),
            _ => self.files.top().join(parent(from)).join(path),
        }
    }

    fn cursor_rule(&mut self, rules: &AppRules, base: &str, at_hand: When, file: &Named) {
        let (front, body) = front::split(self.text(&file.real));
        let front = front.unwrap_or_default();
        let count = words(body);
        let described = front.text("description").map(|text| words(&text));
        if front.is("alwaysApply", "true") {
            self.add(rules, file, at_hand, Part::Text, count);
        } else if let Some(when) = for_paths(Some(&front), &["globs"], base) {
            self.add(rules, file, when, Part::Text, count);
        } else if let Some(described) = described {
            self.add(rules, file, at_hand, Part::Description, described);
            self.add(rules, file, When::ModelPicksIt, Part::Text, count);
        } else {
            self.add(rules, file, When::AskedForByName, Part::Text, count);
        }
    }

    fn in_a_skill(&mut self, rules: &AppRules, row: &Row, base: &str, at_hand: When, file: &Named) {
        if row.place.is_a_skill(base, &file.name) {
            return self.for_the_model_to_pick(rules, at_hand, file);
        }
        let holder = std::iter::once(parent(&file.name))
            .chain(above(parent(&file.name)))
            .map(|folder| inside(folder, SKILL_FILE))
            .find(|skill| row.place.is_a_skill(base, skill) && self.files.has(skill));
        if let Some(skill) = holder.and_then(|skill| self.open(&skill)) {
            let when = self.when_a_skill_is_opened(rules, &skill);
            let count = words(self.text(&file.real));
            self.add(rules, file, when, Part::Text, count);
        }
    }

    fn when_a_skill_is_opened(&self, rules: &AppRules, skill: &Named) -> When {
        let (front, _) = front::split(self.text(&skill.real));
        let front = front.unwrap_or_default();
        if rules.skill_needs_a_description && front.text("description").is_none() {
            return not_read(format!("{} skips a skill without a description", rules.app));
        }
        let is_kept_from_it = match rules.skill_kept_from_the_model {
            KeptFromTheModel::WhenTrue(key) => front.is(key, "true"),
            KeptFromTheModel::WhenFalseIn { file, key } => self
                .files
                .text(&inside(parent(&skill.name), file))
                .is_ok_and(|text| front::says_false(&text, key)),
        };
        if is_kept_from_it {
            When::AskedForByName
        } else {
            When::ModelPicksIt
        }
    }

    fn for_the_model_to_pick(&mut self, rules: &AppRules, at_hand: When, file: &Named) {
        let (front, body) = front::split(self.text(&file.real));
        let front = front.unwrap_or_default();
        let count = words(body);
        let folder_or_file = if file_name(&file.name) == SKILL_FILE {
            file_name(parent(&file.name))
        } else {
            file_name(&file.name).trim_end_matches(".md")
        };
        let name = front
            .text("name")
            .unwrap_or_else(|| folder_or_file.to_owned());
        let shown = match rules.shows_of_a_skill {
            Part::NameAndPath => format!("{name} {}", file.name),
            Part::Text | Part::Description => {
                let described = front
                    .text("description")
                    .unwrap_or_else(|| markdown::first_paragraph(body).to_owned());
                let when_to_use = front.text("when_to_use").unwrap_or_default();
                let described = format!("{described} {when_to_use}");
                let limit = rules.description_at_most_chars.unwrap_or(usize::MAX);
                let described: String = described.chars().take(limit).collect();
                format!("{name} {described}")
            }
        };
        let listed_when = for_paths(Some(&front), rules.skill_paths, TOP).unwrap_or(at_hand);
        let opened = self.when_a_skill_is_opened(rules, file);
        if opened == When::ModelPicksIt {
            let part = rules.shows_of_a_skill;
            self.add(rules, file, listed_when, part, words(&shown));
        }
        self.add(rules, file, opened, Part::Text, count);
    }
}

fn for_paths(front: Option<&Front>, keys: &[&str], base: &str) -> Option<When> {
    let front = front?;
    let paths: Vec<String> = keys
        .iter()
        .map(|key| front.globs(key))
        .find(|globs| !globs.is_empty())?
        .iter()
        .map(|glob| inside(base, glob))
        .collect();
    Some(When::ForPaths { paths })
}
