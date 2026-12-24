use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::Error;

const READ_THE_SOURCE: &str = include_str!("functions.py");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Reason {
    Class,
    Decorated {
        with: String,
        line: usize,
    },
    Generator {
        line: usize,
    },
    Coroutine,
    Partial {
        written: String,
    },
    Value,
    OtherNameFor {
        name: String,
    },
    BoundOnlySometimes {
        line: usize,
    },
    BoundMoreThanOnce {
        lines: Vec<usize>,
    },
    NotBound {
        line: usize,
    },
    BindsUnreadNames {
        by: String,
        line: usize,
        written: String,
    },
    NoSource {
        file: String,
    },
    ChangedWhileRunning {
        by: String,
        line: usize,
    },
    ChangesItsDefault {
        parameter: String,
        line: usize,
    },
    SetsAnAttribute {
        written: String,
        line: usize,
    },
    NotUnderstood {
        written: String,
        line: usize,
    },
    CallsUnportable {
        name: String,
    },
    ReadsUnsettled {
        name: String,
    },
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Class => write!(f, "it is a class, and a port is one function"),
            Reason::Decorated { with, line } => write!(
                f,
                "line {line} decorates it with {}, which can change what it does",
                on_one_line(with)
            ),
            Reason::Generator { line } => write!(
                f,
                "it gives a generator at line {line}, and a port gives one answer"
            ),
            Reason::Coroutine => write!(f, "it is async, and a port is called and answers at once"),
            Reason::Partial { written } => write!(
                f,
                "it is bound to {} and has no definition of its own",
                on_one_line(written)
            ),
            Reason::Value => write!(f, "it is bound to a value and defines no function"),
            Reason::OtherNameFor { name } => write!(f, "it is another name for {name}"),
            Reason::BoundOnlySometimes { line } => {
                write!(f, "whether it is bound depends on how line {line} runs")
            }
            Reason::BoundMoreThanOnce { lines } => {
                let lines: Vec<String> = lines.iter().map(usize::to_string).collect();
                write!(
                    f,
                    "it is bound more than once, at lines {}",
                    lines.join(", ")
                )
            }
            Reason::NotBound { line } => {
                write!(
                    f,
                    "line {line} names it, and no source read here defines it"
                )
            }
            Reason::BindsUnreadNames { by, line, written } => write!(
                f,
                "line {line} of {by} can bind or export names that only running it shows: {}",
                on_one_line(written)
            ),
            Reason::NoSource { file } => write!(f, "{file} is compiled and has no source to read"),
            Reason::ChangedWhileRunning { by, line } => {
                write!(f, "line {line} of {by} can change it after it is bound")
            }
            Reason::ChangesItsDefault { parameter, line } => write!(
                f,
                "line {line} can change the default of {parameter}, which Python makes once and keeps from call to call"
            ),
            Reason::SetsAnAttribute { written, line } => write!(
                f,
                "line {line} sets {}, an attribute of something not bound inside the function",
                on_one_line(written)
            ),
            Reason::NotUnderstood { written, line } => {
                write!(f, "not understood at line {line}: {}", on_one_line(written))
            }
            Reason::CallsUnportable { name } => {
                write!(f, "it calls {name}, which cannot be ported")
            }
            Reason::ReadsUnsettled { name } => {
                write!(
                    f,
                    "it reads {name}, whose value is not settled by the source"
                )
            }
        }
    }
}

