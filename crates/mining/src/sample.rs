use std::collections::{BTreeSet, HashMap};

use serde_json::Value;
use wf::report::shell::{PublicCommand, PublicShell};
use wf::report::{BASH_TOOL, EDIT_TOOLS, GREP_TOOL, READ_TOOL, grep_path, read_path};

use crate::calls::{Call, Calls, Session, SessionCalls, StateLog};
use crate::count::FrictionName;

pub const MAX_SAMPLED_SESSIONS: usize = 3;
const LABELS: [char; MAX_SAMPLED_SESSIONS] = ['A', 'B', 'C'];
const GLOB_TOOL: &str = "Glob";
const NOTEBOOK_PATH: &str = "notebook_path";
const PATH: &str = "path";
const UNREADABLE_PATH: &str = "<path>";
const UNREADABLE_TOOL: &str = "<tool>";
const GAP: &str = "  ...";
const HIDES: &str = "<";
const BETWEEN_COMMANDS: &str = "|";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    name: String,
    around: usize,
    sessions: Vec<Vec<Sampled>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Sampled {
    position: usize,
    is_the_friction: bool,
    public: String,
}

impl StateLog {
    pub fn sample(&self, friction: &FrictionName, around: usize) -> anyhow::Result<Option<Sample>> {
        Ok(Sample::of(&self.calls(None, &[])?, friction, around))
    }
}

impl Sample {
    pub fn of(calls: &Calls, friction: &FrictionName, around: usize) -> Option<Sample> {
        let found = friction.findings(calls);
        let (_, behind) = friction.shape_in(&found)?;
        let mut chosen: Vec<Session> = Vec::new();
        for call in behind {
            if chosen.len() < MAX_SAMPLED_SESSIONS && !chosen.contains(&call.session) {
                chosen.push(call.session);
            }
        }
        let sessions = chosen
            .into_iter()
            .filter_map(|chosen| {
                let session = calls.sessions.iter().find(|one| one.session == chosen)?;
                let of_the_friction = behind
                    .iter()
                    .filter(|call| call.session == chosen)
                    .map(|call| call.logged.n)
                    .collect();
                Some(sampled(calls, session, &of_the_friction, around))
            })
            .collect();
        Some(Sample {
            name: friction.as_str().to_owned(),
            around,
            sessions,
        })
    }

    pub fn sessions(&self) -> usize {
        self.sessions.len()
    }

    pub fn calls(&self) -> usize {
        self.sessions.iter().map(Vec::len).sum()
    }

    pub fn text(&self) -> String {
        let mut lines = vec![format!(
            "{}: its calls, marked *, and up to {} before and after each",
            self.name, self.around
        )];
        for (label, calls) in LABELS.iter().zip(&self.sessions) {
            lines.push(format!("\nsession {label}"));
            let mut before: Option<usize> = None;
            for call in calls {
                if before.is_some_and(|before| before + 1 < call.position) {
                    lines.push(String::from(GAP));
                }
                before = Some(call.position);
                let mark = if call.is_the_friction { '*' } else { ' ' };
                lines.push(format!("{mark} {} {}", call.position, call.public));
            }
        }
        lines.push(String::new());
        lines.join("\n")
    }
}

fn sampled(
    calls: &Calls,
    session: &SessionCalls,
    of_the_friction: &BTreeSet<i64>,
    around: usize,
) -> Vec<Sampled> {
    let at: Vec<usize> = session
        .calls
        .iter()
        .enumerate()
        .filter(|(_, call)| of_the_friction.contains(&call.logged.n))
        .map(|(at, _)| at)
        .collect();
    let mut shells: HashMap<usize, PublicShell> = HashMap::new();
    session
        .calls
        .iter()
        .enumerate()
        .map(|(position, call)| {
            let shell = shells
                .entry(call.agent)
                .or_insert_with(|| shell_of(calls, session));
            (position, public(call, shell).text)
        })
        .filter(|(position, _)| at.iter().any(|at| at.abs_diff(*position) <= around))
        .map(|(position, public)| Sampled {
            position,
            is_the_friction: at.contains(&position),
            public,
        })
        .collect()
}

pub(crate) fn public_call(calls: &Calls, session: &SessionCalls, shown: &Call) -> PublicCommand {
    let mut shell = shell_of(calls, session);
    for call in session
        .calls
        .iter()
        .take_while(|call| call.logged.n != shown.logged.n)
        .filter(|call| call.agent == shown.agent)
    {
        public(call, &mut shell);
    }
    public(shown, &mut shell)
}

pub(crate) fn public_call_by_itself(calls: &Calls, shown: &Call) -> PublicCommand {
    let work_tree = calls.workspaces.get(&shown.session.key);
    let mut shell = PublicShell::starting_anywhere(work_tree.map(|tree| tree.as_path()));
    public(shown, &mut shell)
}

fn shell_of(calls: &Calls, session: &SessionCalls) -> PublicShell {
    let key = session.session.key;
    let work_tree = calls.workspaces.get(&key).map(|tree| tree.as_path());
    match work_tree {
        Some(work_tree) if key.job().is_some() => PublicShell::starting_in(work_tree),
        _ => PublicShell::starting_anywhere(work_tree),
    }
}

fn public(call: &Call, shell: &mut PublicShell) -> PublicCommand {
    let tool = call.logged.tool.as_str();
    let input = call.logged.input.as_str();
    let mut parts = vec![public_tool(tool)];
    let mut paths = BTreeSet::new();
    if tool == BASH_TOOL {
        let command = shell.command_with_its_paths(input);
        parts.push(command.text);
        paths = command.paths;
    } else if let Some(given) = paths_given(tool, input) {
        for path in given {
            let Some(path) = path else {
                parts.push(String::from(UNREADABLE_PATH));
                continue;
            };
            paths.extend(shell.path_inside(&path));
            parts.push(shell.path(&path));
        }
    }
    parts.retain(|part| !part.is_empty());
    PublicCommand {
        text: parts.join(" "),
        paths,
    }
}

pub(crate) fn words(shown: &str) -> impl Iterator<Item = &str> {
    shown
        .split(|letter: char| letter.is_whitespace() || letter == ';')
        .filter(|word| !word.is_empty())
}

pub(crate) fn are_shown_in(shape: &str, public: &[String]) -> bool {
    let public: BTreeSet<&str> = public.iter().flat_map(|text| words(text)).collect();
    shape
        .split_whitespace()
        .all(|word| word.starts_with(HIDES) || word == BETWEEN_COMMANDS || public.contains(word))
}

pub(crate) fn public_tool(tool: &str) -> String {
    if is_a_tool_name(tool) {
        tool.to_owned()
    } else {
        String::from(UNREADABLE_TOOL)
    }
}

fn is_a_tool_name(tool: &str) -> bool {
    !tool.is_empty()
        && tool
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

pub(crate) fn paths_given(tool: &str, input: &str) -> Option<Vec<Option<String>>> {
    if tool == GREP_TOOL || tool == GLOB_TOOL {
        return Some(grep_path(input).map(Some).into_iter().collect());
    }
    if tool != READ_TOOL && !EDIT_TOOLS.contains(&tool) {
        return None;
    }
    let whole = serde_json::from_str::<Value>(input).ok();
    if let Some(changes) = whole.as_ref().and_then(Value::as_array) {
        return Some(
            changes
                .iter()
                .map(|change| change[PATH].as_str().map(String::from))
                .collect(),
        );
    }
    let of_a_notebook = whole.and_then(|whole| whole[NOTEBOOK_PATH].as_str().map(String::from));
    Some(vec![read_path(input).or(of_a_notebook)])
}
