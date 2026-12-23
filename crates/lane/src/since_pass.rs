use serde::{Deserialize, Serialize};
use tracker::{CheckVerdict, CommitTree, verdict_at_commit};

use crate::check::RunCheck;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

const SINCE_PASS_STEP: &str = "since_pass";

#[derive(Serialize)]
struct SincePassInput<'a> {
    check: &'a str,
    command: &'a [String],
    tip: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SincePass {
    pub passed: String,
    pub oldest_first: Vec<String>,
}

impl Cx<'_> {
    pub fn since_pass(
        &mut self,
        workspace: &Workspace,
        check: &RunCheck,
    ) -> Result<Option<SincePass>, Stop> {
        let input = SincePassInput {
            check: &check.name,
            command: &check.command,
            tip: &workspace.head,
        };
        self.step(SINCE_PASS_STEP, &input, |cx, _| {
            Ok(cx.first_parents_since_pass(input.tip, check)?)
        })
    }

    fn first_parents_since_pass(
        &self,
        tip: &str,
        check: &RunCheck,
    ) -> Result<Option<SincePass>, Error> {
        let listed = self.git().run(
            &self.repo.root,
            &[
                "rev-list",
                "--first-parent",
                "--no-commit-header",
                "--format=%H %T",
                tip,
            ],
        )?;
        let mut newest_first = vec![tip.to_owned()];
        for (commit, tree) in listed
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(' '))
        {
            let at = CommitTree { commit, tree };
            let latest = verdict_at_commit(self.store.sql()?, &check.name, &check.command, at)?;
            if latest.is_some_and(|run| run.verdict == CheckVerdict::Pass) {
                newest_first.reverse();
                return Ok(Some(SincePass {
                    passed: commit.to_owned(),
                    oldest_first: newest_first,
                }));
            }
            newest_first.push(commit.to_owned());
        }
        Ok(None)
    }
}
