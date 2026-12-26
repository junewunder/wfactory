mod names;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use instructions::{App, NameKind, NotCounted, Sentence, Worded};
use serde::Serialize;

use self::names::{Names, variables};
use crate::instructions_needed::named::Repository;
use crate::output::Render;

const SAYS_TO_RUN: [&str; 5] = ["run", "running", "runs", "rerun", "execute"];
const SAYS_TO_SET: [&str; 6] = ["set", "setting", "sets", "export", "exporting", "unset"];
const SAYS_IT_IS_A_VARIABLE: [&str; 5] = ["variable", "variables", "environment", "env", "var"];
const STANDS_BETWEEN: [&str; 9] = [
    "the", "a", "any", "your", "either", "both", "and", "or", "nor",
];

#[derive(Debug, Serialize)]
pub struct InstructionConflicts {
    top: String,
    conflicts: Vec<Conflict>,
    seen_by_no_single_session: Vec<Conflict>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    forbidden_but_not_recognised: Vec<NotRecognised>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_counted: Vec<NotCounted>,
}

#[derive(Debug, Serialize)]
struct Conflict {
    name: String,
    forbidden: Said,
    named: Said,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct NotRecognised {
    path: String,
    line: usize,
    code_span: String,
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
        .filter(|check| !check.script.is_only_in_a_guide())
        .filter_map(|check| check.script.command.split_whitespace().next());
    let sentences = || found.files.iter().flat_map(|file| &file.sentences);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut repository = Repository {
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
            let said_to_be = spans_said_to_be_variables(sentence);
            let spans = sentence.code_spans.iter().zip(said_to_be);
            spans.flat_map(|(at, is_said_to_be)| {
                variables(&sentence.text[at.clone()])
                    .into_iter()
                    .filter(move |variable| variable.is_surely_one || is_said_to_be)
            })
        })
        .map(|variable| variable.name.to_owned())
        .collect();
    let programs_forbidden: Vec<&str> = found
        .files
        .iter()
        .flat_map(|file| Read::of(file, &repository, &known_variables).mentions)
        .filter(|mention| mention.is_forbidden && mention.names.kind().is_none())
        .filter_map(|mention| program_if_a_command(mention.written))
        .collect();
    repository.programs_seen.extend(programs_forbidden);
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
        forbidden_but_not_recognised: read.iter().flat_map(Read::not_recognised).collect(),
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

fn spans_said_to_be_variables(sentence: &Sentence) -> Vec<bool> {
    let words = |text: &str| -> Vec<String> {
        text.split(|letter: char| !letter.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let spans = &sentence.code_spans;
    let mut said = Vec::with_capacity(spans.len());
    let mut from = 0;
    for (n, span) in spans.iter().enumerate() {
        let until = spans.get(n + 1).map_or(sentence.text.len(), |it| it.start);
        let before = words(&sentence.text[from..span.start]);
        let after = words(&sentence.text[span.end..until]);
        let says_what_it_is = |word: &String| SAYS_IT_IS_A_VARIABLE.contains(&word.as_str());
        let last = before
            .iter()
            .rev()
            .find(|word| !STANDS_BETWEEN.contains(&word.as_str()));
        said.push(
            after.first().is_some_and(says_what_it_is)
                || match last {
                    Some(last) => says_what_it_is(last) || SAYS_TO_SET.contains(&last.as_str()),
                    None => said.last().copied().unwrap_or_default(),
                },
        );
        from = span.end;
    }
    said
}

fn program_if_a_command(span: &str) -> Option<&str> {
    let (program, _) = span.trim().split_once(char::is_whitespace)?;
    let is_one = program.starts_with(|first: char| first.is_ascii_alphanumeric())
        && program
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || "-_.".contains(letter));
    is_one.then_some(program)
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
            let kinds: Vec<_> = named
                .iter()
                .map(|(span, names)| {
                    let may_be_a_command = program_if_a_command(span).map(|_| NameKind::Command);
                    names.kind().or(may_be_a_command)
                })
                .collect();
            let forbidden = instructions::forbidden(&sentence.text, &sentence.code_spans, &kinds);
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

    fn not_recognised(&self) -> Vec<NotRecognised> {
        let mut found: Vec<NotRecognised> = self
            .forbidden()
            .filter(|mention| mention.names.kind().is_none())
            .map(|mention| NotRecognised {
                path: self.file.path.clone(),
                line: mention.sentence.line,
                code_span: mention.written.to_owned(),
            })
            .collect();
        found.dedup();
        found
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
                "No instruction file or guide in {} forbids a command, variable or path recognised in a code span that another names without forbidding it.",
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
        if !self.forbidden_but_not_recognised.is_empty() {
            let lines: Vec<String> = self
                .forbidden_but_not_recognised
                .iter()
                .map(|it| format!("{}:{}: `{}`", it.path, it.line, it.code_span))
                .collect();
            sections.push(format!(
                "Forbidden, but not recognised as a command, variable or path, so not looked for in the other files:\n{}",
                lines.join("\n")
            ));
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
