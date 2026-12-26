mod pieces;
mod refused;
mod shared_command;
mod table;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use lane::{FailedCheckStep, FixAsked};
use serde::{Deserialize, Serialize};
use wf::report::BASH_TOOL;

use self::pieces::{Cue, DraftedGuard};
use self::shared_command::SharedCommand;
use self::table::{Entry, Proposal, entry_for};
use crate::call_failures::{WorkedNext, may_show_what_worked_next};
use crate::calls::{Call, Calls, Session};
use crate::count::FrictionName;
use crate::detectors::requested;
use crate::draft::{Draft, Failure};
use crate::friction::{Kind, id_of, title_of};
use crate::offered::{OfferKind, counted};
use crate::offered_commands::{OFFERED_COMMAND_IN_SHELL, offered_and_used, words_of_those_run};
use crate::review_findings::review_findings;
use crate::sample::are_shown_in;
use crate::sent_back::sent_back;
use crate::shared_fixes::SharedFix;

pub use self::pieces::MARK;
pub use self::refused::Refused;
pub use self::table::Remedy;

const MOST_FILES_OF_A_GUIDE: usize = 5;
const MOST_COMMANDS_OF_A_GUIDE: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    name: String,
    drafted_as: String,
    situation: String,
    they_do: String,
    failure: Option<Failure>,
    examples: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PassedOver {
    remedy: Remedy,
    why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub piece: PathBuf,
    pub evidence: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    seen: Seen,
    proposed: Proposal,
    otherwise: Proposal,
    passed_over: Option<PassedOver>,
    refused: Option<Refused>,
    advice_words: usize,
    piece: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InSessions {
    pub words_in_every_session: usize,
    pub words_where_it_applies: usize,
}

struct OfUnits<'a> {
    kind: Kind,
    name: &'a str,
    drafted_as: String,
    units: usize,
    times: String,
    they_do: &'a str,
    fails_when: String,
    title: Option<&'a str>,
    period: String,
}

fn written_with(name: &str, between: char) -> String {
    name.chars()
        .map(|letter| {
            if letter.is_ascii_alphanumeric() {
                letter.to_ascii_lowercase()
            } else {
                between
            }
        })
        .collect()
}

pub fn names_of_the_draft(name: &str) -> [String; 2] {
    [written_with(name, '_'), written_with(name, '-')]
}

impl Seen {
    fn name_in_rust(&self) -> String {
        written_with(&self.drafted_as, '_')
    }

    fn name_of_a_file(&self) -> String {
        written_with(&self.drafted_as, '-')
    }
}

impl Fix {
    pub fn of_calls(
        calls: &Calls,
        friction: &FrictionName,
        min_sessions: usize,
    ) -> anyhow::Result<Fix> {
        let name = friction.as_str();
        let draft = Draft::of(calls, friction, min_sessions)?;
        let found = friction.findings(calls);
        let (shape, behind) = friction
            .shape_in(&found)
            .with_context(|| format!("no session has the friction {name}"))?;
        let entry = entry_of(found.kind, name)?;
        let seen = Seen {
            name: name.to_owned(),
            drafted_as: name.to_owned(),
            situation: draft.situation(),
            they_do: friction.sessions_do().to_owned(),
            failure: draft
                .failure()
                .map(|failure| failure.with_only_a_public_way_round(calls, name, behind)),
            examples: draft.examples().to_vec(),
        };
        if entry.first.remedy == Remedy::Guard {
            return Fix::guard_or_the_next(calls, entry, seen, behind);
        }
        let piece = match entry.first.remedy {
            Remedy::Guide => {
                let cue = match found.kind {
                    Kind::Read => cue_of_files(&found.by_shape, shape, behind),
                    _ if name == name_of_offered_in_shell() => {
                        cue_of_commands(words_of_those_run(calls, behind))
                    }
                    _ => Cue::Unknown,
                };
                pieces::guide(&seen, &cue)
            }
            Remedy::Job => pieces::job(&seen, public_shape(shape, &seen.examples).as_deref()),
            Remedy::Check => pieces::check(&seen, &what_was_asked_for(calls, name, behind)),
            Remedy::Guard | Remedy::Tool => pieces::tool(&seen),
        };
        Ok(Fix::first(entry, seen, piece))
    }

