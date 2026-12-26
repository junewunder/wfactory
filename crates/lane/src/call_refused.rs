use std::collections::BTreeSet;

use crate::kept_texts::NOT_KEPT_FOR_A_TRIAL;
use crate::tools::{GITHUB_READ_TOOL, served_name};

pub const GH_REFUSED_IN_A_TRIAL: &str =
    "gh is refused in a trial: work from the assignment you were given";
pub const SSH_REFUSED_IN_A_TRIAL: &str =
    "ssh is refused in a trial: nothing leaves its own repository";
pub const RUNS_FOR_GH_IN_A_TRIAL: &str = "false";
const BEFORE_THE_PROGRAM_IN_A_WAIT: &str = "GitHub refused ";
const GIT_REFUSES_HTTPS: &str = "fatal: transport 'https' not allowed";
const CLAUDE_CODE_DID_NOT_RUN_IT: [&str; 5] = [
    "This command requires approval",
    "This Bash command contains multiple operations. The following part",
    "Claude requested permissions to ",
    "Permission to use ",
    "Permission for this ",
];
const BASH: &str = "Bash";
const BETWEEN_NAMES: &str = ",";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CallRefused {
    NotPermitted,
    GhInATrial,
    GitInATrial,
}

impl CallRefused {
    const ALL: [CallRefused; 3] = [
        CallRefused::NotPermitted,
        CallRefused::GhInATrial,
        CallRefused::GitInATrial,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CallRefused::NotPermitted => "not_permitted",
            CallRefused::GhInATrial => "gh_in_a_trial",
            CallRefused::GitInATrial => "git_in_a_trial",
        }
    }

    pub fn as_logged(names: &str) -> BTreeSet<CallRefused> {
        let named: Vec<&str> = names.split(BETWEEN_NAMES).collect();
        CallRefused::ALL
            .into_iter()
            .filter(|refusal| named.contains(&refusal.name()))
            .collect()
    }

    pub(crate) fn to_log(refusals: &BTreeSet<CallRefused>) -> Option<String> {
        let names: Vec<&str> = refusals.iter().map(|refusal| refusal.name()).collect();
        (!names.is_empty()).then(|| names.join(BETWEEN_NAMES))
    }

    pub(crate) fn told_by_claude_code(
        tool: &str,
        failed: bool,
        answer: &str,
    ) -> BTreeSet<CallRefused> {
        let did_not_run = failed
            && CLAUDE_CODE_DID_NOT_RUN_IT
                .iter()
                .any(|opening| answer.starts_with(opening));
        if did_not_run {
            BTreeSet::from([CallRefused::NotPermitted])
        } else {
            CallRefused::told_by_the_trial(tool, failed, answer)
        }
    }

    pub(crate) fn told_by_the_trial(
        tool: &str,
        failed: bool,
        answer: &str,
    ) -> BTreeSet<CallRefused> {
        if tool == BASH {
            answer
                .lines()
                .filter_map(|line| match line.trim_end() {
                    GH_REFUSED_IN_A_TRIAL => Some(CallRefused::GhInATrial),
                    SSH_REFUSED_IN_A_TRIAL | GIT_REFUSES_HTTPS => Some(CallRefused::GitInATrial),
                    _ => None,
                })
                .collect()
        } else {
            let ran = answer
                .strip_prefix(BEFORE_THE_PROGRAM_IN_A_WAIT)
                .unwrap_or(answer);
            let read_was_refused = failed
                && tool == served_name(GITHUB_READ_TOOL)
                && (ran.split_whitespace().next() == Some(RUNS_FOR_GH_IN_A_TRIAL)
                    || answer.starts_with(NOT_KEPT_FOR_A_TRIAL));
            read_was_refused
                .then_some(CallRefused::GhInATrial)
                .into_iter()
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept_texts::{KeptText, KeptTexts};
    use crate::words::GithubRead;

    #[test]
    fn a_refusal_is_told_by_a_whole_line_of_the_shell_and_by_what_a_failed_read_says() {
        let read = served_name(GITHUB_READ_TOOL);
        let gh = GH_REFUSED_IN_A_TRIAL;
        let failed_read =
            format!("{RUNS_FOR_GH_IN_A_TRIAL} issue view 7 in /w failed with exit code 1: ");
        let waits = format!(
            "GitHub refused {RUNS_FOR_GH_IN_A_TRIAL} issue view 7 in /w for its rate limit"
        );
        let kept = KeptTexts {
            as_of: jiff::Timestamp::UNIX_EPOCH,
            texts: vec![KeptText {
                number: 12,
                pull_request: false,
                title: String::from("How to greet"),
                body: NOT_KEPT_FOR_A_TRIAL.to_owned(),
            }],
        };
        let not_kept = kept.answer(GithubRead::Issue, 13).unwrap_err();
        let is_kept = format!("{:?}", kept.answer(GithubRead::Issue, 12).unwrap());
        for (tool, failed, answer, refusals) in [
            (BASH, true, format!("Exit code 1\n{gh}"), "gh_in_a_trial"),
            (BASH, false, format!("a.rs\n{gh}\nb.rs"), "gh_in_a_trial"),
            (BASH, false, format!("echo '{gh}' >&2"), ""),
            (
                BASH,
                true,
                format!("Exit code 128\n{GIT_REFUSES_HTTPS}\n{gh}"),
                "gh_in_a_trial,git_in_a_trial",
            ),
            (
                BASH,
                true,
                format!("{SSH_REFUSED_IN_A_TRIAL}\nfatal: Could not read from remote repository."),
                "git_in_a_trial",
            ),
            (&read, true, failed_read.clone(), "gh_in_a_trial"),
            (&read, false, failed_read, ""),
            (&read, true, waits, "gh_in_a_trial"),
            (&read, true, not_kept, "gh_in_a_trial"),
            (&read, false, is_kept, ""),
            (
                &read,
                true,
                String::from("gh issue view 7 in /w failed with exit code 1: false"),
                "",
            ),
            (
                &read,
                true,
                String::from("GraphQL: Could not resolve to an Issue"),
                "",
            ),
            ("Read", true, gh.to_owned(), ""),
            (
                "WebSearch",
                true,
                String::from(
                    "Claude requested permissions to use WebSearch, but you haven't granted it yet.",
                ),
                "not_permitted",
            ),
            (
                BASH,
                true,
                String::from("This command requires approval"),
                "not_permitted",
            ),
            (
                BASH,
                false,
                String::from("This command requires approval"),
                "",
            ),
        ] {
            let told = CallRefused::told_by_claude_code(tool, failed, &answer);
            assert_eq!(
                CallRefused::to_log(&told).unwrap_or_default(),
                refusals,
                "{tool}: {answer}"
            );
            assert_eq!(CallRefused::as_logged(refusals), told, "{refusals}");
        }
    }
}
