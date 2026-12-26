use std::path::Path;

use lane::Remark;
use wf::{CheckRecord, Checkout, Hand, SignedDuration, shell_join};

use crate::branch::{OfBranch, Stands, a_push_from_here_replaced, contains, pull_requests_ever_of};
use crate::discussion::{Discussion, Talk, Who};
use crate::judged::{SOMEONE, Shown, Turn, Way};
use crate::news::kept::{Asked, Found, Item, News};
use crate::reading::Read;
use crate::text::one_line;
use crate::verbs::remarks::{PullRequest, everything_said};
use crate::verbs::show::read_and_judged;
use crate::waiting::{What, things};

const LOOKS_UNTIL_GITHUB_KNOWS: u32 = 5;
const LOOK_AGAIN: SignedDuration = SignedDuration::from_secs(3);
const HEAD: &str = "HEAD";

pub fn looked(hand: &Hand<'_, ()>, asked: &Asked) -> anyhow::Result<Option<Found>> {
    let starting = hand.starting()?;
    let of_the_hand = hand.checkout(None, CheckRecord::none(), &starting)?;
    let gh = hand.gh().impatient();
    let checkout = Checkout {
        root: Path::new(&asked.root),
        gh: &gh,
        ..of_the_hand
    };
    let ever = pull_requests_ever_of(&checkout, &asked.branch)?;
    let open: Vec<&OfBranch> = ever
        .iter()
        .filter(|one| one.stands() == Stands::Open)
        .collect();
    match open.as_slice() {
        [] => ended(&checkout, &asked.branch, &ever),
        [one] => still_open(&checkout, one.number),
        _ => Ok(None),
    }
}

