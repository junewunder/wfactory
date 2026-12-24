mod hold;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::PathBuf;

use lane::IssueListing;
use mining::{Checkout, NamedUnit, is_in_flight};
use serde::Serialize;
use store::Store;
use tracker::Exemption;
use wf::anyhow;
use wf::clap::{Arg, ArgMatches, Command};
use wf::{
    DATABASE_FILE, Factory, Hand, Issue, IssueQueue, Issues, NOT_THE_FACTORYS_WORDS,
    OpenPullRequest, SignedDuration, Unit, UnitState, issue_key, json,
};

pub use hold::holds;

const MOST_IN_DEMAND: usize = 10;
const BETWEEN_WORDS: &str = "`'\"“”‘’()[],;:|#—–";
const HOLD: &str = "hold";
const ON: &str = "on";
const OFF: &str = "off";
const HELD_WATCH: &str = "held-watch";
const WATCH_EVERY: SignedDuration = SignedDuration::from_mins(5);
const NONE_SHARED: &str = "No waiting issue names a file that a unit in flight has changed.";

pub fn register(factory: Factory) -> Factory {
    factory.every(HELD_WATCH, WATCH_EVERY, hold::watch).command(
        Command::new("overlap")
            .about("List the waiting issues that name files a unit in flight has changed, or switch holding them back on or off")
            .arg(
                Arg::new(HOLD)
                    .long(HOLD)
                    .value_name("on|off")
                    .value_parser([ON, OFF])
                    .help("Switch whether lanes hold such issues back, and list nothing. It is off until switched on, and stays as set for every lane of this state directory"),
            )
            .after_help("Compares each listed issue that no unit has taken with every claimed, waiting, ready or landing unit, uncommitted work included. A unit another machine works counts through its open pull request, by the branch as last fetched here, and is named by that pull request. An issue names a file by its whole path from the top of the repo, as it stands at the last fetched tip of the default branch. A directory stands for the files under it: write it with a slash, as in docs/ or crates/lane, or alone in backquotes. The list alone holds nothing back.\n\nWith --hold on, lanes pass over an issue while at least half of the existing files it names are being changed in flight, and status says which units or pull requests and which files it waits on. The hold lifts when those units land or stop, or their pull requests are merged or closed. When it would leave a lane nothing to take, the issue with the smallest share of such files is let through. A take by key passes the hold, and so does an issue exempted with tracker exempt, which lanes then take by its priority while the rest stay held; those are listed here last, with who exempted them and why. Once the unit first in line, with a priority above 0, has been held for more than an hour, news says so."),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    if let Some(asked) = matches.get_one::<String>(HOLD) {
        return hold::switch(hand, asked == ON);
    }
    let Listed {
        root,
        repo,
        store,
        listing,
    } = Listed::under(&crate::QUEUE, hand)?;
    let units = hand.tracker().list(None)?;

    let exempt = tracker::exemptions(store.sql()?)?
        .into_iter()
        .map(|exemption| titled(exemption, &repo, &listing))
        .collect();
    let listing_cut = !listing.complete;
    let taken: BTreeSet<&str> = units
        .iter()
        .filter(|unit| unit.state != UnitState::Queued)
        .filter_map(|unit| unit.key.as_deref())
        .collect();
    let elsewhere = on_another_machine(&store, &repo, &units, &listing.pull_requests)?;
    let (left_out, waiting): (Vec<Issue>, Vec<Issue>) = listing
        .open
        .into_iter()
        .filter(|issue| {
            !taken.contains(issue_key(&repo, issue.number).as_str())
                && !elsewhere.iter().any(|taken| taken.issue == issue.number)
        })
        .partition(|issue| {
            listing
                .factory_holds
                .get(&issue.number)
                .is_some_and(|why| why == NOT_THE_FACTORYS_WORDS)
        });

    let checkout = Checkout::at(&root, hand.state_dir())?;
    let in_flight = InFlight::read(&checkout, &store, &units, &elsewhere);
    let report = Report {
        left_out: left_out.len(),
        listing_cut,
        unread: in_flight.unread,
        holding: hold::is_on(hand.state_dir()),
        exempt,
        ..Report::of(&waiting, &in_flight.changed, &checkout.files_at_tip()?)
    };
    hand.show(&report.words(), &json!(report))
}

struct Listed {
    root: PathBuf,
    repo: String,
    store: Store,
    listing: IssueListing,
}

impl Listed {
    fn under(queue: &IssueQueue, hand: &Hand<'_>) -> anyhow::Result<Listed> {
        let root = hand.root()?.to_path_buf();
        let repo = (queue.repository)(&root).map_err(anyhow::Error::msg)?;
        let store = Store::open(&hand.state_dir().join(DATABASE_FILE), uuid::Uuid::nil())?;
        let listing = queue.listing(
            &Issues::new(&crate::github(), &root, &repo),
            &store,
            hand.now(),
        )?;
        Ok(Listed {
            root,
            repo,
            store,
            listing,
        })
    }
}

fn by_another_account(listing: &IssueListing, issue: &Issue) -> bool {
    listing
        .factory_holds
        .get(&issue.number)
        .is_some_and(|why| why == NOT_THE_FACTORYS_WORDS)
}

fn titled(exemption: Exemption, repo: &str, listing: &IssueListing) -> Exemption {
    let of_the_issue = || {
        let issue = listing
            .open
            .iter()
            .find(|issue| issue_key(repo, issue.number) == exemption.key)?;
        (!by_another_account(listing, issue)).then(|| issue.title.clone())
    };
    Exemption {
        title: exemption.title.clone().or_else(of_the_issue),
        ..exemption
    }
}

#[derive(Debug, Clone, Serialize)]
struct NamedPullRequest {
    title: Option<String>,
    issue: u64,
    pull_request: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum UnitSeen {
    Here(NamedUnit),
    Elsewhere(NamedPullRequest),
}

impl UnitSeen {
    fn human(&self) -> String {
        match self {
            UnitSeen::Here(unit) => unit.human(),
            UnitSeen::Elsewhere(NamedPullRequest {
                title: Some(title),
                issue,
                pull_request,
            }) => format!("pull request #{pull_request} for {title} (#{issue})"),
            UnitSeen::Elsewhere(NamedPullRequest {
                title: None,
                issue,
                pull_request,
            }) => format!("pull request #{pull_request} for issue #{issue}"),
        }
    }
}

#[derive(Debug, Serialize)]
struct Unread {
    #[serde(flatten)]
    unit: UnitSeen,
    why: String,
}

impl Unread {
    fn human(&self) -> String {
        format!(
            "Not compared: {}, since its changes could not be read: {}",
            self.unit.human(),
            self.why
        )
    }
}

fn on_another_machine<'p>(
    store: &Store,
    repo: &str,
    units: &[Unit],
    pull_requests: &'p [OpenPullRequest],
) -> anyhow::Result<Vec<&'p OpenPullRequest>> {
    let mut of_this_machine = BTreeSet::new();
    for pull_request in pull_requests {
        let key = issue_key(repo, pull_request.issue);
        for unit in units
            .iter()
            .filter(|unit| unit.key.as_deref() == Some(&key))
        {
            if is_in_flight(unit)
                || tracker::recorded_pull_requests(store.sql()?, unit.id)?
                    .contains(&pull_request.number)
            {
                of_this_machine.insert(pull_request.number);
            }
        }
    }
    Ok(pull_requests
        .iter()
        .filter(|pull_request| !of_this_machine.contains(&pull_request.number))
        .collect())
}

