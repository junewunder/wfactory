use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;
use wf::report::shell::Ran;
use wf::shell_join;

use super::given::{Given, PATHS_FROM_A_FILE, is_filled_in};
use crate::git_words::{OFFERED_AT_MOST, line_naming, subcommand};

const A_BRANCH: &str = "BRANCH";
const A_REVISION: &str = "REVISION";
const HEAD: [&str; 2] = ["HEAD", "@"];
const PLACES_TRIED: std::ops::Range<usize> = 2..100;

pub struct Switching {
    to: Option<String>,
    start: Option<String>,
    makes: Option<&'static str>,
    detaches: bool,
}

impl Switching {
    pub fn of(ran: &Ran, to: Option<&str>) -> Option<Switching> {
        let (name, args) = subcommand(&ran.args)?;
        let mut switching = Switching {
            to: to.map(str::to_owned),
            start: None,
            makes: None,
            detaches: false,
        };
        if name == "stash" {
            switching.makes = Some("-b");
            return (args.first()? == "branch").then_some(switching);
        }
        let given = Given::to(name, args);
        let mut operands = given.operands.clone();
        let after = given.after_the_dashes.unwrap_or_default();
        if to.is_none() && !after.is_empty() {
            return None;
        }
        operands.extend(after.iter().map(String::as_str));
        let (creates, moves) = match name {
            "switch" => (["c", "create", "orphan"], ["C", "force-create"]),
            _ => (["b", "orphan", "orphan"], ["B", "B"]),
        };
        for (names, makes) in [(&creates[..], "-b"), (&moves[..], "-B")] {
            if given.has(names) {
                switching.makes = Some(makes);
                let new = given.value_of(names).map(str::to_owned);
                switching.to = switching.to.or(new);
            }
        }
        switching.detaches = given.has(&["d", "detach"]);
        match (name, to) {
            ("switch", _) | ("checkout", Some(_)) => {}
            ("checkout", None) if switching.makes.is_some() => {}
            ("checkout", None) if operands.len() == 1 && !given.has(&[PATHS_FROM_A_FILE]) => {}
            _ => return None,
        }
        if switching.makes.is_some() {
            switching.start = operands.first().map(|start| or_a_revision(start));
        } else if switching.to.is_none() {
            switching.to = operands.first().map(|name| (*name).to_owned());
        }
        Some(switching)
    }

    pub fn moves_even_to_the_same(&self) -> bool {
        self.makes.is_some() || self.detaches
    }

    pub fn in_a_new_work_tree(&self, tree: &WorkTree, elsewhere: Option<&Path>) -> String {
        let to = self
            .to
            .as_deref()
            .filter(|to| !is_filled_in(to))
            .unwrap_or(A_BRANCH);
        let mut words = vec![String::from("git")];
        if let Some(tree) = elsewhere {
            words.extend([String::from("-C"), tree.display().to_string()]);
        }
        words.extend(["worktree", "add"].map(str::to_owned));
        if let Some(makes) = self.makes {
            words.extend([makes.to_owned(), to.to_owned()]);
        } else if self.detaches {
            words.push(String::from("--detach"));
        }
        words.push(free_place_beside(tree.folder(), to).display().to_string());
        if self.makes.is_none() {
            words.push(to.to_owned());
        } else {
            words.extend(self.start.clone());
        }
        shell_join(&words)
    }
}

fn free_place_beside(top: &Path, to: &str) -> PathBuf {
    let name: String = to
        .chars()
        .map(|letter| match letter {
            letter if letter.is_alphanumeric() => letter,
            '.' | '_' => letter,
            _ => '-',
        })
        .collect();
    let checkout = top.file_name().unwrap_or_default().to_string_lossy();
    let place = top.with_file_name(format!("{checkout}-{name}"));
    if !place.exists() {
        return place;
    }
    PLACES_TRIED
        .map(|nth| top.with_file_name(format!("{checkout}-{name}-{nth}")))
        .find(|place| !place.exists())
        .unwrap_or(place)
}

fn or_a_revision(named: &str) -> String {
    let named = if is_filled_in(named) {
        A_REVISION
    } else {
        named
    };
    named.to_owned()
}

pub struct OwnFiles<'a> {
    pub all: &'a [PathBuf],
    pub to_stage_first: &'a BTreeSet<PathBuf>,
}

pub fn for_files(
    ran: &Ran,
    tree: &WorkTree,
    elsewhere: Option<&Path>,
    own: &OwnFiles<'_>,
) -> String {
    let does = the_same_without_its_paths(ran, tree);
    let does: Vec<&str> = does.iter().map(String::as_str).collect();
    let files: Vec<&Path> = own
        .all
        .iter()
        .take(OFFERED_AT_MOST)
        .map(PathBuf::as_path)
        .collect();
    let to_stage: Vec<&Path> = files
        .iter()
        .copied()
        .filter(|file| own.to_stage_first.contains(*file))
        .collect();
    let mut line = line_naming(elsewhere, &does, &files);
    if !to_stage.is_empty() {
        line = format!("{} && {line}", line_naming(elsewhere, &["add"], &to_stage));
    }
    if own.all.len() > OFFERED_AT_MOST {
        format!(
            "Name only this session's own {} files, starting with: `{line}`.",
            own.all.len()
        )
    } else {
        format!("For this session's own files only: `{line}`.")
    }
}