fn has_its_work(root: &Path, one: &OfBranch) -> anyhow::Result<bool> {
    for commit in one.commits() {
        if contains(root, HEAD, commit)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_the_branch_of(
    checkout: &Checkout<'_>,
    one: &OfBranch,
    is_at: Option<&str>,
) -> anyhow::Result<bool> {
    let root = checkout.root;
    if is_at == Some(&one.head_ref_oid) {
        return Ok(true);
    }
    if !has_its_work(root, one)? {
        return Ok(false);
    }
    let in_the_base = match one.stands() {
        Stands::Merged => match one.merged_as() {
            Some(merge) => contains(root, HEAD, merge)?,
            None => true,
        },
        Stands::Open | Stands::Closed => {
            let base = format!(
                "refs/remotes/{}/{}",
                checkout.default_branch.remote, one.base_ref_name
            );
            contains(root, &base, &one.head_ref_oid)?
        }
    };
    Ok(!in_the_base)
}

fn ended(
    checkout: &Checkout<'_>,
    branch: &str,
    ever: &[OfBranch],
) -> anyhow::Result<Option<Found>> {
    let is_at = crate::branch::git(checkout.root, &["rev-parse", "--verify", "--quiet", HEAD])?;
    for one in ever {
        if !is_the_branch_of(checkout, one, is_at.as_deref())? {
            continue;
        }
        let base = one_line(&one.base_ref_name);
        let pull_request = format!(
            "Pull request #{} of the branch {branch} ({})",
            one.number, one.url
        );
        let says = match one.stands() {
            Stands::Open => return Ok(None),
            Stands::Merged => format!(
                "{pull_request} was merged, so commits made here will not reach {base}. To begin a new branch: {}",
                begins_a_new_branch(checkout)
            ),
            Stands::Closed => format!(
                "{pull_request} was closed without a merge, so commits made here will not reach {base} unless it is opened again or another one is opened."
            ),
        };
        return Ok(Some(Found {
            number: one.number,
            news: News::ItEnded(Item {
                id: format!("{:?} {}", one.stands(), one.head_ref_oid),
                says,
                is_still_the_authors_turn: false,
            }),
        }));
    }
    Ok(None)
}

fn begins_a_new_branch(checkout: &Checkout<'_>) -> String {
    let (remote, name) = (
        &checkout.default_branch.remote,
        &checkout.default_branch.name,
    );
    let fetch = ["git", "fetch", remote, name].map(String::from);
    let from = format!("{remote}/{name}");
    let switch = ["git", "switch", "--no-track", "-c", "NAME", &from].map(String::from);
    format!("{} && {}", shell_join(&fetch), shell_join(&switch))
}

fn once_github_knows(
    checkout: &Checkout<'_>,
    number: u64,
) -> anyhow::Result<Option<(Read, Shown)>> {
    let clock = &checkout.gh.clock;
    for look in 1..=LOOKS_UNTIL_GITHUB_KNOWS {
        let (read, shown) = read_and_judged(checkout.gh, checkout.root, number)?;
        if !read.is_open() {
            return Ok(None);
        }
        let facts = &read.facts;
        let shows_an_old_head = a_push_from_here_replaced(
            checkout.root,
            &facts.head_ref_name,
            &facts.head_ref_oid,
            clock.now(),
        )?;
        let is_the_last = look == LOOKS_UNTIL_GITHUB_KNOWS;
        if !shows_an_old_head && (read.tells_whether_it_conflicts() || is_the_last) {
            return Ok(Some((read, shown)));
        }
        if !is_the_last {
            clock.sleep(LOOK_AGAIN);
        }
    }
    Ok(None)
}

fn still_open(checkout: &Checkout<'_>, number: u64) -> anyhow::Result<Option<Found>> {
    let Some((read, shown)) = once_github_knows(checkout, number)? else {
        return Ok(None);
    };
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let us = PullRequest::read(&gh, checkout, number)?.us;
    let said = everything_said(&gh, checkout, number)?;
    let discussion = Discussion::of(&said, &us);
    let mut items: Vec<Item> = things(&read, &shown, &[], false)
        .into_iter()
        .filter(|thing| {
            matches!(
                thing.what,
                What::CheckFailed | What::Conflict | What::ChangesAsked
            )
        })
        .map(|thing| Item {
            id: format!("{:?} {}", thing.what, thing.id),
            says: with_its_address(&thing.says, thing.url.as_deref()),
            is_still_the_authors_turn: true,
        })
        .collect();
    items.extend(
        discussion
            .open()
            .filter_map(|talk| remark_in(talk, &us, &shown)),
    );
    Ok(Some(Found {
        number,
        news: News::OfAnOpenOne {
            heading: format!(
                "Pull request #{number} of this branch ({}) needs its author, as GitHub had it when this session opened:",
                shown.url
            ),
            items,
        },
    }))
}

fn with_its_address(says: &str, url: Option<&str>) -> String {
    match url {
        Some(url) => format!("{says} {url}"),
        None => says.to_owned(),
    }
}

fn is_ours(remark: &Remark, us: &[Who]) -> bool {
    let author = remark.author.as_ref();
    author.is_some_and(|author| us.contains(&Who::from(author)))
}

fn remark_in(talk: &Talk<'_>, us: &[Who], shown: &Shown) -> Option<Item> {
    let remark = talk
        .remarks
        .iter()
        .rev()
        .find(|remark| !is_ours(remark, us))?;
    let is_the_authors_turn = shown.in_the_way.iter().any(|line| {
        line.way == Way::Thread
            && matches!(line.turn, Turn::Author { .. })
            && talk
                .remarks
                .iter()
                .any(|remark| Some(&remark.url) == line.url.as_ref())
    });
    let is_answered = talk.latest().is_some_and(|latest| is_ours(latest, us));
    if is_answered && !is_the_authors_turn {
        return None;
    }
    let by = remark
        .author
        .as_ref()
        .map_or(SOMEONE, |author| author.login.as_str());
    let place = talk.place.thread().and_then(|thread| {
        let path = one_line(thread.path_if_its_names_are_read.as_ref()?);
        let line = thread.line.map(|line| format!(":{line}"));
        Some(format!(" at {path}{}", line.unwrap_or_default()))
    });
    Some(Item {
        id: format!("{:?} {}", What::Remark, remark.id),
        says: format!(
            "a remark by {by}{}: {}",
            place.unwrap_or_default(),
            remark.url
        ),
        is_still_the_authors_turn: is_the_authors_turn,
    })
}
