use std::collections::{BTreeMap, BTreeSet};

use lane::Gh;
use serde::Deserialize;

use crate::done::asked::Named;
use crate::done::here::{Here, LocalBranch, OnRemote, Side};
use crate::reading::{Nodes, OfRepository, asked};

const ASKED_AT_ONCE: usize = 20;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    number: u64,
    head_ref_oid: String,
    head_repository: Option<Named>,
}

fn query(branches: usize) -> String {
    let variables: String = (0..branches).map(|at| format!(",$b{at}:String!")).collect();
    let asked: String = (0..branches)
        .map(|at| {
            format!(
                " b{at}:pullRequests(headRefName:$b{at},states:MERGED,first:20,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{number headRefOid headRepository{{nameWithOwner}}}}}}"
            )
        })
        .collect();
    format!(
        "query=query MergedOfBranches($owner:String!,$name:String!{variables}){{repository(owner:$owner,name:$name){{{asked}}}}}"
    )
}

fn of_branch(
    here: &Here<'_>,
    branch: &LocalBranch,
    on: &OnRemote,
    found: &Nodes<Found>,
) -> Option<u64> {
    let found = || found.nodes.iter().flatten();
    let of_its_repository = |one: &&Found| {
        let head = one.head_repository.as_ref();
        head.is_some_and(|head| here.is_of(&on.remote, &head.name_with_owner, Side::Push))
    };
    found()
        .find(|one| one.head_ref_oid == branch.tip)
        .or_else(|| found().find(of_its_repository))
        .map(|one| one.number)
}

pub fn merged_with_a_branch_here(gh: &Gh, here: &Here<'_>) -> anyhow::Result<BTreeSet<u64>> {
    let mut numbers = BTreeSet::new();
    let branches = here.branches()?;
    let mut by_head: BTreeMap<&str, Vec<(&LocalBranch, &OnRemote)>> = BTreeMap::new();
    for branch in &branches {
        if here.is_of_a_unit(&branch.name, &branch.tip)? {
            continue;
        }
        match branch.number {
            Some(number) => {
                numbers.insert(number);
            }
            None => {
                for on in &branch.on_remotes {
                    if !here.is_of_a_unit(&on.name, &branch.tip)? {
                        by_head.entry(&on.name).or_default().push((branch, on));
                    }
                }
            }
        }
    }
    let by_head: Vec<_> = by_head.into_iter().collect();
    for batch in by_head.chunks(ASKED_AT_ONCE) {
        let variables: Vec<String> = batch
            .iter()
            .enumerate()
            .map(|(at, (head, _))| format!("b{at}={head}"))
            .collect();
        let variables: Vec<&str> = variables
            .iter()
            .flat_map(|variable| ["-f", variable.as_str()])
            .collect();
        let answer: OfRepository<BTreeMap<String, Nodes<Found>>> =
            asked(gh, here.root(), &query(batch.len()), &variables, &[])?;
        for (at, (_, branches)) in batch.iter().enumerate() {
            let Some(found) = answer.repository.get(&format!("b{at}")) else {
                continue;
            };
            let of = |(branch, on): &(&LocalBranch, &OnRemote)| of_branch(here, branch, on, found);
            numbers.extend(branches.iter().filter_map(of));
        }
    }
    Ok(numbers)
}
