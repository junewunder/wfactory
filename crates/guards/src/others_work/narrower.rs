use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;
use wf::report::shell::Ran;
use wf::shell_join;

use crate::git_words::{OFFERED_AT_MOST, line_naming, subcommand};

const ENDS_THE_FLAGS: &str = "--";
const CREATES: [&str; 4] = ["-c", "-b", "--create", "--orphan"];
const CREATES_OR_MOVES: [&str; 3] = ["-C", "-B", "--force-create"];
const DETACHES: [&str; 2] = ["--detach", "-d"];
const A_BRANCH: &str = "BRANCH";
const FILLED_IN_BY_THE_SHELL: [char; 2] = ['$', '`'];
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
        let mut operands = Vec::new();
        let mut words = args.iter().map(String::as_str);
        while let Some(word) = words.next() {
            let (flag, value) = match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (word, None),
            };
            let makes = if CREATES.contains(&flag) {
                Some("-b")
            } else if CREATES_OR_MOVES.contains(&flag) {
                Some("-B")
            } else {
                None
            };
            if makes.is_some() {
                switching.makes = makes;
                let new = value.or_else(|| words.next());
                switching.to = switching.to.or_else(|| new.map(str::to_owned));
            } else if word == ENDS_THE_FLAGS {
                if to.is_none() && words.next().is_some() {
                    return None;
                }
            } else if word == "-" || !word.starts_with('-') {
                operands.push(word);
            } else {
                switching.detaches |= DETACHES.contains(&word);
            }
        }
        match (name, to) {
            ("switch", _) | ("checkout", Some(_)) => {}
            ("checkout", None) if switching.makes.is_some() || operands.len() == 1 => {}
            _ => return None,
        }
        if switching.makes.is_some() {
            switching.start = operands.first().map(|start| (*start).to_owned());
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
            .filter(|to| !to.contains(FILLED_IN_BY_THE_SHELL))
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

pub fn for_files(ran: &Ran, elsewhere: Option<&Path>, own: &[PathBuf]) -> String {
    let does = the_same_without_its_paths(ran);
    let does: Vec<&str> = does.iter().map(String::as_str).collect();
    let files: Vec<&Path> = own
        .iter()
        .take(OFFERED_AT_MOST)
        .map(PathBuf::as_path)
        .collect();
    let line = line_naming(elsewhere, &does, &files);
    if own.len() > OFFERED_AT_MOST {
        format!(
            "Name only this session's own {} files, starting with: `{line}`.",
            own.len()
        )
    } else {
        format!("For this session's own files only: `{line}`.")
    }
}

fn takes_a_value(name: &str) -> &'static [&'static str] {
    match name {
        "stash" => &["-m", "--message"],
        "clean" => &["-e", "--exclude"],
        "restore" => &["-s", "--source", "--conflict"],
        _ => &[],
    }
}

fn the_same_without_its_paths(ran: &Ran) -> Vec<String> {
    let restores_all = || ["restore", "--staged", "--worktree"].map(str::to_owned);
    let Some((name, args)) = subcommand(&ran.args) else {
        return restores_all().into();
    };
    let has_dashes = args.iter().any(|word| word == ENDS_THE_FLAGS);
    let (mut same, args) = match name {
        "stash" => (
            vec![String::from("stash"), String::from("push")],
            args.strip_prefix(&[String::from("push")]).unwrap_or(args),
        ),
        "clean" | "restore" | "rm" => (vec![name.to_owned()], args),
        "checkout" if has_dashes => (vec![name.to_owned()], args),
        "checkout"
            if !args
                .iter()
                .any(|word| word.starts_with("-f") || word == "--force") =>
        {
            return vec![String::from("restore")];
        }
        _ => return restores_all().into(),
    };
    let mut words = args.iter().take_while(|word| *word != ENDS_THE_FLAGS);
    while let Some(word) = words.next() {
        let names_the_revision = name == "checkout" && !word.starts_with('-');
        if takes_a_value(name).contains(&word.as_str()) {
            same.push(word.clone());
            same.extend(words.next().cloned());
        } else if word.starts_with('-') || names_the_revision {
            same.push(word.clone());
        }
    }
    same
}
