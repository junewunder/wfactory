use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use wf::report::shell::Pipeline;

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
    words: &'a [String],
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
            words: &command.command,
        })
    })
}

pub(crate) fn detours(calls: &Calls, call: &Call) -> Vec<String> {
    let ran_one = calls
        .offers
        .get(&call.session)
        .is_some_and(|offered| !run_in_shell(offered, call).is_empty());
    ran_one
        .then(|| String::from(OFFERED_COMMAND_IN_SHELL))
        .into_iter()
        .collect()
}

pub(crate) fn offered_and_used(offered: &Offered, call: &Call) -> Vec<(OfferKind, String)> {
    run_in_shell(offered, call)
        .into_iter()
        .chain(asked_for(offered, call))
        .map(|named| {
            let kind = if named.asked_with == lane::RUN_CHECK_TOOL {
                OfferKind::Check
            } else {
                OfferKind::Job
            };
            (kind, named.name.to_owned())
        })
        .collect()
}

fn asked_for<'a>(offered: &'a Offered, call: &Call) -> Option<OfferedName<'a>> {
    let asked = requested(call)?;
    commands_of(offered)
        .map(|command| command.named)
        .find(|named| (named.asked_with, named.name) == (asked.tool, asked.name.as_str()))
}

fn run_in_shell<'a>(offered: &'a Offered, call: &Call) -> BTreeSet<OfferedName<'a>> {
    let mut found = BTreeSet::new();
    add_run_by(&call.pipelines_besides_submit, offered, &mut found);
    found
}

fn add_run_by<'a>(
    pipelines: &[Pipeline],
    offered: &'a Offered,
    found: &mut BTreeSet<OfferedName<'a>>,
) {
    for command in pipelines.iter().flat_map(|pipeline| &pipeline.commands) {
        found.extend(most_specific(
            offered,
            &command.program_and_arguments_after_keywords_and_assignments(),
        ));
        add_run_by(&command.substitutions(), offered, found);
    }
}

fn most_specific<'a>(offered: &'a Offered, typed: &[&str]) -> Vec<OfferedName<'a>> {
    let begun_with: Vec<OfferedCommand<'a>> = commands_of(offered)
        .filter(|command| {
            !command.words.is_empty()
                && typed.len() >= command.words.len()
                && typed
                    .iter()
                    .zip(command.words)
                    .all(|(typed, word)| typed == word)
        })
        .collect();
    let longest = begun_with.iter().map(|command| command.words.len()).max();
    begun_with
        .into_iter()
        .filter(|command| Some(command.words.len()) == longest)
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
            for named in run_in_shell(offered, call) {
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
