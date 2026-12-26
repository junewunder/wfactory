use lane::StartOn;
use wf::{Checkout, ToolAnswer};

use crate::change::{ChangeCheck, look_over};
use crate::host::Host;
use crate::issue::link::Asked;
use crate::last_shown::LastShown;
use crate::merging::{MergeOutcome, Merging, merge};
use crate::opened::{Draft, open};
use crate::verb::Said;
use crate::verbs::answer::{Settle, settled};
use crate::verbs::base::bring_in_base;
use crate::verbs::issue::issue;
use crate::verbs::merge::NOT_YET;
use crate::verbs::remarks::{List, remarks};
use crate::verbs::rules::rules;
use crate::verbs::show::shown;
use crate::verbs::start::{told, work_start};
use crate::verbs::wait::{TIME_OVER_EXIT, UntilItNeedsYou};
use crate::waiting::Ended;

pub struct Github<'c> {
    pub checkout: &'c Checkout<'c>,
}

impl Host for Github<'_> {
    fn starts(&self, on: StartOn, in_a_new_tree: bool) -> anyhow::Result<Said> {
        let started = work_start(self.checkout, on, in_a_new_tree).begin()?;
        Said::of(told(&started), &started)
    }

    fn opens(&self, draft: &Draft) -> anyhow::Result<Said> {
        let opened = open(self.checkout, draft)?;
        Said::of(opened.human(), &opened)
    }

    fn shows(&self, number: Option<u64>) -> anyhow::Result<Said> {
        let mut shown = shown(self.checkout, number)?;
        let last_shown = LastShown::to_this_session(self.checkout, shown.number);
        if let Err(error) = last_shown.keep(&shown) {
            shown.not_known.push(format!(
                "whether a later merge sees commits pushed from now on, since this look could not be kept: {error:#}"
            ));
        }
        Said::of(shown.human(), &shown)
    }

    fn rules(&self, base: Option<&str>) -> anyhow::Result<Said> {
        let rules = rules(self.checkout, base)?;
        Said::of(rules.human(), &rules)
    }

    fn change(&self, base: Option<&str>, own_checks: &[ChangeCheck]) -> anyhow::Result<Said> {
        let change = look_over(self.checkout, base, own_checks)?;
        Said::of(change.human(), &change)
    }

    fn brings_in_the_base(&self, base: Option<&str>) -> anyhow::Result<Said> {
        let brought = bring_in_base(self.checkout, base)?;
        Said::of(brought.human(), &brought)
    }

    fn merges(&self, merging: Merging, number: Option<u64>) -> anyhow::Result<Said> {
        let ended = merge(self.checkout, merging, number)?;
        Ok(Said {
            exit: match ended {
                MergeOutcome::Merged { .. } => 0,
                MergeOutcome::Queued { .. } => NOT_YET,
            },
            ..Said::of(ended.human(), &ended)?
        })
    }

    fn issue(&self, asked: &Asked, before: Option<usize>) -> anyhow::Result<Said> {
        let shown = issue(self.checkout, asked, before)?;
        Said::of(shown.answer(), &shown)
    }

    fn remarks(&self, asked: &List) -> anyhow::Result<Said> {
        let open = remarks(self.checkout, asked.number)?;
        let own = ToolAnswer::from(open.human());
        let answer = match open.open.is_empty() {
            true => own,
            false => own.outside(
                format!("the open remarks on pull request {}", open.number),
                open.texts(),
            ),
        };
        Said::of(answer, &open)
    }

    fn settles(&self, asked: &Settle) -> anyhow::Result<Said> {
        let answered = settled(self.checkout, asked)?;
        Said::of(answered.human(), &answered)
    }

    fn waits(&self, asked: &UntilItNeedsYou) -> anyhow::Result<Said> {
        let waited = asked.waited(self.checkout)?;
        Ok(Said {
            exit: match waited.ended {
                Ended::Woken => 0,
                Ended::TimeOver => TIME_OVER_EXIT,
            },
            ..Said::of(waited.human(), &waited)?
        })
    }
}