struct InFlight {
    changed: Vec<(UnitSeen, BTreeSet<String>)>,
    unread: Vec<Unread>,
}

impl InFlight {
    fn read(
        checkout: &Checkout,
        store: &Store,
        units: &[Unit],
        elsewhere: &[&OpenPullRequest],
    ) -> InFlight {
        let mut in_flight = InFlight {
            changed: Vec::new(),
            unread: Vec::new(),
        };
        for unit in units.iter().filter(|unit| is_in_flight(unit)) {
            in_flight.add(
                UnitSeen::Here(NamedUnit::of(unit)),
                checkout.changed_by(store, unit),
            );
        }
        let mut seen = BTreeSet::new();
        for pull_request in elsewhere {
            if seen.insert(pull_request.number) {
                in_flight.add(
                    UnitSeen::Elsewhere(NamedPullRequest {
                        title: pull_request.issue_title.clone(),
                        issue: pull_request.issue,
                        pull_request: pull_request.number,
                    }),
                    checkout.changed_on_fetched(&pull_request.branch),
                );
            }
        }
        in_flight
    }

    fn add(&mut self, unit: UnitSeen, changed: anyhow::Result<BTreeSet<String>>) {
        match changed {
            Ok(files) => self.changed.push((unit, files)),
            Err(why) => self.unread.push(Unread {
                unit,
                why: format!("{why:#}"),
            }),
        }
    }
}

