mod hold;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};

use serde::Serialize;
use store::Store;
use wf::anyhow::{self, Context, bail};
use wf::clap::{Arg, ArgMatches, Command};
use wf::{
    DATABASE_FILE, Factory, Hand, Issue, Issues, NOT_THE_FACTORYS_WORDS, Unit, UnitId, UnitState,
    issue_key, json,
};

pub use hold::holds;

const MOST_IN_DEMAND: usize = 10;
const BETWEEN_WORDS: &str = "`'\"“”‘’()[],;:|#—–";
const HOLD: &str = "hold";
const ON: &str = "on";
const OFF: &str = "off";
const NONE_SHARED: &str = "No waiting issue names a file that a unit in flight has changed.";

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Command::new("overlap")
            .about("List the waiting issues that name files a unit in flight has changed, or switch holding them back on or off")
            .arg(
                Arg::new(HOLD)
                    .long(HOLD)
                    .value_name("on|off")
                    .value_parser([ON, OFF])
                    .help("Switch whether lanes hold such issues back, and list nothing. It is off until switched on, and stays as set for every lane of this state directory"),
            )
            .after_help("Compares each listed issue that no unit has taken with every claimed, waiting, ready or landing unit, uncommitted work included. An issue names a file by its whole path from the top of the repo, as it stands at the last fetched tip of the default branch. A directory stands for the files under it: write it with a slash, as in docs/ or crates/lane, or alone in backquotes. The list alone holds nothing back.\n\nWith --hold on, lanes pass over an issue while at least half of the existing files it names are being changed in flight, and status says which units and files it waits on. The hold lifts when those units land or stop. When it would leave a lane nothing to take, the issue with the smallest share of such files is let through. A take by key passes the hold."),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    if let Some(asked) = matches.get_one::<String>(HOLD) {
        return hold::switch(hand, asked == ON);
    }
    let root = hand.root()?.to_path_buf();
    let repo = (crate::QUEUE.repository)(&root).map_err(anyhow::Error::msg)?;
    let store = Store::open(&hand.state_dir().join(DATABASE_FILE), uuid::Uuid::nil())?;
    let listing = crate::QUEUE.listing(
        &Issues::new(&crate::github(), &root, &repo),
        &store,
        hand.now(),
    )?;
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
    let in_flight = InFlight::read(&checkout, &store, &units);
    let report = Report {
        left_out: left_out.len(),
        listing_cut,
        unread: in_flight.unread,
        holding: hold::is_on(hand.state_dir()),
        ..Report::of(&waiting, &in_flight.changed, &checkout.files_at_tip()?)
    };
    hand.show(&report.words(), &json!(report))
}

fn is_in_flight(unit: &Unit) -> bool {
    matches!(
        unit.state,
        UnitState::Claimed
            | UnitState::Waiting
            | UnitState::ReadyToLand
            | UnitState::Landing
            | UnitState::Recalling
    )
}

struct InFlight {
    changed: Vec<(NamedUnit, BTreeSet<String>)>,
    unread: Vec<Unread>,
}

