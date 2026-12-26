pub mod named;
mod package_scripts;
pub mod past;

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use instructions::{App, Carried, CarriedPart, NotCounted, Opens};
use jiff::Timestamp;
use repo_checks::{Kind, Lints, SaidBy, says_it_checks};
use serde::Serialize;

use self::named::{Named, NamedCommand, NamedPath, Repository};
use self::past::{Places, Session, Touched};
use crate::cli::InstructionsAsked;
use crate::commands::{since_micros, table};
use crate::output::Render;
use crate::report::checkout::{CheckoutFolders, read_checkout};
use crate::report::{kept_transcripts, one_line};

const FEWEST_TO_RANK: usize = 10;

#[derive(Debug, Serialize)]
pub struct InstructionsNeeded {
    top: String,
    checkout: CheckoutFolders,
    sessions: usize,
    ranked: bool,
    parts: Vec<PartNeeded>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_counted: Vec<NotCounted>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "told_by", rename_all = "snake_case")]
enum Need {
    WhatItNames { sessions: usize },
    OpeningTheSkill { sessions: usize },
    CannotTell,
}

#[derive(Debug, Serialize)]
struct Held {
    name: String,
    file: String,
}

#[derive(Debug, Serialize)]
struct PartNeeded {
    path: String,
    line: usize,
    apps: Vec<App>,
    begins: String,
    words: usize,
    need: Need,
    words_times_sessions_without_need: Option<usize>,
    already_held: Vec<Held>,
    code_spans_not_recognised: Vec<String>,
}

impl Need {
    fn sessions(&self) -> Option<usize> {
        match self {
            Need::WhatItNames { sessions } | Need::OpeningTheSkill { sessions } => Some(*sessions),
            Need::CannotTell => None,
        }
    }
}

pub fn needed(
    state_dir: Option<&Path>,
    asked: &InstructionsAsked,
    now: Timestamp,
) -> anyhow::Result<InstructionsNeeded> {
    let since = since_micros(now, asked.since)?;
    let carried = instructions::carried_by_every_session(&asked.checkout)?;
    let (checkout, folders) = read_checkout(state_dir, &asked.checkout, &asked.transcripts)?;
    let mut checkouts: Vec<PathBuf> = checkout
        .read
        .iter()
        .map(|read| &read.worktree)
        .chain(&checkout.worktrees_without_transcripts)
        .chain(&checkout.worktrees_in_the_state_dir)
        .chain([&carried.top])
        .map(PathBuf::from)
        .collect();
    checkouts.sort();
    checkouts.dedup();
    let places = Places {
        checkouts,
        home: std::env::var_os("HOME").map(PathBuf::from),
    };
    let sessions = past::sessions(&kept_transcripts(&folders, since)?, &places);
    let checks = Checks::of(&asked.checkout)?;
    let mut parts = judged(&carried, &sessions, places.home.as_deref(), &checks);
    let ranked = sessions.len() >= FEWEST_TO_RANK;
    if ranked {
        parts.sort_by_key(|part| {
            let cost = part.words_times_sessions_without_need;
            (cost.is_none(), Reverse(cost), Reverse(part.words))
        });
    }
    Ok(InstructionsNeeded {
        top: carried.top,
        checkout,
        sessions: sessions.len(),
        ranked,
        parts,
        not_counted: carried.not_counted,
    })
}

struct CheckCommand {
    command: String,
    file: String,
    is_known_to_check: bool,
    is_written_down: bool,
}

struct Checks {
    commands: Vec<CheckCommand>,
    lints: Lints,
}

impl Checks {
    fn of(checkout: &Path) -> anyhow::Result<Checks> {
        let listed = repo_checks::list(checkout)?;
        Ok(Checks {
            commands: listed
                .checks
                .into_iter()
                .filter(|check| !check.script.is_only_in_a_guide())
                .map(|check| CheckCommand {
                    command: check.script.command,
                    file: check.script.file,
                    is_known_to_check: check.kind != Kind::CannotTell,
                    is_written_down: check.from.is_none_or(|from| from.by != SaidBy::Convention),
                })
                .collect(),
            lints: Lints::of(checkout)?,
        })
    }
}

