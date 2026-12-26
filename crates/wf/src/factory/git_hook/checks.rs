use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use lane::{NeededCheck, OwnerScope, PackagesUnread, RUN_CHECK_TOOL};

use super::{AskedByGit, refusal};
use crate::cli::GitHook;
use crate::commands::open_store_as_it_stands;
use crate::factory::Factory;
use crate::factory::harness_file::FILE;
use crate::guard::at_git::GitAct;
use crate::hook::Answer;
use crate::hook::hearing::{Ask, Asking};
use crate::hook::left_unchecked::{has_passed, line_on};
use crate::no_state::{StateDirFound, WhereNoStateIs};
use crate::opened::WAITS_FOR_THE_STORE;

const LOOKS_FOR_AT_MOST: Duration = Duration::from_secs(2);
const NEVER_CHECKED: &str =
    "the staged files as such were never checked: no pass or failure is on record for them";

#[derive(Default)]
struct Left {
    checks: Vec<NeededCheck>,
    packages_unread: Vec<PackagesUnread>,
}

impl Factory {
    pub(super) fn left_unchecked(&self, asked: &AskedByGit) -> Answer {
        let is_a_push = matches!(asked.act, GitAct::Push { .. });
        if is_a_push || asked.is_judged_by_a_units_checks() {
            return Answer::Nothing;
        }
        let of_the_factory = self.left_unchecked_of_those_known(asked);
        let Err(why) = self.refused_file() else {
            return of_the_factory;
        };
        let unread = format!(
            "Whether its staged files passed the checks of {FILE} could not be looked up: {}.",
            in_one_line(&why)
        );
        match of_the_factory {
            Answer::Refusal(words) => Answer::Refusal(format!("{words}\n{unread}")),
            Answer::ForAgent(words) => Answer::ForAgent(format!("{words}\n{unread}")),
            _ => Answer::ForAgent(unread),
        }
    }

    fn left_unchecked_of_those_known(&self, asked: &AskedByGit) -> Answer {
        if self.owner_checks.is_empty() {
            return Answer::Nothing;
        }
        let scope = OwnerScope::new(asked.folder.clone(), Vec::new(), None)
            .with_checks(self.owner_checks.clone());
        match looked_up_in_time(scope, asked.state_dir.clone()) {
            Ok(left) if left.checks.is_empty() => Answer::Nothing,
            Ok(left) if self.refuses_commits_left_unchecked => {
                refusal(in_words(&left), &asked.who, GitHook::PreCommit)
            }
            Ok(left) => Answer::ForAgent(in_words(&left)),
            Err(why) => Answer::ForAgent(format!(
                "Whether its staged files passed their checks could not be looked up: {}.",
                in_one_line(&why)
            )),
        }
    }
}

impl AskedByGit {
    fn is_judged_by_a_units_checks(&self) -> bool {
        let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        is_set(lane::WFS_OWN_GIT)
            || is_set(lane::WF_UNIT)
            || lies_in(&self.folder, &self.state_dir.dir)
    }
}

fn lies_in(folder: &Path, state_dir: &Path) -> bool {
    match (folder.canonicalize(), state_dir.canonicalize()) {
        (Ok(folder), Ok(state_dir)) => folder.starts_with(state_dir),
        _ => false,
    }
}

fn looked_up_in_time(scope: OwnerScope, state_dir: StateDirFound) -> Result<Left, String> {
    let ask: Ask<Left> = Box::new(move || {
        os::busy_for_at_most(WAITS_FOR_THE_STORE, || without_a_pass(&scope, &state_dir))
    });
    let name = String::from("checks of the staged files");
    let said = Asking::all_at_once([(name, ask)], LOOKS_FOR_AT_MOST).said();
    let answer = said.into_iter().next().map(|said| said.answer);
    answer
        .unwrap_or_else(|| Ok(Left::default()))
        .map_err(|failure| failure.why(LOOKS_FOR_AT_MOST))
}

fn without_a_pass(scope: &OwnerScope, state_dir: &StateDirFound) -> anyhow::Result<Left> {
    let staged = scope
        .files_staged_in_gits_index()
        .context("cannot read what is staged")?;
    if staged.call_for_no_check() {
        return Ok(Left::default());
    }
    state_dir.refuse_without_state(WhereNoStateIs::Fails)?;
    let mut store = open_store_as_it_stands(&state_dir.dir, crate::now())?;
    let mut needed = staged.needed_checks(&mut store)?;
    needed.retain(|check| !has_passed(check));
    Ok(Left {
        checks: needed,
        packages_unread: staged.packages_unread().to_vec(),
    })
}

fn in_words(left: &Left) -> String {
    let mut lines = vec![String::from(
        "Its staged files call for checks with no pass that counts for them:",
    )];
    lines.extend(
        left.checks
            .iter()
            .map(|check| line_on(check, NEVER_CHECKED)),
    );
    lines.extend(left.packages_unread.iter().map(PackagesUnread::in_words));
    lines.push(format!(
        "A pass counts only for the files it ran on. Where the factory lets a pass hold by its package's files, those are the files of the package, of the packages it depends on and outside every package. {RUN_CHECK_TOOL} runs on the checkout as it stands, untracked files included: first stage or set aside what differs from the staged files."
    ));
    lines.join("\n")
}

fn in_one_line(why: &str) -> String {
    why.split_whitespace().collect::<Vec<_>>().join(" ")
}
