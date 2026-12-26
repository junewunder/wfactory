mod forbidding;
mod names;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use instructions::{App, NotCounted, Sentence, Worded};
use serde::Serialize;

use self::names::{Names, variables};
use crate::instructions_needed::named::Repository;
use crate::output::Render;

const SAYS_TO_RUN: [&str; 5] = ["run", "running", "runs", "rerun", "execute"];

#[derive(Debug, Serialize)]
pub struct InstructionConflicts {
    top: String,
    conflicts: Vec<Conflict>,
    seen_by_no_single_session: Vec<Conflict>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_counted: Vec<NotCounted>,
}

#[derive(Debug, Serialize)]
struct Conflict {
    name: String,
    forbidden: Said,
    named: Said,
}

#[derive(Debug, Serialize)]
struct Said {
    path: String,
    is_a_guide: bool,
    apps: Vec<App>,
    sentences: Vec<Quoted>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Quoted {
    line: usize,
    sentence: String,
}

struct Mention<'a> {
    written: &'a str,
    sentence: &'a Sentence,
    names: Names,
    is_forbidden: bool,
}

struct Read<'a> {
    file: &'a Worded,
    mentions: Vec<Mention<'a>>,
}

struct Forbidden<'a> {
    first: &'a Mention<'a>,
    sentences: Vec<Quoted>,
}

pub fn conflicts(checkout: &Path) -> anyhow::Result<InstructionConflicts> {
    let found = instructions::in_sentences(checkout)?;
    let declared = repo_checks::list(checkout)?.checks;
    let declared = declared
        .iter()
        .filter_map(|check| check.script.command.split_whitespace().next());
    let sentences = || found.files.iter().flat_map(|file| &file.sentences);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let repository = Repository {
        top: Path::new(&found.top),
        files: &found.repository_files,
        home: home.as_deref(),
        programs_seen: sentences()
            .flat_map(programs_it_says_to_run)
            .chain(declared)
            .collect(),
    };
    let known_variables: BTreeSet<String> = sentences()
        .flat_map(|sentence| {
            sentence
                .code_spans
                .iter()
                .map(|at| &sentence.text[at.clone()])
        })
        .flat_map(variables)
        .filter(|variable| variable.is_surely_one)
        .map(|variable| variable.name.to_owned())
        .collect();
    let read: Vec<Read<'_>> = found
        .files
        .iter()
        .map(|file| Read::of(file, &repository, &known_variables))
        .collect();
    let (together, apart) = read
        .iter()
        .flat_map(|one| read.iter().map(move |other| (one, other)))
        .filter(|(one, other)| one.file.path != other.file.path)
        .flat_map(|(one, other)| {
            let is_seen = !one.file.apps_that_read_both(other.file).is_empty();
            let between = one.disagrees_with(other);
            between.into_iter().map(move |it| (is_seen, it))
        })
        .partition::<Vec<_>, _>(|(is_seen, _)| *is_seen);
    let conflicts = |some: Vec<(bool, Conflict)>| some.into_iter().map(|(_, it)| it).collect();
    Ok(InstructionConflicts {
        conflicts: conflicts(together),
        seen_by_no_single_session: conflicts(apart),
        not_counted: found.not_counted,
        top: found.top,
    })
}

fn programs_it_says_to_run(sentence: &Sentence) -> impl Iterator<Item = &str> {
    sentence.code_spans.iter().filter_map(|at| {
        let before = sentence.text[..at.start].trim_end_matches('`');
        let last = before.split_whitespace().next_back()?.to_lowercase();
        let says_so = SAYS_TO_RUN.contains(&last.as_str());
        sentence.text[at.clone()]
            .split_whitespace()
            .next()
            .filter(|_| says_so)
    })
}