    fn first(entry: &Entry, seen: Seen, piece: String) -> Fix {
        Fix {
            seen,
            proposed: entry.first,
            otherwise: entry.otherwise,
            passed_over: None,
            refused: None,
            advice_words: 0,
            piece,
        }
    }

    fn guard_or_the_next(
        calls: &Calls,
        entry: &Entry,
        seen: Seen,
        behind: &[&Call],
    ) -> anyhow::Result<Fix> {
        let in_shell: Vec<&Call> = behind
            .iter()
            .copied()
            .filter(|call| call.logged.tool == BASH_TOOL)
            .collect();
        let command = SharedCommand::of_failed(&in_shell, &seen.examples);
        let next = seen
            .failure
            .as_ref()
            .and_then(|failure| Some((failure.message().to_owned(), failure.worked_next.clone()?)));
        let cue = cue_of_commands(command.iter().filter_map(SharedCommand::first_words));
        let mut refused = None;
        let why_not = match (command, next) {
            (None, _) => String::from("the calls that failed run no shell command in common"),
            (_, None) => String::from(
                "no one call worked next in most sessions, so it could name no way round",
            ),
            (Some(command), Some((says, next))) => {
                let drafted = DraftedGuard::new(&seen, command, &says, &next);
                let counted = Refused::by(&drafted.guard(), calls, behind)?;
                let stops_the_failure = counted.refuses_the_failure_in_most_sessions();
                if stops_the_failure && !counted.one_worked_in_most_sessions() {
                    let piece = drafted.in_rust();
                    return Ok(Fix {
                        refused: Some(counted),
                        advice_words: drafted.advice_words(),
                        ..Fix::first(entry, seen, piece)
                    });
                }
                refused = Some(counted);
                String::from(if stops_the_failure {
                    "a call it would have refused had worked in most sessions"
                } else {
                    "it would not have refused the calls that failed in most of their sessions"
                })
            }
        };
        let piece = pieces::guide(&seen, &cue);
        Ok(Fix {
            seen,
            proposed: entry.otherwise,
            otherwise: entry.first,
            passed_over: Some(PassedOver {
                remedy: entry.first.remedy,
                why: why_not,
            }),
            refused,
            advice_words: 0,
            piece,
        })
    }

    pub fn of_review_finding(
        asked: &[FixAsked],
        name: &str,
        min_units: usize,
    ) -> anyhow::Result<Fix> {
        let found = review_findings(asked, None)?;
        let found = found
            .named(name)
            .with_context(|| unknown(name, "sent-back"))?;
        Fix::of_units(
            &OfUnits {
                kind: found.kind,
                name,
                drafted_as: name.to_owned(),
                units: found.units,
                times: counted(found.findings, "finding"),
                they_do: "get the same finding from a reviewer",
                fails_when: format!("a reviewer would find: {}", found.title),
                title: Some(&found.title),
                period: period_of(asked.iter().map(|review| review.ended_at)),
            },
            min_units,
        )
    }

    pub fn of_gate_failure(
        failed: &[FailedCheckStep],
        name: &str,
        min_units: usize,
    ) -> anyhow::Result<Fix> {
        let found = sent_back(failed, None)?;
        let found = found
            .named(name)
            .with_context(|| unknown(name, "sent-back"))?;
        let entry = entry_of(found.kind, name)?;
        let seen = Seen::of_units(
            &OfUnits {
                kind: found.kind,
                name,
                drafted_as: name.to_owned(),
                units: found.units,
                times: counted(found.failures, "failed check step"),
                they_do: "fail the same check in the same way",
                fails_when: found.title.clone(),
                title: Some(&found.title),
                period: period_of(failed.iter().map(|step| step.ended_at)),
            },
            min_units,
        )?;
        let piece = pieces::guide(&seen, &Cue::FailedCheck(found.check.clone()));
        Ok(Fix::first(entry, seen, piece))
    }

