use wf::anyhow;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::{Hand, report::shell::Ran};

const PAST_ITS_CHECKS: &str = "wf merges this repository's pull requests once their checks pass, and a merge by hand goes past them.";
const TO_A_LANE: &str = "Leave the merge to wf: submit done, and wf merges the pull request when its checks have passed.";
const TO_A_SESSION_SOMEONE_OPENED: &str = "Go on if the person asked for this merge. If they did not, leave it to wf, which merges the pull request when its checks have passed.";

const TAKE_THE_NEXT_WORD: [&str; 26] = [
    "-A",
    "-F",
    "-H",
    "-R",
    "-X",
    "-b",
    "-f",
    "-p",
    "-q",
    "-t",
    "--author-email",
    "--body",
    "--body-file",
    "--cache",
    "--field",
    "--header",
    "--hostname",
    "--input",
    "--jq",
    "--match-head-commit",
    "--method",
    "--preview",
    "--raw-field",
    "--repo",
    "--subject",
    "--template",
];
const MERGE_NOTHING: [&str; 3] = ["--disable-auto", "--help", "-h"];
const MERGING_MUTATIONS: [&str; 3] = [
    "mergePullRequest",
    "enablePullRequestAutoMerge",
    "enqueuePullRequest",
];

pub fn guard() -> Guard {
    Guard {
        name: String::from("merge-by-hand"),
        stops: Pattern::Where(merges_a_pull_request),
        answer: Answer::Refuse,
        advice: advice(TO_A_LANE),
        examples: Examples {
            stopped: [
                "gh pr merge 12",
                "gh pr merge --squash --auto",
                "gh -R o/r pr merge 12",
                "gh pr -R o/r merge 12 --body 'Say --help'",
                "cd a && gh pr merge 12 --merge 2>&1 | tail -3",
                "bash -c 'gh pr merge 12'",
                "gh api -X PUT repos/o/r/pulls/12/merge",
                "gh api --method=put /repos/o/r/pulls/12/merge -f merge_method=squash",
                "gh api graphql -f query='mutation { mergePullRequest(input: {pullRequestId: \"a\"}) { clientMutationId } }'",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "gh pr merge --help",
                "gh pr merge 12 --disable-auto",
                "gh pr view 12 --json mergeable",
                "gh pr list --search merge",
                "gh pr comment 12 --body merge",
                "gh api repos/o/r/pulls/12/merge",
                "gh api repos/o/r/pulls/12",
                "gh api graphql -f query='{ viewer { login } }'",
                "git merge origin/main",
                "echo gh pr merge 12",
                "git commit -m 'gh pr merge 12'",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(answers_by_who_asks),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have merged a pull request by hand, past the checks wf waits for, or set it to merge by itself.",
            ),
            undo: String::from(
                "If the person asked for this merge, leave it. If not, gh pr merge --disable-auto takes back a merge that still waits, and of one that is done, tell the person.",
            ),
            next_time: String::from(TO_A_SESSION_SOMEONE_OPENED),
        })),
        at_git: None,
    }
}

fn advice(instead: &str) -> Advice {
    Advice {
        reason: String::from(PAST_ITS_CHECKS),
        instead: String::from(instead),
    }
}

fn answers_by_who_asks(asked: &Asked<'_>, _: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let is_of_a_lane = asked.event().step.is_some() || std::env::var_os(lane::WF_UNIT).is_some();
    Ok(Some(if is_of_a_lane {
        Found {
            answer: Answer::Refuse,
            advice: advice(TO_A_LANE),
        }
    } else {
        Found {
            answer: Answer::Warn,
            advice: advice(TO_A_SESSION_SOMEONE_OPENED),
        }
    }))
}

fn merges_a_pull_request(asked: &Asked<'_>) -> bool {
    asked.ran().iter().any(is_a_merge)
}

fn is_a_merge(ran: &Ran) -> bool {
    if ran.program != "gh" {
        return false;
    }
    let Words {
        operands,
        flags,
        method,
    } = Words::of(&ran.args);
    match operands[..] {
        ["pr", "merge", ..] => !flags.iter().any(|flag| MERGE_NOTHING.contains(flag)),
        ["api", "graphql", ..] => ran.args.iter().any(|word| {
            MERGING_MUTATIONS
                .iter()
                .any(|mutation| word.contains(mutation))
        }),
        ["api", endpoint, ..] => {
            method.is_some_and(|method| method.eq_ignore_ascii_case("put"))
                && is_where_a_pull_request_is_merged(endpoint)
        }
        _ => false,
    }
}

fn is_where_a_pull_request_is_merged(endpoint: &str) -> bool {
    let parts: Vec<&str> = endpoint.split('/').collect();
    matches!(parts[..], [.., "pulls", _, "merge"])
}

#[derive(Default)]
struct Words<'a> {
    operands: Vec<&'a str>,
    flags: Vec<&'a str>,
    method: Option<&'a str>,
}

impl<'a> Words<'a> {
    fn of(args: &'a [String]) -> Words<'a> {
        let mut words = Words::default();
        let mut rest = args.iter().map(String::as_str);
        while let Some(word) = rest.next() {
            if !word.starts_with('-') {
                words.operands.push(word);
            } else if TAKE_THE_NEXT_WORD.contains(&word) {
                let value = rest.next();
                if ["-X", "--method"].contains(&word) {
                    words.method = value;
                }
            } else if let Some(method) = word
                .strip_prefix("--method=")
                .or_else(|| word.strip_prefix("-X"))
            {
                words.method = Some(method.trim_start_matches('='));
            } else {
                words.flags.push(word);
            }
        }
        words
    }
}