#[derive(Debug, Serialize)]
struct SharedFile {
    path: String,
    units: Vec<UnitSeen>,
}

#[derive(Debug, Serialize)]
struct Overlapping {
    title: String,
    number: u64,
    files: Vec<SharedFile>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Demand {
    path: String,
    issues: usize,
    units: usize,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    issues: Vec<Overlapping>,
    left_out: usize,
    listing_cut: bool,
    unread: Vec<Unread>,
    most_in_demand: Vec<Demand>,
    holding: bool,
    exempt: Vec<Exemption>,
}

impl Report {
    fn of(
        waiting: &[Issue],
        in_flight: &[(UnitSeen, BTreeSet<String>)],
        at_tip: &BTreeSet<String>,
    ) -> Report {
        let mut changed_by = BTreeMap::<&str, Vec<UnitSeen>>::new();
        for (unit, files) in in_flight {
            for file in files {
                changed_by.entry(file).or_default().push(unit.clone());
            }
        }
        let mut demand = BTreeMap::<String, Demand>::new();
        let mut issues = Vec::new();
        for issue in waiting {
            let files: Vec<SharedFile> = files_named_in(&issue.body, at_tip)
                .into_iter()
                .filter_map(|path| {
                    Some(SharedFile {
                        path: path.to_owned(),
                        units: changed_by.get(path)?.clone(),
                    })
                })
                .collect();
            if files.is_empty() {
                continue;
            }
            for file in &files {
                demand
                    .entry(file.path.clone())
                    .or_insert_with(|| Demand {
                        path: file.path.clone(),
                        issues: 0,
                        units: file.units.len(),
                    })
                    .issues += 1;
            }
            issues.push(Overlapping {
                title: issue.title.clone(),
                number: issue.number,
                files,
            });
        }
        let mut most_in_demand: Vec<Demand> = demand.into_values().collect();
        most_in_demand.sort_by_key(|file| Reverse(file.issues + file.units));
        most_in_demand.truncate(MOST_IN_DEMAND);
        Report {
            issues,
            most_in_demand,
            ..Report::default()
        }
    }