fn judged(
    carried: &Carried,
    sessions: &[Session],
    home: Option<&Path>,
    checks: &Checks,
) -> Vec<PartNeeded> {
    let programs_run = sessions.iter().flat_map(|session| &session.ran);
    let declared = checks
        .commands
        .iter()
        .filter_map(|check| check.command.split_whitespace().next());
    let repository = Repository {
        top: Path::new(&carried.top),
        files: &carried.repository_files,
        home,
        programs_seen: programs_run
            .map(|ran| ran.program.as_str())
            .chain(declared)
            .collect(),
    };
    let check_commands: Vec<(NamedCommand, &CheckCommand)> = checks
        .commands
        .iter()
        .flat_map(|check| {
            let commands = repository.commands(&check.command);
            commands.into_iter().map(move |command| (command, check))
        })
        .collect();
    let count = |is_needed: &dyn Fn(&Session) -> bool| {
        sessions.iter().filter(|session| is_needed(session)).count()
    };
    carried
        .parts
        .iter()
        .map(|part| {
            let beside = Path::new(&part.path)
                .parent()
                .and_then(Path::to_str)
                .unwrap_or_default();
            let named = repository.named_in(&part.code_spans, beside);
            let need = match &part.opens {
                Some(opens) => Need::OpeningTheSkill {
                    sessions: count(&|session| opened(opens, session)),
                },
                None if named.is_empty() => Need::CannotTell,
                None => Need::WhatItNames {
                    sessions: count(&|session| named.is_used_in(session)),
                },
            };
            PartNeeded {
                path: part.path.clone(),
                line: part.line,
                apps: part.apps.clone(),
                begins: part.begins.clone(),
                words: part.words,
                words_times_sessions_without_need: need
                    .sessions()
                    .map(|needed| part.words * (sessions.len() - needed)),
                need,
                already_held: held(part, &named, &check_commands, &checks.lints),
                code_spans_not_recognised: named
                    .not_recognised
                    .into_iter()
                    .filter(|span| checks.lints.configured_in(span).is_none())
                    .collect(),
            }
        })
        .collect()
}

fn opened(opens: &Opens, session: &Session) -> bool {
    opens.names.iter().any(|name| session.skills.contains(name))
        || opens.paths.iter().any(|path| {
            let path = NamedPath::AtOrBelow(path.clone());
            session
                .touched
                .iter()
                .any(|touched: &Touched| path.holds(touched))
        })
}

fn held(
    part: &CarriedPart,
    named: &Named,
    checks: &[(NamedCommand, &CheckCommand)],
    lints: &Lints,
) -> Vec<Held> {
    let by_checks = checks
        .iter()
        .filter(|(check, about)| {
            named.commands.iter().any(|command| {
                let says_so = command.begins().iter().any(|word| says_it_checks(word));
                command.runs(check) && about.is_written_down && (about.is_known_to_check || says_so)
            })
        })
        .map(|(_, about)| (about.command.clone(), about.file.clone()));
    let by_lints = part.code_spans.iter().filter_map(|span| {
        let file = lints.configured_in(span)?;
        Some((span.clone(), file.to_owned()))
    });
    let held: BTreeSet<(String, String)> = by_checks.chain(by_lints).collect();
    held.into_iter()
        .map(|(name, file)| Held { name, file })
        .collect()
}

impl PartNeeded {
    fn row(&self, sessions: usize) -> [String; 5] {
        let needed = match &self.need {
            Need::CannotTell => String::from("cannot tell"),
            Need::WhatItNames { sessions: needed } | Need::OpeningTheSkill { sessions: needed } => {
                format!("{needed} of {sessions}")
            }
        };
        let held: Vec<String> = self
            .already_held
            .iter()
            .map(|held| format!("{} ({})", held.name, held.file))
            .collect();
        let skill = match self.need {
            Need::OpeningTheSkill { .. } => "description: ",
            Need::WhatItNames { .. } | Need::CannotTell => "",
        };
        [
            needed,
            self.words.to_string(),
            format!("{}:{}", self.path, self.line),
            if held.is_empty() {
                String::from("-")
            } else {
                held.join(", ")
            },
            format!("{skill}{}", one_line(&self.begins)),
        ]
    }
}

impl Render for InstructionsNeeded {
    fn human(&self) -> String {
        let mut sections = vec![self.checkout.human()];
        let order = if self.ranked {
            String::from("costliest first, by words times the sessions that did not need the part")
        } else {
            format!(
                "in the order of the files: fewer than {FEWEST_TO_RANK} sessions are too few to rank by"
            )
        };
        sections.push(format!(
            "Parts of the files every session started in {} reads, by how many of {} past sessions needed them, {order}:",
            self.top, self.sessions
        ));
        if self.parts.is_empty() {
            sections.push(String::from("no file is read by every session"));
        } else {
            let heads = ["NEEDED", "WORDS", "WHERE", "ALREADY HELD", "PART"].map(String::from);
            let rows = self.parts.iter().map(|part| part.row(self.sessions));
            sections.push(table(
                &std::iter::once(heads).chain(rows).collect::<Vec<_>>(),
            ));
        }
        let cannot_tell = || {
            let parts = self.parts.iter();
            parts.filter(|part| part.need == Need::CannotTell)
        };
        if cannot_tell().next().is_some() {
            sections.push(String::from(
                "cannot tell: no code span of the part was recognised as a path or a command, so past sessions do not show whether it was needed.",
            ));
        }
        let not_recognised: Vec<String> = cannot_tell()
            .filter(|part| !part.code_spans_not_recognised.is_empty())
            .map(|part| {
                let spans = part.code_spans_not_recognised.iter();
                let spans: Vec<String> =
                    spans.map(|span| format!("`{}`", one_line(span))).collect();
                format!("{}:{}: {}", part.path, part.line, spans.join(", "))
            })
            .collect();
        if !not_recognised.is_empty() {
            sections.push(format!(
                "Code spans of those parts that were not recognised. If one is a command, this report does not count who ran it:\n{}",
                not_recognised.join("\n")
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
