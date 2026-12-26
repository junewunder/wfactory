use serde::Serialize;
use strum::{Display, IntoStaticStr};

use crate::check_reruns::CHECK_RERUN_UNCHANGED;
use crate::detectors::ASSIGNMENT_REREAD;
use crate::friction::Kind;
use crate::offered_commands::OFFERED_COMMAND_IN_SHELL;
use crate::state_lookups::STATE_LOOKUP;
use crate::{jobs_directory, sleep_poll};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Display, IntoStaticStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Remedy {
    Check,
    Guard,
    Guide,
    Job,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proposal {
    pub remedy: Remedy,
    pub why: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub kind: Kind,
    pub detour: Option<&'static str>,
    pub first: Proposal,
    pub otherwise: Proposal,
}

const fn check(why: &'static str) -> Proposal {
    Proposal {
        remedy: Remedy::Check,
        why,
    }
}

const fn guard(why: &'static str) -> Proposal {
    Proposal {
        remedy: Remedy::Guard,
        why,
    }
}

const fn guide(why: &'static str) -> Proposal {
    Proposal {
        remedy: Remedy::Guide,
        why,
    }
}

const fn job(why: &'static str) -> Proposal {
    Proposal {
        remedy: Remedy::Job,
        why,
    }
}

const fn tool(why: &'static str) -> Proposal {
    Proposal {
        remedy: Remedy::Tool,
        why,
    }
}

const fn of(kind: Kind, first: Proposal, otherwise: Proposal) -> Entry {
    Entry {
        kind,
        detour: None,
        first,
        otherwise,
    }
}

const fn of_detour(detour: &'static str, first: Proposal, otherwise: Proposal) -> Entry {
    Entry {
        kind: Kind::Detour,
        detour: Some(detour),
        first,
        otherwise,
    }
}

pub const TABLE: &[Entry] = &[
    of(
        Kind::Command,
        job(
            "A command that many sessions type is a job: it gets a name, waits for room and keeps its output.",
        ),
        tool("If sessions run it to look something up, a tool gives them the answer alone."),
    ),
    of(
        Kind::InlineScript,
        tool(
            "A script that session after session writes again is a tool: it is written and tested once.",
        ),
        job("If the script runs for long, it is a job."),
    ),
    of(
        Kind::Read,
        guide(
            "Files always read together are a guide: it says once what sessions look for in them.",
        ),
        tool("If sessions look for one value in them, a tool can answer with it."),
    ),
    of(
        Kind::Request,
        check(
            "What many sessions ask to have run is a check: the factory runs it by itself before the work is handed over.",
        ),
        guide("If only some work needs it, a guide says which."),
    ),
    of_detour(
        ASSIGNMENT_REREAD,
        tool(
            "A lookup made before the first edit is a tool: one call gives what sessions go back for.",
        ),
        guide("If the assignment already holds it, a guide says where."),
    ),
    of_detour(
        STATE_LOOKUP,
        tool(
            "State that every session looks up before its first edit is a tool: one call gives all of it.",
        ),
        guide("If a tool gives it already, a guide names that tool."),
    ),
    of_detour(
        jobs_directory::DETOUR,
        tool(
            "Searching for the output of one job is a lookup, and so a tool that answers by the job's id.",
        ),
        guide("If a tool answers it already, a guide names that tool."),
    ),
    of_detour(
        sleep_poll::DETOUR,
        tool("Waiting for one thing by hand is a tool that waits for it and says how it ended."),
        guard("If such a tool is offered already, a guard sends sessions to it."),
    ),
    of_detour(
        OFFERED_COMMAND_IN_SHELL,
        guide(
            "The check or job is there and sessions type its command, so a guide names it as they do.",
        ),
        guard(
            "If the guide is given and changes nothing, a guard refuses the command in the shell.",
        ),
    ),
    of_detour(
        CHECK_RERUN_UNCHANGED,
        guide(
            "The check answers the same on the same files, so a guide says when to run it again.",
        ),
        tool(
            "If sessions run it again to read its output, a tool shows the output of the last run.",
        ),
    ),
    of(
        Kind::CallFailure,
        guard(
            "A failure with one known way round is a guard: it refuses the call and names the way round.",
        ),
        guide("A guide tells a session what to do about the failure and refuses nothing."),
    ),
    of(
        Kind::EmptyInput,
        check(
            "An input that comes back empty is a check: it fails before a session starts without the input.",
        ),
        tool("If the input is often empty with good reason, a tool lets a session ask for it."),
    ),
    of(
        Kind::SharedFix,
        check(
            "A fix that several units make is a check: it fails on the default branch until the fix is there.",
        ),
        guide("If each unit needs the lines for itself, a guide gives them."),
    ),
    of(
        Kind::GateFailure,
        guide("The gate already finds it, so a guide given at the failure says how to mend it."),
        check("If the gate finds it late, a quick check finds it before the work is handed over."),
    ),
    of(
        Kind::ReviewFinding,
        check(
            "A correction that is made again and again is a check: it finds the mistake without a reviewer.",
        ),
        guide("If no program can tell, a guide says it before the edit."),
    ),
];

pub fn entry_for(kind: Kind, name: &str) -> Option<&'static Entry> {
    TABLE.iter().find(|entry| {
        entry.kind == kind
            && entry
                .detour
                .is_none_or(|detour| name.split_once(':').is_some_and(|(_, rest)| rest == detour))
    })
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::{CHECK_RERUN_UNCHANGED, TABLE};
    use crate::detectors::DETECTORS;
    use crate::friction::Kind;

    #[test]
    fn every_kind_of_pattern_and_every_detour_has_one_entry_with_two_different_kinds_of_fix() {
        for kind in Kind::iter().filter(|kind| *kind != Kind::Detour) {
            let entries = TABLE.iter().filter(|entry| entry.kind == kind);
            assert_eq!(entries.count(), 1, "{kind:?}");
        }
        let detours = DETECTORS.iter().flat_map(|detector| detector.detours);
        for detour in detours.chain([&CHECK_RERUN_UNCHANGED]) {
            let entries = TABLE.iter().filter(|entry| entry.detour == Some(*detour));
            assert_eq!(entries.count(), 1, "{detour}");
        }
        for entry in TABLE {
            assert_ne!(entry.first.remedy, entry.otherwise.remedy, "{entry:?}");
        }
    }
}
