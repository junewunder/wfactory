use wf::clap::{ArgMatches, Command};
use wf::{Factory, Hand, SignedDuration, anyhow, json};

use goals::{Goals, Listing, Work};

const EVERY: SignedDuration = SignedDuration::from_mins(30);
const MOST_ISSUES: usize = 5000;
const NEVER_READ: &str = "the issue list was never read: run goals refresh";

pub fn register(factory: Factory) -> Factory {
    factory
        .command(
            Command::new("goals")
                .about("Show which request each issue belongs to, with its units, pull requests and landed commits")
                .subcommand_required(true)
                .subcommand(Command::new("refresh").about("Read the repo's issues from GitHub and keep the list, as the schedule does"))
                .subcommand(Command::new("list").about("Print each goal and its issues, from the list the last refresh kept")),
            run,
        )
        .every("goals", EVERY, |hand| {
            refresh(hand).map(drop).map_err(|error| format!("{error:#}"))
        })
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match matches.subcommand_name() {
        Some("refresh") => {
            let listing = refresh(hand)?;
            let read = listing.issues.len();
            let cut = if listing.complete() {
                ""
            } else {
                ", and stopped at the limit: the list is incomplete"
            };
            hand.show(
                &format!("read {read} issues of {}{cut}", listing.repo),
                &json!({"repo": listing.repo, "issues": read, "complete": listing.complete()}),
            )
        }
        _ => list(hand),
    }
}

fn refresh(hand: &Hand<'_>) -> anyhow::Result<Listing> {
    let root = hand.root()?;
    let repo = (crate::QUEUE.repository)(root).map_err(anyhow::Error::msg)?;
    let listing = Listing::ask(&crate::github(), root, &repo, MOST_ISSUES, hand.now())?;
    listing.keep(hand.state_dir())?;
    Ok(listing)
}

fn list(hand: &Hand<'_>) -> anyhow::Result<()> {
    let Some(listing) = Listing::kept(hand.state_dir())? else {
        anyhow::bail!(NEVER_READ);
    };
    let goals = Goals::of(&listing, &Work::read(hand.state_dir())?);
    hand.show(&goals.human(), &serde_json::to_value(&goals)?)
}