    pub fn of_empty_input(calls: &Calls, name: &str, min_units: usize) -> anyhow::Result<Fix> {
        let found = calls
            .empty_inputs
            .iter()
            .find(|input| input.name == name)
            .with_context(|| unknown(name, "list"))?;
        Fix::of_units(
            &OfUnits {
                kind: found.kind,
                name,
                drafted_as: id_of(found.kind, name, &found.title),
                units: found.units.iter().filter(|unit| unit.empty > 0).count(),
                times: format!(
                    "{} of {}",
                    found.empty,
                    counted(found.gathers_examined, "gather")
                ),
                they_do: "start with the same input empty",
                fails_when: format!("the input {} is empty", found.title),
                title: None,
                period: period_of_the_log(calls),
            },
            min_units,
        )
    }

    pub fn of_check_reruns(calls: &Calls, min_units: usize) -> anyhow::Result<Fix> {
        let found = &calls.check_reruns;
        let units: BTreeSet<i64> = found.reruns.iter().map(|rerun| rerun.unit).collect();
        Fix::of_units(
            &OfUnits {
                kind: Kind::Detour,
                name: &found.name,
                drafted_as: found.name.clone(),
                units: units.len(),
                times: format!(
                    "{} of {}",
                    found.reruns.len(),
                    counted(found.runs_judged, "run of a check")
                ),
                they_do: "run a check again on files that did not change",
                fails_when: String::from("a check runs again on files that did not change"),
                title: None,
                period: period_of_the_log(calls),
            },
            min_units,
        )
    }

    pub fn of_shared_fix(
        found: &SharedFix,
        now: Timestamp,
        min_units: usize,
    ) -> anyhow::Result<Fix> {
        Fix::of_units(
            &OfUnits {
                kind: found.kind,
                name: &found.name,
                drafted_as: found.name.clone(),
                units: found.units.len(),
                times: counted(found.lines.len(), "added line"),
                they_do: "add the same lines to the same file",
                fails_when: format!(
                    "{} lacks the lines that friction shared shows for {}",
                    found.path, found.name
                ),
                title: Some(&found.path),
                period: format!("They were in flight at {now}."),
            },
            min_units,
        )
    }

    fn of_units(of: &OfUnits<'_>, min_units: usize) -> anyhow::Result<Fix> {
        let entry = entry_of(of.kind, of.name)?;
        let seen = Seen::of_units(of, min_units)?;
        let piece = match entry.first.remedy {
            Remedy::Check => pieces::check(
                &seen,
                &format!(
                    "a program, and each of its arguments, that fails when {}",
                    of.fails_when
                ),
            ),
            Remedy::Guide => pieces::guide(&seen, &Cue::Unknown),
            Remedy::Tool | Remedy::Guard => pieces::tool(&seen),
            Remedy::Job => pieces::job(&seen, None),
        };
        Ok(Fix::first(entry, seen, piece))
    }

    pub fn name(&self) -> &str {
        &self.seen.name
    }

    pub fn remedy(&self) -> Remedy {
        self.proposed.remedy
    }

    pub fn otherwise(&self) -> Remedy {
        self.otherwise.remedy
    }

    pub fn refused(&self) -> Option<Refused> {
        self.refused
    }

    pub fn they_do(&self) -> &str {
        &self.seen.they_do
    }

    pub fn in_sessions(&self) -> InSessions {
        let words = |text: &str| text.split_whitespace().count();
        let (words_in_every_session, words_where_it_applies) = match self.remedy() {
            Remedy::Check | Remedy::Job => (words(&self.seen.name_in_rust()), 0),
            Remedy::Tool => (words(&pieces::description_of_a_tool(&self.seen)), 0),
            Remedy::Guide => (0, words(pieces::body_of_a_guide(&self.piece))),
            Remedy::Guard => (0, self.advice_words),
        };
        InSessions {
            words_in_every_session,
            words_where_it_applies,
        }
    }

    pub fn piece(&self) -> &str {
        &self.piece
    }

    pub fn why(&self) -> String {
        self.passed_over.as_ref().map_or_else(
            || self.proposed.why.to_owned(),
            |passed| {
                format!(
                    "A {} is not proposed: {}. {}",
                    passed.remedy, passed.why, self.proposed.why
                )
            },
        )
    }

