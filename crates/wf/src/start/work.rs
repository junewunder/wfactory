use store::Store;
use tracker::{BRANCH_PREFIX, Tracker, UnitId};

use super::checkout::{first_chars, rebase_of, reflog};
use super::{Says, Start, StartLine};
use crate::unit_stands::{self, UnitStands};

pub const WORK: StartLine = StartLine {
    name: "work",
    rank: 85,
    says: work,
};

const TITLE_CHARS: usize = 72;
const STATE_CHARS: usize = 120;
const COMES_BEFORE_A_VERSION: [&str; 4] = ["release", "releases", "version", "v"];
const COMES_BEFORE_A_UNIT: &str = "unit";
const MADE_BY_A_COMMIT: &str = "commit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Number {
    OfAnIssue(u64),
    OfAUnit(i64),
}

enum KnownBy {
    ItsBranch,
    TheNumber(Number),
}

struct Known {
    by: KnownBy,
    work: String,
    stands: UnitStands,
}

struct DefaultBranch {
    revision: String,
    shown: String,
}

fn work(start: &Start) -> anyhow::Result<Says> {
    let mut on = start.git(&["branch", "--show-current"])?;
    if on.is_empty() {
        on = rebase_of(start)?.unwrap_or_default();
    }
    if on.is_empty() || on == start.branch {
        return Ok(Says::Nothing);
    }
    let known = known_work(start, &on)?;
    let default = default_branch(start)?;
    let begin_from = format!("Start new work from {}", default.shown);
    let (mut said, landed) = match known {
        Some(Known { by, work, stands }) => {
            let says = first_chars(&stands.says, STATE_CHARS);
            let says = says.trim_end_matches('.');
            let line = match by {
                KnownBy::ItsBranch if stands.landed => {
                    return Ok(Says::OnItsOwnLine(format!(
                        "This branch belongs to {work}: {says}. {begin_from}: new commits here would reach nobody."
                    )));
                }
                KnownBy::ItsBranch => {
                    return Ok(Says::OnItsOwnLine(format!(
                        "This branch belongs to {work}: {says}."
                    )));
                }
                KnownBy::TheNumber(number) => {
                    let number = number.shown();
                    format!(
                        "Read from the {number} in its name, this branch may be for {work}: {says}."
                    )
                }
            };
            (vec![line], stands.landed)
        }
        None => (Vec::new(), false),
    };
    let merged = is_merged(start, &on, &default)?;
    if merged {
        said.push(format!(
            "Git shows this branch's tip in {}, so it was merged.",
            default.shown
        ));
    }
    if landed || merged {
        said.push(format!("{begin_from}."));
    }
    Ok(match said.is_empty() {
        true => Says::Nothing,
        false => Says::OnItsOwnLine(said.join(" ")),
    })
}

fn known_work(start: &Start, on: &str) -> anyhow::Result<Option<Known>> {
    let Some(database) = &start.database else {
        return Ok(None);
    };
    let mut store = Store::open_to_read(database)?;
    let owner = tracker::branch_owners(store.sql()?)?.remove(on);
    let found = match owner {
        Some(id) => Some((KnownBy::ItsBranch, id)),
        None => {
            the_one_matched(&mut store, on)?.map(|(number, id)| (KnownBy::TheNumber(number), id))
        }
    };
    let Some((by, id)) = found else {
        return Ok(None);
    };
    let (unit, history) = Tracker::new(&mut store).show(id)?;
    let title = first_chars(&unit.title, TITLE_CHARS);
    let issue = unit.key.as_deref().and_then(lane::issue_of_key);
    let work = match issue {
        Some(issue) => format!("issue #{} \"{title}\" (unit {id})", issue.number),
        None => format!("unit {id} \"{title}\""),
    };
    let stands = if start.asking.works_on(&store, &unit)? {
        UnitStands::open(String::from("this session works on it"))
    } else {
        unit_stands::of(&store, &unit, &history, start.now)?
    };
    Ok(Some(Known { by, work, stands }))
}