impl InFlight {
    fn read(checkout: &Checkout, store: &Store, units: &[Unit]) -> InFlight {
        let mut in_flight = InFlight {
            changed: Vec::new(),
            unread: Vec::new(),
        };
        for unit in units.iter().filter(|unit| is_in_flight(unit)) {
            let named = NamedUnit {
                title: unit.title.clone(),
                unit: unit.id,
            };
            match checkout.changed_by(store, unit) {
                Ok(files) => in_flight.changed.push((named, files)),
                Err(why) => in_flight.unread.push(Unread {
                    unit: named,
                    why: format!("{why:#}"),
                }),
            }
        }
        in_flight
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct NamedUnit {
    title: String,
    unit: UnitId,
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

#[derive(Debug, Serialize)]
struct Unread {
    #[serde(flatten)]
    unit: NamedUnit,
    why: String,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    issues: Vec<Overlapping>,
    left_out: usize,
    listing_cut: bool,
    unread: Vec<Unread>,
    most_in_demand: Vec<Demand>,
    holding: bool,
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
                let units: Vec<String> = file.units.iter().map(NamedUnit::words).collect();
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
        for unread in &self.unread {
            lines.push(format!(
                "Not compared: {}, since its changes could not be read: {}",
                unread.unit.words(),
                unread.why
            ));
        }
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
        lines.join("\n")
    }
}

impl NamedUnit {
    fn words(&self) -> String {
        format!("{} (unit {})", self.title, self.unit)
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

struct Checkout {
    root: PathBuf,
    state_dir: PathBuf,
    remote: String,
    tip: String,
}

impl Checkout {
    fn at(root: &Path, state_dir: &Path) -> anyhow::Result<Checkout> {
        let repo = lane::Repo::new(root);
        let tracking = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
        let tip = commit_at(root, &tracking)?.with_context(|| {
            format!(
                "{tracking} is not in {}: run git fetch {}",
                root.display(),
                repo.remote
            )
        })?;
        Ok(Checkout {
            root: repo.root,
            state_dir: std::path::absolute(state_dir)?,
            remote: repo.remote,
            tip,
        })
    }

    fn files_at_tip(&self) -> anyhow::Result<BTreeSet<String>> {
        files(
            &self.root,
            &[
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                "--full-tree",
                &self.tip,
            ],
        )
    }

    fn changed_by(&self, store: &Store, unit: &Unit) -> anyhow::Result<BTreeSet<String>> {
        let tree = lane::work_tree(&self.state_dir, unit.id, unit.attempt);
        if is_work_tree(&tree) {
            let head = commit_at(&tree, "HEAD")?.context("its work tree has no commit")?;
            let merging = commit_at(&tree, "MERGE_HEAD")?;
            let untracked = files(&tree, &["ls-files", "-z", "--others", "--exclude-standard"])?;
            return self.changed_since_each_start(unit, &head, merging, |start| {
                let mut changed =
                    files(&tree, &["diff", "--name-only", "--no-renames", "-z", start])?;
                changed.extend(untracked.iter().cloned());
                Ok(changed)
            });
        }
        let branch = lane::unit_branch(store, unit.id)?;
        for name in [
            lane::candidate_ref(unit.id, unit.attempt),
            format!("refs/heads/{branch}"),
            format!("refs/remotes/{}/{branch}", self.remote),
        ] {
            if let Some(head) = commit_at(&self.root, &name)? {
                return self.changed_since_each_start(unit, &head, None, |start| {
                    files(
                        &self.root,
                        &["diff", "--name-only", "--no-renames", "-z", start, &head],
                    )
                });
            }
        }
        Ok(BTreeSet::new())
    }

    fn changed_since_each_start(
        &self,
        unit: &Unit,
        head: &str,
        merging: Option<String>,
        changed_since: impl Fn(&str) -> anyhow::Result<BTreeSet<String>>,
    ) -> anyhow::Result<BTreeSet<String>> {
        let met_the_default_branch = git(&self.root, &["merge-base", &self.tip, head])?;
        let mut changed = changed_since(met_the_default_branch.trim())?;
        let started_from = commit_at(&self.root, &lane::start_ref(unit.id))?;
        for start in [started_from, merging].into_iter().flatten() {
            let since = changed_since(&start)?;
            changed.retain(|file| since.contains(file));
        }
        Ok(changed)
    }
}

fn is_work_tree(tree: &Path) -> bool {
    let (Ok(top), Ok(tree)) = (
        git(tree, &["rev-parse", "--show-toplevel"]),
        tree.canonicalize(),
    ) else {
        return false;
    };
    Path::new(top.trim_end())
        .canonicalize()
        .is_ok_and(|top| top == tree)
}

fn commit_at(dir: &Path, name: &str) -> anyhow::Result<Option<String>> {
    let commit = format!("{name}^{{commit}}");
    let ran = ran(dir, &["rev-parse", "--verify", "--quiet", &commit])?;
    Ok(ran
        .status
        .success()
        .then(|| String::from_utf8_lossy(&ran.stdout).trim().to_owned()))
}

fn files(dir: &Path, args: &[&str]) -> anyhow::Result<BTreeSet<String>> {
    Ok(git(dir, args)?
        .split_terminator('\0')
        .map(String::from)
        .collect())
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let ran = ran(dir, args)?;
    if !ran.status.success() {
        bail!(
            "git {} in {} failed: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

fn ran(dir: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
    std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .output()
        .with_context(|| format!("cannot run git in {}", dir.display()))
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