fn is_a_revision(tree: &WorkTree, named: &str) -> bool {
    let named = if named == "-" { "@{-1}" } else { named };
    let named = format!("{named}^{{tree}}");
    let asked = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &named,
    ];
    tree.git(&asked, None, None).is_ok()
}

struct Checkout {
    from: Option<String>,
    names_files: bool,
}

fn what_it_checks_out(given: &Given<'_>, tree: &WorkTree) -> Checkout {
    let after = given.after_the_dashes.unwrap_or_default();
    let is_only_for_files = !after.is_empty() || given.has(&[PATHS_FROM_A_FILE]);
    let from = given.operands.first().filter(|first| {
        is_only_for_files
            || given.after_the_dashes.is_some()
            || is_filled_in(first)
            || is_a_revision(tree, first)
    });
    let files_before_the_dashes = given.operands.len() - usize::from(from.is_some());
    Checkout {
        from: from.map(|from| or_a_revision(from)),
        names_files: is_only_for_files || files_before_the_dashes > 0,
    }
}

fn stash_words(args: &[String]) -> (&[String], bool) {
    match args.split_first() {
        Some((first, rest)) if first == "push" || first == "save" => (rest, first == "save"),
        _ => (args, false),
    }
}

pub fn takes_only_staged(ran: &Ran) -> bool {
    subcommand(&ran.args).is_some_and(|(name, args)| match name {
        "stash" => Given::to(name, stash_words(args).0).has(&["S", "staged"]),
        "reset" => Given::to(name, args).has(&["merge"]),
        _ => false,
    })
}

pub fn takes_untracked(ran: &Ran) -> bool {
    subcommand(&ran.args).is_some_and(|(name, args)| {
        name == "stash"
            && Given::to(name, stash_words(args).0).has(&["u", "include-untracked", "a", "all"])
    })
}

pub fn takes_ignored(ran: &Ran) -> bool {
    subcommand(&ran.args)
        .is_some_and(|(name, args)| name == "clean" && Given::to(name, args).has(&["x", "X"]))
}

pub fn is_a_hard_reset(ran: &Ran) -> bool {
    subcommand(&ran.args)
        .is_some_and(|(name, args)| name == "reset" && Given::to(name, args).has(&["hard"]))
}

pub fn paths_whose_staged_files_it_takes(ran: &Ran, tree: &WorkTree) -> Option<Vec<String>> {
    let (name, args) = subcommand(&ran.args)?;
    let (args, is_a_save) = match name {
        "stash" => stash_words(args),
        _ => (args, false),
    };
    let given = Given::to(name, args);
    let whole = Some(Vec::new());
    match name {
        "stash" if given.has(&["k", "keep-index"]) => None,
        "stash" if is_a_save => whole,
        "stash" | "rm" => Some(given.paths()),
        "restore" => {
            (given.has(&["S", "staged"]) && given.has(&["W", "worktree"])).then(|| given.paths())
        }
        "checkout" if what_it_checks_out(&given, tree).names_files => None,
        "reset" | "checkout" | "switch" => whole,
        _ => None,
    }
}

fn the_same_without_its_paths(ran: &Ran, tree: &WorkTree) -> Vec<String> {
    let restores_all = |from: Option<&str>| {
        let mut same = vec![String::from("restore")];
        if let Some(from) = from.filter(|from| !HEAD.contains(from)) {
            same.push(format!("--source={}", or_a_revision(from)));
        }
        same.extend(["--staged", "--worktree"].map(str::to_owned));
        same
    };
    let Some((name, args)) = subcommand(&ran.args) else {
        return restores_all(None);
    };
    let (args, is_a_save) = match name {
        "stash" => stash_words(args),
        _ => (args, false),
    };
    let given = Given::to(name, args);
    let command = name;
    let mut same = vec![command.to_owned()];
    let mut from = None;
    match name {
        "stash" => same.push(String::from("push")),
        "clean" | "restore" | "rm" => {}
        "checkout" => {
            let checkout = what_it_checks_out(&given, tree);
            if !checkout.names_files {
                return restores_all(None);
            }
            from = checkout.from;
        }
        "reset" => return restores_all(given.operands.first().copied()),
        _ => return restores_all(None),
    }
    let flags = given.flags.iter().filter(|flags| !flags.name_files());
    same.extend(flags.flat_map(|flags| {
        flags.written(|name, value| match (command, name) {
            ("restore", "s" | "source") => or_a_revision(value),
            _ => value.to_owned(),
        })
    }));
    same.extend(from);
    let message = given.paths().join(" ");
    if is_a_save && !message.is_empty() {
        same.extend([String::from("-m"), message]);
    }
    same
}