fn on_one_line(written: &str) -> String {
    const MOST: usize = 100;
    let line = written.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Raise {
    pub line: usize,
    pub column: usize,
    pub exception: Option<String>,
    pub written: String,
}

impl fmt::Display for Raise {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.exception {
            Some(exception) => write!(f, "raises {exception} at line {}", self.line),
            None => write!(
                f,
                "raises at line {}, with an exception the source does not name: {}",
                self.line,
                on_one_line(&self.written)
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Listed {
    pub name: String,
    pub public: bool,
    pub file: String,
    pub line: usize,
    pub signature: String,
    pub calls: Vec<String>,
    pub reads: Vec<String>,
    pub raises: Vec<Raise>,
    pub reasons: Vec<Reason>,
}

#[derive(Serialize)]
struct Explained<'reason> {
    #[serde(flatten)]
    reason: &'reason Reason,
    says: String,
}

impl Serialize for Listed {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Shown<'listed> {
            name: &'listed str,
            public: bool,
            file: &'listed str,
            line: usize,
            signature: &'listed str,
            calls: &'listed [String],
            reads: &'listed [String],
            raises: &'listed [Raise],
            portable: bool,
            reasons: Vec<Explained<'listed>>,
        }
        Shown {
            name: &self.name,
            public: self.public,
            file: &self.file,
            line: self.line,
            signature: &self.signature,
            calls: &self.calls,
            reads: &self.reads,
            raises: &self.raises,
            portable: self.portable(),
            reasons: self
                .reasons
                .iter()
                .map(|reason| Explained {
                    reason,
                    says: reason.to_string(),
                })
                .collect(),
        }
        .serialize(serializer)
    }
}

impl Listed {
    pub fn portable(&self) -> bool {
        self.reasons.is_empty()
    }

    fn unsettled(&self) -> bool {
        self.reasons.iter().any(|reason| *reason != Reason::Value)
    }

    fn needs(&self) -> impl Iterator<Item = &String> {
        self.calls.iter().chain(&self.reads)
    }

    fn blocked_by(&self, known: &BTreeMap<String, Listed>) -> Vec<Reason> {
        if matches!(self.reasons.as_slice(), [Reason::OtherNameFor { .. }]) {
            return Vec::new();
        }
        let calls = self
            .calls
            .iter()
            .filter(|name| known.get(*name).is_some_and(|needed| !needed.portable()))
            .map(|name| Reason::CallsUnportable { name: name.clone() });
        let reads = self
            .reads
            .iter()
            .filter(|name| known.get(*name).is_some_and(Listed::unsettled))
            .map(|name| Reason::ReadsUnsettled { name: name.clone() });
        calls.chain(reads).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub groups: Vec<Vec<Listed>>,
}

impl Listing {
    pub fn of(library: &Path, python: &Path) -> Result<Listing, Error> {
        Listing::of_package(library, None, python)
    }

    pub fn of_package(
        library: &Path,
        package: Option<&Path>,
        python: &Path,
    ) -> Result<Listing, Error> {
        let read = Command::new(python)
            .args(["-I", "-B", "-X", "utf8", "-c", READ_THE_SOURCE])
            .arg(library)
            .args(package)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{}: {error}", python.display()))?;
        if !read.status.success() {
            return Err(format!(
                "cannot list the functions in {}: {}",
                library.display(),
                String::from_utf8_lossy(&read.stderr).trim()
            )
            .into());
        }
        Ok(Listing::callees_first(serde_json::from_slice(
            &read.stdout,
        )?))
    }

    pub fn callees_first(listed: Vec<Listed>) -> Listing {
        let mut settled = BTreeMap::new();
        let groups = Groups::of(&listed);
        let mut waiting: Vec<Option<Listed>> = listed.into_iter().map(Some).collect();
        let groups = groups
            .into_iter()
            .map(|group| {
                let mut members: Vec<Listed> = group
                    .into_iter()
                    .filter_map(|index| waiting.get_mut(index).and_then(Option::take))
                    .collect();
                block_from_outside(&mut members, &settled);
                block_from_within(&mut members);
                for member in &members {
                    settled.insert(member.name.clone(), member.clone());
                }
                members
            })
            .collect();
        Listing { groups }
    }

    pub fn names(&self) -> impl Iterator<Item = &Listed> {
        self.groups.iter().flatten()
    }
}

fn block_from_outside(members: &mut [Listed], settled: &BTreeMap<String, Listed>) {
    for member in members {
        let blocked = member.blocked_by(settled);
        member.reasons.extend(blocked);
    }
}

fn block_from_within(members: &mut [Listed]) {
    loop {
        let known: BTreeMap<String, Listed> = members
            .iter()
            .map(|member| (member.name.clone(), member.clone()))
            .collect();
        let mut changed = false;
        for member in members.iter_mut().filter(|member| !member.unsettled()) {
            let blocked = member.blocked_by(&known);
            changed |= !blocked.is_empty();
            member.reasons.extend(blocked);
        }
        if !changed {
            return;
        }
    }
}

struct Groups<'listed> {
    listed: &'listed [Listed],
    places: BTreeMap<&'listed str, usize>,
    met: BTreeMap<usize, usize>,
    open: Vec<usize>,
    done: BTreeSet<usize>,
    groups: Vec<Vec<usize>>,
}

impl Groups<'_> {
    fn of(listed: &[Listed]) -> Vec<Vec<usize>> {
        let mut groups = Groups {
            listed,
            places: listed
                .iter()
                .enumerate()
                .map(|(place, listed)| (listed.name.as_str(), place))
                .collect(),
            met: BTreeMap::new(),
            open: Vec::new(),
            done: BTreeSet::new(),
            groups: Vec::new(),
        };
        for place in 0..listed.len() {
            if !groups.met.contains_key(&place) {
                groups.follow(place);
            }
        }
        groups.groups
    }

    fn follow(&mut self, place: usize) -> usize {
        let order = self.met.len();
        self.met.insert(place, order);
        self.open.push(place);
        let mut earliest = order;
        let needed: Vec<usize> = self
            .listed
            .get(place)
            .into_iter()
            .flat_map(Listed::needs)
            .filter_map(|name| self.places.get(name.as_str()).copied())
            .collect();
        for next in needed {
            match self.met.get(&next) {
                None => earliest = earliest.min(self.follow(next)),
                Some(met) if !self.done.contains(&next) => earliest = earliest.min(*met),
                Some(_) => {}
            }
        }
        if earliest == order {
            let start = self.open.iter().position(|open| *open == place);
            let mut group = self.open.split_off(start.unwrap_or(0));
            group.sort_unstable();
            self.done.extend(&group);
            self.groups.push(group);
        }
        earliest
    }
}

