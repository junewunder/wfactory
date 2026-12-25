use super::judged::before_the_dashes;
use crate::forced_push::clone::{BRANCHES, CloneHere};
use crate::git_words::subcommand;

const HEAD: &str = "HEAD";
const COUNTS_BACK: [char; 2] = ['~', '^'];
const SWITCHES: [&str; 2] = ["switch", "checkout"];
const MAKES_A_BRANCH: [&str; 3] = ["--create", "--force-create", "--orphan"];
const MAKES_A_BRANCH_SHORT: [char; 4] = ['c', 'C', 'b', 'B'];
const RENAMES_A_BRANCH: [&str; 3] = ["-m", "-M", "--move"];
const WRITES_THE_HEAD_ITSELF: [&str; 2] = ["--no-deref", "--stdin"];
const REBASES_FROM_THE_ROOT: &str = "--root";
const REBASE_TAKES_THE_NEXT_WORD: [&str; 11] = [
    "--onto",
    "-s",
    "--strategy",
    "-X",
    "--strategy-option",
    "-x",
    "--exec",
    "-C",
    "--empty",
    "--whitespace",
    "--trailer",
];
const RUNS_IN_A_SHELL: char = '!';

fn operands(args: &[String]) -> impl Iterator<Item = &str> {
    before_the_dashes(args).filter(|word| !word.starts_with('-'))
}

pub fn may_leave_the_branch(
    clone: &CloneHere<'_>,
    on: Option<&str>,
    name: &str,
    args: &[String],
) -> anyhow::Result<bool> {
    if can_leave_the_branch(on, name, args) {
        return Ok(true);
    }
    let Some(alias) = clone.alias(name)? else {
        return Ok(false);
    };
    if alias.starts_with(RUNS_IN_A_SHELL) {
        return Ok(true);
    }
    let words: Vec<String> = alias
        .split_whitespace()
        .map(str::to_owned)
        .chain(args.iter().cloned())
        .collect();
    Ok(subcommand(&words).is_some_and(|(name, args)| can_leave_the_branch(on, name, args)))
}

fn can_leave_the_branch(on: Option<&str>, name: &str, args: &[String]) -> bool {
    let has = |wanted: &[&str]| before_the_dashes(args).any(|word| wanted.contains(&word));
    match name {
        "switch" | "bisect" => true,
        "checkout" => args.iter().skip_while(|arg| *arg != "--").nth(1).is_none(),
        "branch" => {
            let named: Vec<&str> = operands(args).collect();
            let renames_another = matches!(named[..], [from, _] if Some(from) != on);
            has(&RENAMES_A_BRANCH) && !renames_another
        }
        "rebase" => {
            let upstreams = usize::from(!has(&[REBASES_FROM_THE_ROOT]));
            operands_of_a_rebase(args) > upstreams
        }
        "stash" => args.first().is_some_and(|does| does == "branch"),
        "symbolic-ref" => has(&[HEAD]),
        "update-ref" => has(&WRITES_THE_HEAD_ITSELF),
        _ => false,
    }
}

fn operands_of_a_rebase(args: &[String]) -> usize {
    let mut words = before_the_dashes(args);
    let mut found = 0;
    while let Some(word) = words.next() {
        if REBASE_TAKES_THE_NEXT_WORD.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            found += 1;
        }
    }
    found
}

fn makes_a_branch(name: &str, args: &[String]) -> bool {
    SWITCHES.contains(&name)
        && before_the_dashes(args).any(|word| {
            let option = word.split('=').next().unwrap_or_default();
            let letters = word
                .strip_prefix('-')
                .filter(|letters| !letters.starts_with('-'));
            MAKES_A_BRANCH.contains(&option)
                || letters.is_some_and(|letters| letters.contains(MAKES_A_BRANCH_SHORT))
        })
}

pub fn starts_at(
    clone: &CloneHere<'_>,
    before: Option<&str>,
    to: &str,
    name: &str,
    args: &[String],
) -> anyhow::Result<Option<String>> {
    let last = operands(args).last().unwrap_or(to);
    if makes_a_branch(name, args) {
        return Ok(if last == to {
            before.map(str::to_owned)
        } else {
            Some(counted_from(before, last))
        });
    }
    if clone.commit(&format!("{BRANCHES}{to}"))?.is_some() {
        return Ok(Some(to.to_owned()));
    }
    if clone.commit(last)?.is_some() {
        return Ok(Some(counted_from(before, last)));
    }
    let tracked = clone.tracked_by_a_remote(to)?;
    Ok(tracked.or_else(|| before.map(str::to_owned)))
}

fn counted_from(before: Option<&str>, revision: &str) -> String {
    let back = revision
        .strip_prefix(HEAD)
        .filter(|back| back.is_empty() || back.starts_with(COUNTS_BACK));
    match (before, back) {
        (Some(before), Some(back)) => format!("{before}{back}"),
        _ => revision.to_owned(),
    }
}
