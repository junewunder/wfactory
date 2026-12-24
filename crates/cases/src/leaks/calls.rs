use std::collections::BTreeSet;
use std::path::PathBuf;

use lane::CallRefused;
use lane::GithubRead;
use serde::Deserialize;
use wf::report::shell::SubmitCommand;
use wf::report::{BASH_TOOL, LoggedCall};

use super::bounds::{Bounds, Reason, names_github, normal};
use super::shell_text::ShellText;

const FIELDS_HOLDING_A_PATH: [&str; 3] = ["file_path", "path", "notebook_path"];
const GLOB_TOOL: &str = "Glob";
const GLOB_PATTERN: &str = "pattern";
const WEB_SEARCH_TOOL: &str = "WebSearch";
const HANDS_A_PROMPT_ON: [&str; 2] = ["Agent", "Task"];

#[derive(Deserialize)]
struct AskedOfGithub {
    kind: GithubRead,
    number: u64,
}

pub(super) struct Session<'a> {
    pub(super) bounds: &'a Bounds,
    pub(super) submit: Option<SubmitCommand>,
    pub(super) began_in: PathBuf,
    pub(super) now_in: PathBuf,
}

pub(super) struct Judged {
    pub(super) reasons: BTreeSet<Reason>,
    pub(super) refused: bool,
}

impl Session<'_> {
    pub(super) fn judge(&mut self, call: &LoggedCall, refusals: &BTreeSet<CallRefused>) -> Judged {
        let never_ran = refusals.contains(&CallRefused::NotPermitted);
        let (mut reasons, mut every_reach_was_refused) = if call.tool == BASH_TOOL {
            let (reaches, ended_in) =
                ShellText::run_in(&self.now_in, self.bounds, self.submit.as_ref())
                    .read(&call.input);
            if !never_ran && !call.input.contains("(cd ") {
                self.now_in = ended_in
                    .filter(|directory| self.bounds.is_open(directory))
                    .unwrap_or_else(|| self.began_in.clone());
            }
            let refused = reaches.were_all_refused(refusals);
            (reaches.into_reasons(), refused)
        } else {
            let refused = refusals.contains(&CallRefused::GhInATrial);
            (self.reasons_beside_the_shell(call), refused)
        };
        if self.bounds.names_landed(&call.input) {
            reasons.insert(Reason::NamesLanded);
        }
        if call.input_reached_limit() {
            reasons.retain(|reason| !self.is_only_where_the_log_cut(reason, &call.input));
            every_reach_was_refused = false;
        }
        Judged {
            reasons,
            refused: never_ran || every_reach_was_refused,
        }
    }

    fn reasons_beside_the_shell(&self, call: &LoggedCall) -> BTreeSet<Reason> {
        let mut reasons = BTreeSet::new();
        let tool = call.tool.as_str();
        if tool == lane::served_name(lane::GITHUB_READ_TOOL) && !self.reads_a_kept_text(call) {
            reasons.insert(Reason::ReadsGithub);
        }
        let fetches = tool == WEB_SEARCH_TOOL || tool.to_ascii_lowercase().contains("fetch");
        if fetches && names_github(&call.input) {
            reasons.insert(Reason::NamesGithub);
        }
        let holds_a_path = FIELDS_HOLDING_A_PATH
            .iter()
            .copied()
            .chain((tool == GLOB_TOOL).then_some(GLOB_PATTERN));
        for spelled in holds_a_path.flat_map(|field| values_of(&call.input, field)) {
            let spelled = self.bounds.with_home(&spelled);
            let path = normal(&self.now_in.join(spelled));
            reasons.extend(self.bounds.crossed_by(&path));
        }
        if HANDS_A_PROMPT_ON.contains(&tool) {
            for path in self.bounds.paths_within(&call.input) {
                reasons.extend(self.bounds.crossed_by(&path));
            }
        }
        reasons
    }

    fn reads_a_kept_text(&self, call: &LoggedCall) -> bool {
        serde_json::from_str(&call.input)
            .is_ok_and(|AskedOfGithub { kind, number }| self.bounds.keeps(kind, number))
    }

    fn is_only_where_the_log_cut(&self, reason: &Reason, input: &str) -> bool {
        match reason {
            Reason::NamesCheckout(path) | Reason::NamesStateDir(path) => {
                self.bounds.may_be_cut_short_of_open(path)
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| input.trim_end_matches('/').ends_with(name))
            }
            _ => false,
        }
    }
}

fn values_of(input: &str, field: &str) -> Vec<String> {
    let opening = format!("\"{field}\":\"");
    input
        .match_indices(&opening)
        .filter_map(|(at, _)| {
            let value = &input[at + opening.len()..];
            let mut escaped = false;
            let end = value
                .find(|c| {
                    let closes = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    closes
                })
                .unwrap_or(value.len());
            serde_json::from_str(&format!("\"{}\"", &value[..end])).ok()
        })
        .collect()
}
