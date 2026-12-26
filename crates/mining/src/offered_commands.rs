use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use wf::report::shell::{placed, words_that_run};

use crate::calls::{Call, Calls, Session};
use crate::detectors::requested;
use crate::offered::OfferKind;
use crate::offers::Offered;

pub const OFFERED_COMMAND_IN_SHELL: &str = "offered-command-in-shell";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfferedCommandUse {
    pub name: String,
    pub asked_with: &'static str,
    pub sessions_offered: usize,
    pub sessions_in_shell: usize,
    pub shell_calls: usize,
    pub sessions_asked: usize,
    pub sessions_both: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct OfferedName<'a> {
    name: &'a str,
    asked_with: &'static str,
}

struct OfferedCommand<'a> {
    named: OfferedName<'a>,
    words: Vec<String>,
}

impl OfferedCommand<'_> {
    fn begins(&self, typed: &[String]) -> bool {
        !self.words.is_empty()
            && self.words.len() <= typed.len()
            && self
                .words
                .iter()
                .zip(typed)
                .all(|(word, typed)| lane::is_the_word_with_its_places_filled(word, typed))
    }
}

#[derive(Default)]
struct Use {
    offered: BTreeSet<Session>,
    in_shell: BTreeSet<Session>,
    shell_calls: usize,
    asked: BTreeSet<Session>,
}

fn commands_of(offered: &Offered) -> impl Iterator<Item = OfferedCommand<'_>> {
    [
        (lane::RUN_CHECK_TOOL, &offered.checks),
        (lane::START_JOB_TOOL, &offered.jobs),
    ]
    .into_iter()
    .flat_map(|(asked_with, commands)| {
        commands.iter().map(move |command| OfferedCommand {
            named: OfferedName {
                name: &command.name,
                asked_with,
            },
            words: words_with_their_places(&command.command),
        })
    })
}

fn words_with_their_places(command: &[String]) -> Vec<String> {
    let words = words_that_run(command);
    if lane::has_a_place(command) && !lane::has_a_place(&words) {
        return command.to_vec();
    }
    words
}

pub(crate) fn detours(calls: &Calls, call: &Call) -> Vec<String> {
    let ran_one = calls
        .offers
        .get(&call.session)
        .is_some_and(|offered| !run_in_shell(calls, offered, call).is_empty());
    ran_one
        .then(|| String::from(OFFERED_COMMAND_IN_SHELL))
        .into_iter()
        .collect()
}

impl Calls {
    pub fn offered_ones_used_by(&self, offered: &Offered, call: &Call) -> Vec<(OfferKind, String)> {
        offered_and_used(self, offered, call)
    }
}

pub(crate) fn offered_and_used(
    calls: &Calls,
    offered: &Offered,
    call: &Call,
) -> Vec<(OfferKind, String)> {
    run_in_shell(calls, offered, call)
        .into_iter()
        .chain(asked_for(offered, call))
        .map(OfferedName::with_its_kind)
        .collect()
}

pub(crate) fn run_by_hand(
    calls: &Calls,
    offered: &Offered,
    call: &Call,
) -> Vec<(OfferKind, String)> {
    run_in_shell(calls, offered, call)
        .into_iter()
        .map(OfferedName::with_its_kind)
        .collect()
}

impl OfferedName<'_> {
    fn with_its_kind(self) -> (OfferKind, String) {
        let kind = if self.asked_with == lane::RUN_CHECK_TOOL {
            OfferKind::Check
        } else {
            OfferKind::Job
        };
        (kind, self.name.to_owned())
    }
}

pub(crate) fn words_of_those_run(calls: &Calls, behind: &[&Call]) -> BTreeSet<String> {
    behind
        .iter()
        .filter_map(|call| Some((calls.offers.get(&call.session)?, call)))
        .flat_map(|(offered, call)| {
            let ran = run_in_shell(calls, offered, call);
            commands_of(offered)
                .filter(move |command| ran.contains(&command.named))
                .map(|command| command.words.join(" "))
        })
        .collect()
}

