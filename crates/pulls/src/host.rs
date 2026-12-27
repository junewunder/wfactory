mod github;
mod plain_git;

use std::path::Path;

use lane::{DEFAULT_GIT_LIMIT, Git, StartOn};
use wf::Checkout;

use crate::change::ChangeCheck;
use crate::issue::link::Asked;
use crate::merging::Merging;
use crate::opened::Draft;
use crate::verb::Said;
use crate::verbs::answer::Settle;
use crate::verbs::remarks::List;
use crate::verbs::wait::UntilItNeedsYou;

pub(crate) use plain_git::in_the_way;
pub use plain_git::{BranchShown, Described, MergedHere, RulesHere, merge_here};

pub trait Host {
    fn starts(&self, on: StartOn, in_a_new_tree: bool) -> anyhow::Result<Said>;
    fn opens(&self, draft: &Draft) -> anyhow::Result<Said>;
    fn shows(&self, number: Option<u64>) -> anyhow::Result<Said>;
    fn rules(&self, base: Option<&str>) -> anyhow::Result<Said>;
    fn change(&self, base: Option<&str>, own_checks: &[ChangeCheck]) -> anyhow::Result<Said>;
    fn brings_in_the_base(&self, base: Option<&str>) -> anyhow::Result<Said>;
    fn merges(&self, merging: Merging, number: Option<u64>) -> anyhow::Result<Said>;
    fn issue(&self, asked: &Asked, before: Option<usize>) -> anyhow::Result<Said>;
    fn remarks(&self, asked: &List) -> anyhow::Result<Said>;
    fn settles(&self, asked: &Settle) -> anyhow::Result<Said>;
    fn waits(&self, asked: &UntilItNeedsYou) -> anyhow::Result<Said>;
}

pub fn host_of<'c>(checkout: &'c Checkout<'c>) -> anyhow::Result<Box<dyn Host + 'c>> {
    Ok(match has_no_remote(checkout.root)? {
        true => Box::new(plain_git::PlainGit { checkout }),
        false => Box::new(github::Github { checkout }),
    })
}

fn has_no_remote(root: &Path) -> anyhow::Result<bool> {
    let listed = Git::limited_to(DEFAULT_GIT_LIMIT).ran(root, &["remote"])?;
    Ok(listed.code == Some(0) && listed.stdout.trim().is_empty())
}