impl fmt::Display for Listing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for group in &self.groups {
            for listed in group {
                let others: Vec<&str> = group
                    .iter()
                    .map(|other| other.name.as_str())
                    .filter(|other| *other != listed.name)
                    .collect();
                write_listed(f, listed, &others)?;
            }
        }
        let portable = self.names().filter(|listed| listed.portable()).count();
        write!(
            f,
            "\n{portable} of {} names can be ported",
            self.names().count()
        )
    }
}

fn write_listed(f: &mut fmt::Formatter<'_>, listed: &Listed, others: &[&str]) -> fmt::Result {
    let private = if listed.public {
        ""
    } else {
        ", private and listed because a listed name needs it"
    };
    writeln!(f, "{}", listed.name)?;
    writeln!(f, "  {}", on_one_line(&listed.signature))?;
    writeln!(f, "  {}:{}{private}", listed.file, listed.line)?;
    if !others.is_empty() {
        writeln!(
            f,
            "  one group with {}: each needs the others",
            others.join(", ")
        )?;
    }
    for (verb, names) in [("calls", &listed.calls), ("reads", &listed.reads)] {
        if !names.is_empty() {
            writeln!(f, "  {verb} {}", names.join(", "))?;
        }
    }
    for raise in &listed.raises {
        writeln!(f, "  {raise}")?;
    }
    if listed.portable() {
        return writeln!(f, "  can be ported");
    }
    for reason in &listed.reasons {
        writeln!(f, "  cannot be ported: {reason}")?;
    }
    Ok(())
}
