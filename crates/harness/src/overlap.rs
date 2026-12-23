use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use mining::{Checkout, NamedUnit, Unread, is_in_flight};
use serde::Serialize;
use store::Store;
use wf::anyhow;
use wf::clap::{ArgMatches, Command};
use wf::{
    DATABASE_FILE, Factory, Hand, Issue, Issues, NOT_THE_FACTORYS_WORDS, UnitState, issue_key, json,
};

const MOST_IN_DEMAND: usize = 10;
const BETWEEN_WORDS: &str = "`'\"“”‘’()[],;:|#—–";
const NONE_SHARED: &str = "No waiting issue names a file that a unit in flight has changed.";

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Command::new("overlap")
            .about("List the waiting issues that name files a unit in flight has changed")
            .after_help("Compares each listed issue that no unit has taken with every claimed, waiting or ready unit, uncommitted work included. An issue names a file by its whole path from the top of the repo, as it stands at the last fetched tip of the default branch. A directory stands for the files under it: write it with a slash, as in docs/ or crates/lane, or alone in backquotes. Only reports: it holds nothing back."),
        run,
    )
}

fn run(_: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?.to_path_buf();
    let repo = (crate::QUEUE.repository)(&root).map_err(anyhow::Error::msg)?;
    let store = Store::open(&hand.state_dir().join(DATABASE_FILE), uuid::Uuid::nil())?;
    let listing = crate::QUEUE.listing(&Issues::new(&crate::github(), &root, &repo), &store)?;
    let units = hand.tracker().list(None)?;

    let listing_cut = listing.open.len() >= lane::ISSUE_LIST_LIMIT as usize;
    let taken: BTreeSet<&str> = units
        .iter()
        .filter(|unit| unit.state != UnitState::Queued)
        .filter_map(|unit| unit.key.as_deref())
        .collect();
    let (left_out, waiting): (Vec<Issue>, Vec<Issue>) = listing
        .open
        .into_iter()
        .filter(|issue| !taken.contains(issue_key(&repo, issue.number).as_str()))
        .partition(|issue| {
            listing
                .factory_holds
                .get(&issue.number)
                .is_some_and(|why| why == NOT_THE_FACTORYS_WORDS)
        });

    let checkout = Checkout::at(&root, hand.state_dir())?;
    let mut in_flight = Vec::new();
    let mut unread = Vec::new();
    for unit in units.iter().filter(|unit| is_in_flight(unit)) {
        let named = NamedUnit::of(unit);
        match checkout.changed_by(&store, unit) {
            Ok(files) => in_flight.push((named, files)),
            Err(why) => unread.push(Unread {
                unit: named,
                why: format!("{why:#}"),
            }),
        }
    }
    let report = Report {
        left_out: left_out.len(),
        listing_cut,
        unread,
        ..Report::of(&waiting, &in_flight, &checkout.files_at_tip()?)
    };
    hand.show(&report.words(), &json!(report))
}

#[derive(Debug, Serialize)]
struct SharedFile {
    path: String,
    units: Vec<NamedUnit>,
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
}

impl Report {
    fn of(
        waiting: &[Issue],
        in_flight: &[(NamedUnit, BTreeSet<String>)],
        at_tip: &BTreeSet<String>,
    ) -> Report {
        let mut changed_by = BTreeMap::<&str, Vec<NamedUnit>>::new();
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
                let units: Vec<String> = file.units.iter().map(NamedUnit::human).collect();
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
                "Only the {} oldest issues were listed",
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
        lines.join("\n")
    }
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