fn the_one_matched(store: &mut Store, on: &str) -> anyhow::Result<Option<(Number, UnitId)>> {
    let mut matched: Vec<(Number, UnitId)> = Vec::new();
    for number in numbers_in(on) {
        let units = match number {
            Number::OfAnIssue(issue) => lane::units_of_issue_number(store, issue)?,
            Number::OfAUnit(id) => Tracker::new(store)
                .unit_named(&id.to_string())?
                .map(|unit| unit.id)
                .into_iter()
                .collect(),
        };
        for id in units {
            if !matched.iter().any(|(_, known)| *known == id) {
                matched.push((number, id));
            }
        }
    }
    Ok(match matched[..] {
        [only] => Some(only),
        _ => None,
    })
}

pub(super) fn numbers_in(name: &str) -> Vec<Number> {
    if name.starts_with(BRANCH_PREFIX) {
        return Vec::new();
    }
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric() && c != '.')
        .filter(|word| !word.is_empty())
        .collect();
    let number_at = |at: usize| -> Option<i64> {
        let word = words.get(at)?;
        let all_digits = word.bytes().all(|byte| byte.is_ascii_digit());
        all_digits.then(|| word.parse().ok()).flatten()
    };
    let is_number = |at: Option<usize>| at.and_then(number_at).is_some();
    (0..words.len())
        .filter(|at| !is_number(at.checked_sub(1)) && !is_number(at.checked_add(1)))
        .filter_map(|at| {
            let number = number_at(at).filter(|number| *number > 0)?;
            let before = at.checked_sub(1).and_then(|before| words.get(before));
            let before = before.map_or_else(String::new, |word| word.to_ascii_lowercase());
            if before == COMES_BEFORE_A_UNIT {
                return Some(Number::OfAUnit(number));
            }
            let is_a_version = COMES_BEFORE_A_VERSION.contains(&before.as_str());
            let issue = u64::try_from(number).ok()?;
            (!is_a_version).then_some(Number::OfAnIssue(issue))
        })
        .collect()
}

impl Number {
    fn shown(self) -> String {
        match self {
            Number::OfAnIssue(number) => number.to_string(),
            Number::OfAUnit(number) => format!("{COMES_BEFORE_A_UNIT} {number}"),
        }
    }
}

fn default_branch(start: &Start) -> anyhow::Result<DefaultBranch> {
    let Start { remote, branch, .. } = start;
    let tracking = format!("refs/remotes/{remote}/{branch}");
    Ok(if start.commit_at(&tracking)?.is_some() {
        DefaultBranch {
            revision: tracking,
            shown: format!("{remote}/{branch}"),
        }
    } else {
        DefaultBranch {
            revision: format!("refs/heads/{branch}"),
            shown: branch.clone(),
        }
    })
}

fn is_merged(start: &Start, on: &str, default: &DefaultBranch) -> anyhow::Result<bool> {
    let name = format!("refs/heads/{on}");
    let (Some(tip), Some(into)) = (start.commit_at(&name)?, start.commit_at(&default.revision)?)
    else {
        return Ok(false);
    };
    let outside = start.git(&["rev-list", "--max-count=1", &tip, "--not", &into])?;
    if !outside.is_empty() {
        return Ok(false);
    }
    let before_the_tip = format!("{tip}^@");
    let first_parents = [
        "rev-list",
        "--first-parent",
        &into,
        "--not",
        &before_the_tip,
    ];
    let was_merged_from_beside = !start.git(&first_parents)?.lines().any(|line| line == tip);
    let had_a_commit_of_its_own = || -> anyhow::Result<bool> {
        let moves = reflog(start, &name)?;
        Ok(moves
            .first()
            .is_some_and(|(_, what)| what.starts_with(MADE_BY_A_COMMIT)))
    };
    Ok(was_merged_from_beside || had_a_commit_of_its_own()?)
}