fn asked_for<'a>(offered: &'a Offered, call: &Call) -> Option<OfferedName<'a>> {
    let asked = requested(call)?;
    commands_of(offered)
        .map(|command| command.named)
        .find(|named| (named.asked_with, named.name) == (asked.tool, asked.name.as_str()))
}

fn run_in_shell<'a>(calls: &Calls, offered: &'a Offered, call: &Call) -> BTreeSet<OfferedName<'a>> {
    let anywhere = Path::new("");
    let starts_in = calls.directory(call).unwrap_or(anywhere);
    let work_tree = calls
        .workspaces
        .get(&call.session.key)
        .map_or(starts_in, |workspace| workspace.as_path());
    placed(
        &call.pipelines_besides_submit,
        starts_in,
        calls.variables_given_to_the_shell(),
    )
    .iter()
    .filter(|command| command.runs_within(work_tree))
    .flat_map(|command| most_specific(offered, &command.words))
    .collect()
}

fn most_specific<'a>(offered: &'a Offered, typed: &[String]) -> Vec<OfferedName<'a>> {
    let begun_with: Vec<OfferedCommand<'a>> = commands_of(offered)
        .filter(|command| command.begins(typed))
        .collect();
    let how_specific = |command: &OfferedCommand<'_>| {
        let words = command.words.iter().zip(typed);
        let as_typed = words.filter(|(word, typed)| word == typed).count();
        (command.words.len(), as_typed)
    };
    let most = begun_with.iter().map(how_specific).max();
    begun_with
        .into_iter()
        .filter(|command| Some(how_specific(command)) == most)
        .map(|command| command.named)
        .collect()
}

pub(crate) fn uses(calls: &Calls, judges: impl Fn(Session) -> bool) -> Vec<OfferedCommandUse> {
    let mut uses: BTreeMap<OfferedName<'_>, Use> = BTreeMap::new();
    for session in calls
        .sessions
        .iter()
        .filter(|logged| judges(logged.session))
    {
        let Some(offered) = calls.offers.get(&session.session) else {
            continue;
        };
        for command in commands_of(offered) {
            uses.entry(command.named)
                .or_default()
                .offered
                .insert(session.session);
        }
        for call in &session.calls {
            for named in run_in_shell(calls, offered, call) {
                let used = uses.entry(named).or_default();
                used.in_shell.insert(session.session);
                used.shell_calls += 1;
            }
            if let Some(named) = asked_for(offered, call) {
                uses.entry(named).or_default().asked.insert(session.session);
            }
        }
    }
    let mut uses: Vec<OfferedCommandUse> = uses
        .into_iter()
        .map(|(named, used)| OfferedCommandUse {
            name: named.name.to_owned(),
            asked_with: named.asked_with,
            sessions_offered: used.offered.len(),
            sessions_in_shell: used.in_shell.len(),
            shell_calls: used.shell_calls,
            sessions_asked: used.asked.len(),
            sessions_both: used.in_shell.intersection(&used.asked).count(),
        })
        .collect();
    uses.sort_by_key(|used| std::cmp::Reverse((used.sessions_in_shell, used.shell_calls)));
    uses
}

pub(crate) fn in_words(uses: &[OfferedCommandUse]) -> Option<String> {
    if uses.is_empty() {
        return None;
    }
    let mut rows = vec![
        [
            "IN SHELL",
            "SHELL CALLS",
            "ASKED FOR",
            "BOTH",
            "ASKED WITH",
            "OFFERED",
        ]
        .map(String::from),
    ];
    rows.extend(uses.iter().map(|used| {
        [
            format!("{} of {}", used.sessions_in_shell, used.sessions_offered),
            used.shell_calls.to_string(),
            format!("{} of {}", used.sessions_asked, used.sessions_offered),
            used.sessions_both.to_string(),
            used.asked_with.to_owned(),
            used.name.clone(),
        ]
    }));
    Some(format!(
        "offered checks and jobs, by the sessions offered each and judged for detour:{OFFERED_COMMAND_IN_SHELL}:\n{}",
        wf::table(&rows)
    ))
}