    fn file_of_the_piece(&self) -> String {
        match self.remedy() {
            Remedy::Check | Remedy::Guard | Remedy::Tool => {
                format!("{}.rs", self.seen.name_in_rust())
            }
            Remedy::Guide | Remedy::Job => format!("{}.md", self.seen.name_of_a_file()),
        }
    }

    pub fn evidence(&self) -> String {
        let mut paragraphs = vec![
            format!("# A {} for {}", self.remedy(), self.seen.name),
            format!(
                "The draft is in `{}`. {}",
                self.file_of_the_piece(),
                self.why()
            ),
        ];
        if self.passed_over.is_none() {
            paragraphs.push(format!(
                "Otherwise it would be a {}. {}",
                self.otherwise(),
                self.otherwise.why
            ));
        }
        paragraphs.push(self.seen.situation.clone());
        if let Some(refused) = &self.refused {
            paragraphs.push(format!(
                "**The guard and past calls**\n\n{}",
                refused.in_words()
            ));
        }
        if let Some(failure) = &self.seen.failure {
            paragraphs.push(format!(
                "What it says, with paths, numbers, ids, times and quoted text taken out:\n\n```text\n{}\n```",
                failure.says
            ));
        }
        if !self.seen.examples.is_empty() {
            paragraphs.push(format!(
                "Example calls, with only what may be made public:\n\n```text\n{}\n```",
                self.seen.examples.join("\n")
            ));
        }
        format!("{}\n", paragraphs.join("\n\n"))
    }

    pub fn write_to(&self, folder: &Path) -> anyhow::Result<Written> {
        if !folder.is_dir() {
            std::fs::create_dir(folder).with_context(|| {
                format!(
                    "cannot make the directory {}: give --to a directory, or a new one inside a directory that exists",
                    folder.display()
                )
            })?;
        }
        let written = Written {
            piece: folder.join(self.file_of_the_piece()),
            evidence: folder.join(format!("{}-evidence.md", self.seen.name_of_a_file())),
        };
        let files = [
            (&written.piece, self.piece.as_str()),
            (&written.evidence, &self.evidence()),
        ];
        for (file, _) in files {
            if file.symlink_metadata().is_ok() {
                bail!(
                    "{} is already there and is left as it is: move it away, or give --to another directory",
                    file.display()
                );
            }
        }
        for (file, text) in files {
            File::create_new(file)
                .and_then(|mut new| new.write_all(text.as_bytes()))
                .with_context(|| format!("cannot write {}", file.display()))?;
        }
        Ok(written)
    }
}

impl Seen {
    fn of_units(of: &OfUnits<'_>, min_units: usize) -> anyhow::Result<Seen> {
        ensure!(
            of.units >= min_units,
            "{} was seen in {}, below the minimum of {min_units}: wait until it recurs, or give a lower --min-sessions",
            of.name,
            counted(of.units, "unit")
        );
        let title = of
            .title
            .map(|title| format!(" What recurs: {title}."))
            .unwrap_or_default();
        Ok(Seen {
            name: of.name.to_owned(),
            drafted_as: of.drafted_as.clone(),
            situation: format!(
                "{} {}: {}.{title} {}",
                counted(of.units, "unit"),
                of.they_do,
                of.times,
                of.period
            ),
            they_do: of.they_do.to_owned(),
            failure: None,
            examples: Vec::new(),
        })
    }
}

impl Failure {
    fn message(&self) -> &str {
        self.says
            .split_once(": ")
            .map_or(self.says.as_str(), |(_, message)| message)
    }

    fn with_only_a_public_way_round(&self, calls: &Calls, name: &str, behind: &[&Call]) -> Failure {
        let shown = |next: &WorkedNext| {
            if may_show_what_worked_next(calls, behind, next) {
                next.call.clone()
            } else {
                pieces::for_a_person(&format!(
                    "the call, which friction show {name} gives and which holds a word that may be private"
                ))
            }
        };
        Failure {
            says: self.says.clone(),
            worked_next: self.worked_next.as_ref().map(|next| WorkedNext {
                call: shown(next),
                sessions: next.sessions,
            }),
        }
    }
}

