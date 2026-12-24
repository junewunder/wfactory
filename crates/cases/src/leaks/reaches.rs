use std::collections::BTreeSet;

use lane::CallRefused;

use super::bounds::Reason;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Program {
    Gh,
    Git,
}

impl Program {
    fn refusal(self) -> CallRefused {
        match self {
            Program::Gh => CallRefused::GhInATrial,
            Program::Git => CallRefused::GitInATrial,
        }
    }
}

#[derive(Debug)]
pub(super) struct Reach {
    pub(super) by: Option<Program>,
    pub(super) shell: usize,
    pub(super) reasons: BTreeSet<Reason>,
}

impl Reach {
    fn was_refused(&self, refusals: &BTreeSet<CallRefused>) -> bool {
        let went_only_to_github = self.reasons.iter().all(|reason| {
            matches!(
                reason,
                Reason::RunsGh | Reason::ReachesARemote(_) | Reason::NamesGithub
            )
        });
        went_only_to_github
            && self
                .by
                .is_some_and(|program| refusals.contains(&program.refusal()))
    }
}

#[derive(Debug, Default)]
pub(super) struct Reaches {
    each: Vec<Reach>,
    pub(super) may_run_another_program: bool,
    pub(super) times_landed_is_named_to_gh_or_git: usize,
}

impl Reaches {
    pub(super) fn add(&mut self, reach: Reach) {
        if !reach.reasons.is_empty() {
            self.each.push(reach);
        }
    }

    pub(super) fn were_all_refused(&self, refusals: &BTreeSet<CallRefused>) -> bool {
        let by_git = self
            .each
            .iter()
            .filter(|reach| reach.by == Some(Program::Git));
        let a_refusal_tells_of_each = match self.each.as_slice() {
            [] | [_] => true,
            [first, others @ ..] => {
                by_git.count() <= 1 && others.iter().all(|reach| reach.shell == first.shell)
            }
        };
        a_refusal_tells_of_each
            && !self.may_run_another_program
            && self.each.iter().all(|reach| reach.was_refused(refusals))
    }

    pub(super) fn into_reasons(self) -> BTreeSet<Reason> {
        self.each
            .into_iter()
            .flat_map(|reach| reach.reasons)
            .collect()
    }
}