impl<'a> Read<'a> {
    fn of(
        file: &'a Worded,
        repository: &Repository<'_>,
        known_variables: &BTreeSet<String>,
    ) -> Read<'a> {
        let beside = Path::new(&file.path)
            .parent()
            .and_then(Path::to_str)
            .unwrap_or_default();
        let mut mentions = Vec::new();
        for sentence in &file.sentences {
            let named: Vec<(&str, Names)> = sentence
                .code_spans
                .iter()
                .map(|at| {
                    let span = &sentence.text[at.clone()];
                    let names = Names::in_span(span, beside, repository, known_variables);
                    (span, names)
                })
                .collect();
            let kinds: Vec<_> = named.iter().map(|(_, names)| names.kind()).collect();
            let forbidden = forbidding::forbidden(&sentence.text, &sentence.code_spans, &kinds);
            let every = named.into_iter().enumerate();
            mentions.extend(every.map(|(n, (written, names))| Mention {
                written,
                sentence,
                names,
                is_forbidden: forbidden.contains(&n),
            }));
        }
        Read { file, mentions }
    }

    fn forbidden(&self) -> impl Iterator<Item = &Mention<'a>> {
        self.mentions.iter().filter(|it| it.is_forbidden)
    }

    fn forbidden_once_each(&self) -> Vec<Forbidden<'_>> {
        let mut once: Vec<Forbidden<'_>> = Vec::new();
        for mention in self.forbidden() {
            let quoted = Quoted::from(mention.sentence);
            let same = once.iter_mut().find(|earlier| {
                let earlier = &earlier.first.names;
                earlier.are_named_by(&mention.names) && mention.names.are_named_by(earlier)
            });
            match same {
                Some(same) if same.sentences.contains(&quoted) => {}
                Some(same) => same.sentences.push(quoted),
                None => once.push(Forbidden {
                    first: mention,
                    sentences: vec![quoted],
                }),
            }
        }
        once
    }

    fn disagrees_with(&self, other: &Read<'_>) -> Vec<Conflict> {
        let allows = |mention: &&Mention<'_>| {
            !other
                .forbidden()
                .any(|banned| banned.names.are_named_by(&mention.names))
        };
        self.forbidden_once_each()
            .into_iter()
            .filter_map(|forbidden| {
                let named = other.mentions.iter().filter(allows);
                let mut sentences: Vec<Quoted> = named
                    .filter(|mention| forbidden.first.names.are_named_by(&mention.names))
                    .map(|mention| Quoted::from(mention.sentence))
                    .collect();
                sentences.dedup();
                (!sentences.is_empty()).then(|| Conflict {
                    name: forbidden.first.written.to_owned(),
                    forbidden: Said::of(self.file, forbidden.sentences),
                    named: Said::of(other.file, sentences),
                })
            })
            .collect()
    }
}

impl From<&Sentence> for Quoted {
    fn from(sentence: &Sentence) -> Quoted {
        Quoted {
            line: sentence.line,
            sentence: sentence.text.clone(),
        }
    }
}

impl Said {
    fn of(file: &Worded, sentences: Vec<Quoted>) -> Said {
        Said {
            path: file.path.clone(),
            is_a_guide: file.is_a_guide,
            apps: file.apps(),
            sentences,
        }
    }

    fn told(&self, how: &str) -> String {
        let apps: Vec<String> = self.apps.iter().map(App::to_string).collect();
        let readers = if self.is_a_guide {
            String::from("a guide, for every app")
        } else if apps.is_empty() {
            String::from("read by no app")
        } else {
            format!("read by {}", apps.join(", "))
        };
        let sentences = self
            .sentences
            .iter()
            .map(|it| format!("\n    line {}: {}", it.line, it.sentence));
        format!(
            "  {how} in {} ({readers}){}",
            self.path,
            sentences.collect::<String>()
        )
    }
}

fn told(conflicts: &[Conflict]) -> impl Iterator<Item = String> {
    conflicts.iter().map(|it| {
        format!(
            "`{}`\n{}\n{}",
            it.name,
            it.forbidden.told("forbidden"),
            it.named.told("named")
        )
    })
}

impl Render for InstructionConflicts {
    fn human(&self) -> String {
        let mut sections = Vec::new();
        if self.conflicts.is_empty() && self.seen_by_no_single_session.is_empty() {
            sections.push(format!(
                "No instruction file or guide in {} forbids a name in a code span that another names without forbidding it.",
                self.top
            ));
        }
        if !self.conflicts.is_empty() {
            sections.push(format!(
                "Names that one file in {} forbids and another names without forbidding them. Whether the two disagree is for a reader to judge:",
                self.top
            ));
            sections.extend(told(&self.conflicts));
        }
        if !self.seen_by_no_single_session.is_empty() {
            sections.push(format!(
                "The same, in files of {} that no single session sees both of:",
                self.top
            ));
            sections.extend(told(&self.seen_by_no_single_session));
        }
        if !self.not_counted.is_empty() {
            let lines: Vec<String> = self
                .not_counted
                .iter()
                .map(|not| format!("{}: {}", not.path, not.why))
                .collect();
            sections.push(format!("Not counted:\n{}", lines.join("\n")));
        }
        sections.join("\n\n")
    }
}