fn what_was_asked_for(calls: &Calls, name: &str, behind: &[&Call]) -> String {
    let offered: BTreeSet<(OfferKind, String)> = behind
        .iter()
        .filter_map(|call| Some((calls.offers.get(&call.session)?, call)))
        .flat_map(|(offered, call)| offered_and_used(calls, offered, call))
        .collect();
    let has_a_target = behind
        .iter()
        .filter_map(|call| requested(call))
        .any(|asked| asked.target.is_some());
    let asked_for = match offered.first() {
        Some((kind, asked)) if has_a_target => format!(
            "the {} {asked} runs on the target that friction show {name} gives",
            kind.as_str()
        ),
        Some((kind, asked)) => format!("the {} {asked} runs", kind.as_str()),
        None => format!(
            "the check or job runs that friction show {name} names, since its name may be private"
        ),
    };
    format!("the program, and each of its arguments, that {asked_for}")
}

fn entry_of(kind: Kind, name: &str) -> anyhow::Result<&'static Entry> {
    entry_for(kind, name).with_context(|| {
        format!(
            "no kind of fix is known for {name}: add it to TABLE in crates/mining/src/fix/table.rs"
        )
    })
}

fn unknown(name: &str, subcommand: &str) -> String {
    format!("no friction is named {name}: friction {subcommand} shows the names")
}

fn name_of_offered_in_shell() -> String {
    crate::friction::name_of(Kind::Detour, OFFERED_COMMAND_IN_SHELL)
}

fn period_of(ended: impl Iterator<Item = Timestamp> + Clone) -> String {
    match ended.clone().min().zip(ended.max()) {
        Some((first, last)) => format!("The period is {first}..{last}."),
        None => String::from("The period is not known."),
    }
}

fn period_of_the_log(calls: &Calls) -> String {
    crate::measured::whole_seconds_around(calls).map_or_else(
        |_| String::from("The log holds no session that tells the period."),
        |period| format!("The period is {period}, by when a session ended."),
    )
}

fn cue_of_commands(commands: impl IntoIterator<Item = String>) -> Cue {
    let commands: BTreeSet<String> = commands.into_iter().collect();
    if commands.is_empty() {
        return Cue::Unknown;
    }
    Cue::Commands(
        commands
            .into_iter()
            .take(MOST_COMMANDS_OF_A_GUIDE)
            .collect(),
    )
}

fn cue_of_files(read: &BTreeMap<String, Vec<&Call>>, file: &str, behind: &[&Call]) -> Cue {
    let sessions: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
    let mut beside: Vec<(usize, &String)> = read
        .iter()
        .filter(|(other, _)| *other != file && is_in_the_work_tree(other))
        .filter_map(|(other, calls)| {
            let too: BTreeSet<Session> = calls.iter().map(|call| call.session).collect();
            let both = too.intersection(&sessions).count();
            (2 * both > sessions.len()).then_some((both, other))
        })
        .collect();
    beside.sort_by(|(one, first), (other, second)| other.cmp(one).then(first.cmp(second)));
    let files: Vec<String> = Some(file)
        .filter(|file| is_in_the_work_tree(file))
        .map(String::from)
        .into_iter()
        .chain(beside.into_iter().map(|(_, other)| other.clone()))
        .take(MOST_FILES_OF_A_GUIDE)
        .collect();
    if files.is_empty() {
        return Cue::Unknown;
    }
    Cue::Reads(files)
}

fn is_in_the_work_tree(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['~', '$'])
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn public_shape(shape: &str, examples: &[String]) -> Option<String> {
    are_shown_in(shape, examples).then(|| title_of(Kind::Command, shape.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{is_in_the_work_tree, public_shape};

    #[test]
    fn a_command_with_a_word_no_public_example_shows_is_not_named() {
        let examples = [String::from("Bash cd src; cargo test -p <v>")];
        assert_eq!(
            public_shape("cargo test -p <arg>", &examples).as_deref(),
            Some("cargo test -p <arg>")
        );
        assert_eq!(public_shape("cargo quillon", &examples), None);
    }

    #[test]
    fn only_a_file_inside_the_work_tree_is_a_cue() {
        assert!(is_in_the_work_tree("src/a.rs"));
        for path in ["", ".", "/home/a.md", "../a.md", "~/a.md", "$HOME/a.md"] {
            assert!(!is_in_the_work_tree(path), "{path}");
        }
    }
}
