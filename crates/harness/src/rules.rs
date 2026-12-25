use std::sync::LazyLock;

use serde::{Serialize, Serializer};

const SHELL_HOOK: &str = "crates/harness/src/offered.rs";
const MERGE_GUARD: &str = "crates/harness/src/guarded/merging.rs";

#[derive(Debug, PartialEq, Eq)]
pub struct Rule {
    pub id: &'static str,
    pub sentence: &'static str,
    pub held_by: HeldBy,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeldBy {
    Check {
        file: &'static str,
        message: &'static str,
    },
    WfWords {
        file: &'static str,
        phrase: &'static str,
    },
    PartlyByCheck {
        file: &'static str,
        message: &'static str,
        not_the_rest: &'static str,
    },
    Nothing {
        why: &'static str,
    },
}

pub const LIST: &[Rule] = &[
    Rule {
        id: "read-agents-md",
        sentence: "Read AGENTS.md before editing.",
        held_by: HeldBy::Nothing {
            why: "No check exists. A tool call can show that the file was opened, never that the session took it in, and the gate sees only the tree the session leaves.",
        },
    },
    Rule {
        id: "machine-first",
        sentence: "For a new stateful component, generate the diagram with cargo xtask machines and commit the Machine and diagram on their own before the implementation.",
        held_by: HeldBy::Check {
            file: "xtask/src/machine_first.rs",
            message: "a state machine and its diagram come before the code that uses them, in a commit that touches only crates/machines/ and machines/",
        },
    },
    Rule {
        id: "test-file-as-a-job",
        sentence: "To run one test file, call start_job with test and a target such as -p lane --test check_runs.",
        held_by: HeldBy::Check {
            file: SHELL_HOOK,
            message: "Nothing of this call has run: a heavy command in it cannot wait for memory in the shell.",
        },
    },
    Rule {
        id: "build-and-clippy-as-jobs",
        sentence: "For a build or Clippy of the workspace, call it with build or clippy.",
        held_by: HeldBy::Check {
            file: SHELL_HOOK,
            message: "Nothing of this call has run: a heavy command in it cannot wait for memory in the shell.",
        },
    },
    Rule {
        id: "job-by-id",
        sentence: "Pass the returned id to job.",
        held_by: HeldBy::WfWords {
            file: "crates/wf/src/mcp/start_job.rs",
            phrase: "The job's id, as start_job answered",
        },
    },
    Rule {
        id: "wf-waits-for-room",
        sentence: "Let wf wait for room.",
        held_by: HeldBy::WfWords {
            file: "crates/lane/src/session_jobs.rs",
            phrase: "has not started: {no_room}. Make the same start_job call to try again.",
        },
    },
    Rule {
        id: "no-job-may-use-the-shell",
        sentence: "A target with no job, such as one test by name with cargo test -p PACKAGE NAME, may run in the shell.",
        held_by: HeldBy::Nothing {
            why: "No check exists. The sentence permits something and orders nothing, so no session can break it.",
        },
    },
    Rule {
        id: "format-before-the-gate",
        sentence: "Format Rust changes with cargo fmt --all before the gate.",
        held_by: HeldBy::Check {
            file: "xtask/src/main.rs",
            message: "cargo fmt found unformatted code: run cargo fmt --all",
        },
    },
    Rule {
        id: "check-at-every-commit",
        sentence: "Run xtask_check at every commit with run_check, inside a claim or outside one.",
        held_by: HeldBy::WfWords {
            file: "crates/lane/src/session.rs",
            phrase: "Before you submit, run the checks with the `run_check` tool",
        },
    },
    Rule {
        id: "whole-suite-never-in-the-shell",
        sentence: "Never run it or the whole test suite in the shell, where wf cannot make it wait for room.",
        held_by: HeldBy::Check {
            file: SHELL_HOOK,
            message: "Nothing of this call has run: a heavy command in it cannot wait for memory in the shell.",
        },
    },
    Rule {
        id: "every-tool-may-be-used",
        sentence: "You may use subagents, the web and any other tool you find, wherever that gets the work done better.",
        held_by: HeldBy::Nothing {
            why: "No check exists. The sentence permits something and orders nothing, so no session can break it.",
        },
    },
    Rule {
        id: "wf-pushes-and-merges",
        sentence: "Leave pushes, issue and PR updates and merging to wf.",
        held_by: HeldBy::PartlyByCheck {
            file: MERGE_GUARD,
            message: "wf merges this repository's pull requests once their checks pass, and a merge by hand goes past them.",
            not_the_rest: "The guard holds only a merge typed as gh. No check of ours can hold the rest. The worker's settings deny the usual spellings with no message that names the fix, and a script or another gh api call gets around them with the owner's sign-in. Only a branch rule on the host refuses every push.",
        },
    },
];

const _: () = assert!(
    all_stated(LIST),
    "a ground rule in LIST has a blank part: give it an id, a sentence, and the file and words that hold it or the reason no check can"
);

const fn all_stated(mut rules: &[Rule]) -> bool {
    while let [rule, rest @ ..] = rules {
        if !rule.is_stated() {
            return false;
        }
        rules = rest;
    }
    true
}

const fn is_blank(text: &str) -> bool {
    text.trim_ascii().is_empty()
}

impl Rule {
    const fn is_stated(&self) -> bool {
        let held = match self.held_by {
            HeldBy::Check { file, message } => !is_blank(file) && !is_blank(message),
            HeldBy::WfWords { file, phrase } => !is_blank(file) && !is_blank(phrase),
            HeldBy::PartlyByCheck {
                file,
                message,
                not_the_rest,
            } => !is_blank(file) && !is_blank(message) && !is_blank(not_the_rest),
            HeldBy::Nothing { why } => !is_blank(why),
        };
        held && !is_blank(self.id) && !is_blank(self.sentence)
    }
}

impl HeldBy {
    pub fn holds_it_whole(&self) -> bool {
        match self {
            HeldBy::Check { .. } | HeldBy::WfWords { .. } => true,
            HeldBy::PartlyByCheck { .. } | HeldBy::Nothing { .. } => false,
        }
    }
}

pub fn text() -> &'static str {
    static TEXT: LazyLock<String> = LazyLock::new(|| joined(LIST));
    &TEXT
}

fn joined<'a>(rules: impl IntoIterator<Item = &'a Rule>) -> String {
    rules
        .into_iter()
        .map(|rule| rule.sentence)
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules(Vec<&'static Rule>);

impl Rules {
    pub fn all() -> Rules {
        Rules(LIST.iter().collect())
    }

    pub fn no_check_can_hold(&self) -> Rules {
        Rules(
            self.iter()
                .filter(|rule| !rule.held_by.holds_it_whole())
                .collect(),
        )
    }

    pub fn iter(&self) -> impl Iterator<Item = &'static Rule> {
        self.0.iter().copied()
    }

    pub fn text(&self) -> String {
        joined(self.iter())
    }

    pub fn take_away(&mut self, id: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|rule| rule.id != id);
        self.0.len() < before
    }

    pub fn are_none(&self) -> bool {
        self.0.is_empty()
    }

    pub fn take_all_away(&mut self) {
        self.0.clear();
    }
}

impl Serialize for Rules {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text())
    }
}

#[cfg(test)]
mod tests;