    fn words(&self) -> String {
        let mut lines = Vec::new();
        if self.issues.is_empty() {
            lines.push(NONE_SHARED.to_owned());
        }
        for issue in &self.issues {
            lines.push(format!("{} (#{})", issue.title, issue.number));
            for file in &issue.files {
                let units: Vec<String> = file.units.iter().map(UnitSeen::human).collect();
                lines.push(format!("  - {}: {}", file.path, units.join(", ")));
            }
        }
        if self.left_out > 0 {
            lines.push(format!(
                "Not compared: {}, since another account wrote or last edited the text",
                counted(self.left_out, "issue")
            ));
        }
        if self.listing_cut {
            lines.push(format!(
                "Not compared: the newest issues, since the listing stopped at its limit of {} pages of {}",
                lane::ISSUE_PAGES_LIMIT,
                lane::ISSUE_LIST_LIMIT
            ));
        }
        lines.extend(self.unread.iter().map(Unread::human));
        if !self.most_in_demand.is_empty() {
            lines.push(String::from("Files most in demand"));
        }
        for file in &self.most_in_demand {
            lines.push(format!(
                "  - {}: {}, {} in flight",
                file.path,
                counted(file.issues, "waiting issue"),
                counted(file.units, "unit")
            ));
        }
        if self.holding {
            lines.push(hold::SWITCHED_ON.to_owned());
        }
        if !self.exempt.is_empty() {
            lines.push(String::from("Exempt from holding"));
        }
        lines.extend(self.exempt.iter().map(exempt_line));
        lines.join("\n")
    }
}

fn exempt_line(exemption: &Exemption) -> String {
    let Exemption {
        key,
        unit,
        title,
        by,
        at,
        why,
    } = exemption;
    let unit = unit.map_or_else(
        || String::from("no unit yet"),
        |unit| format!("unit {unit}"),
    );
    let title = title.as_deref().unwrap_or("Title not known");
    format!("  - {title} ({key}, {unit}): by {by} at {at}: {why}")
}

fn counted(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        more => format!("{more} {what}s"),
    }
}

fn files_named_in<'t>(body: &str, at_tip: &'t BTreeSet<String>) -> BTreeSet<&'t str> {
    let mut named = BTreeSet::new();
    for word in body.split(|c: char| c.is_whitespace() || BETWEEN_WORDS.contains(c)) {
        let word = word
            .trim_start_matches(['*', '<', '~'])
            .trim_end_matches(['*', '>', '~', '.', '…', '!', '?']);
        let word = word.strip_prefix("./").unwrap_or(word);
        if let Some(file) = at_tip.get(word) {
            named.insert(file.as_str());
            continue;
        }
        let directory = word.trim_end_matches('/');
        let meant_as_one = word.contains('/') || body.contains(&format!("`{word}`"));
        if directory.is_empty() || !meant_as_one {
            continue;
        }
        let under = format!("{directory}/");
        named.extend(
            at_tip
                .range::<str, _>((Bound::Included(under.as_str()), Bound::Unbounded))
                .take_while(|file| file.starts_with(&under))
                .map(String::as_str),
        );
    }
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_names_files_by_whole_path_and_directories_only_when_meant_as_one() {
        let at_tip: BTreeSet<String> = [
            ".github/ci.yml",
            "Cargo.toml",
            "crates/one/src/main.rs",
            "crates/one/src/part.rs",
            "crates/one_more/src/main.rs",
            "docs/guide.md",
        ]
        .map(String::from)
        .into();
        let one = ["crates/one/src/main.rs", "crates/one/src/part.rs"];
        for (body, named) in [
            ("See `crates/one/src/main.rs`.", &one[..1]),
            ("See crates/one/src/main.rs:12, then stop.", &one[..1]),
            ("[main](./crates/one/src/main.rs#L3)", &one[..1]),
            ("**crates/one/src/main.rs**\r\n", &one[..1]),
            ("Fix main.rs and src/main.rs.", &[]),
            ("Add crates/one/src/new.rs.", &[]),
            ("Both of crates/one", &one),
            ("Both of `crates/one/`", &one),
            ("All in crates/one/*", &one),
            ("Any crates/<name>/src or crates/{one,two}/src", &[]),
            ("The docs say so.", &[]),
            ("The `docs` say so.", &["docs/guide.md"]),
            ("Under docs/ too.", &["docs/guide.md"]),
            (
                "Cargo.toml and .github/ci.yml",
                &[".github/ci.yml", "Cargo.toml"],
            ),
            ("/ ./ ` ` //", &[]),
        ] {
            let found: Vec<&str> = files_named_in(body, &at_tip).into_iter().collect();
            assert_eq!(found, named, "{body:?}");
        }
    }
}
