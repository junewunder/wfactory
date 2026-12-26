use std::path::Path;

use wf::report::shell::{RanIn, SEARCHES};

use super::named::App;
use crate::mentions::uuids_in;

pub(super) const TRANSCRIPT: &str = "jsonl";
const FIND: &str = "find";
const FD: &str = "fd";
const GREP: &str = "grep";
const FIND_BY_NAME: [&str; 6] = [
    "-name",
    "-iname",
    "-path",
    "-ipath",
    "-wholename",
    "-iwholename",
];
const SEARCH_BY_NAME: [&str; 4] = ["--include", "--glob", "--iglob", "-g"];
const RUNS_ANOTHER: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];
const OR: [&str; 2] = ["-o", "-or"];
const NOT: [&str; 2] = ["!", "-not"];
const LEAVES_OUT: char = '!';
const ANYTHING: &str = "*";
const ANY_FOLDERS: &str = "**";

pub(super) type AllOf = Vec<String>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Search {
    pub only: Vec<AllOf>,
    pub words: Vec<String>,
}

fn value_joined_to<'a>(arg: &'a str, flag: &str) -> Option<&'a str> {
    let rest = arg.strip_prefix(flag)?;
    match flag.starts_with("--") {
        true => rest.strip_prefix('='),
        false => Some(rest),
    }
}

fn found_by(args: &[String]) -> Search {
    let mut search = Search {
        only: vec![AllOf::new()],
        words: Vec::new(),
    };
    let mut before = "";
    let mut words = args
        .iter()
        .map(String::as_str)
        .take_while(|word| !RUNS_ANOTHER.contains(word));
    while let Some(word) = words.next() {
        if OR.contains(&word) {
            search.only.push(AllOf::new());
        } else if !FIND_BY_NAME.contains(&word) {
            search.words.push(word.to_owned());
        } else if let Some(name) = words.next()
            && !NOT.contains(&before)
            && let Some(all_of) = search.only.last_mut()
        {
            all_of.push(name.to_owned());
        }
        before = word;
    }
    search.only.retain(|all_of| !all_of.is_empty());
    search
}

fn searched_by(args: &[String]) -> Search {
    let mut search = Search::default();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let name = match SEARCH_BY_NAME.contains(&word.as_str()) {
            true => words.next().map(String::as_str),
            false => SEARCH_BY_NAME
                .iter()
                .find_map(|flag| value_joined_to(word, flag)),
        };
        match name {
            Some(name) if name.starts_with(LEAVES_OUT) => {}
            Some(name) => search.only.push(vec![name.to_owned()]),
            None => search.words.push(word.clone()),
        }
    }
    search
}

fn listed_by_id(args: &[String]) -> Search {
    let has_an_id = |word: &&String| uuids_in(word).next().is_some();
    let (ids, words): (Vec<&String>, Vec<&String>) = args.iter().partition(has_an_id);
    Search {
        only: ids
            .into_iter()
            .flat_map(|word| uuids_in(word))
            .map(|id| vec![format!("{ANYTHING}{id}{ANYTHING}")])
            .collect(),
        words: words.into_iter().cloned().collect(),
    }
}

impl Search {
    pub(super) fn of(ran: &RanIn) -> Search {
        let args = &ran.ran.args;
        match ran.ran.program.as_str() {
            FIND => found_by(args),
            FD => listed_by_id(args),
            program if SEARCHES.contains(&program) => searched_by(args),
            _ => Search {
                only: Vec::new(),
                words: args.clone(),
            },
        }
    }

    pub(super) fn with_glob(glob: &str) -> Search {
        Search {
            only: glob
                .split_whitespace()
                .filter(|name| !name.starts_with(LEAVES_OUT))
                .map(|name| vec![name.to_owned()])
                .collect(),
            words: Vec::new(),
        }
    }

    pub(super) fn with_each_name(self, filled_in: impl Fn(&str) -> Vec<String>) -> Search {
        let one_name = |all_of: AllOf| match all_of.as_slice() {
            [name] => filled_in(name).into_iter().map(|name| vec![name]).collect(),
            _ => vec![all_of],
        };
        Search {
            only: self.only.into_iter().flat_map(one_name).collect(),
            words: self.words,
        }
    }
}

fn leaves_out_what_it_finds(args: &[String]) -> bool {
    args.iter().any(|arg| {
        arg == "--invert-match"
            || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('v'))
    })
}

pub(super) fn ids_the_names_are_searched_for(after: &[RanIn]) -> Vec<String> {
    after
        .iter()
        .take_while(|ran| ran.is_fed_by_a_pipe)
        .filter(|ran| ran.ran.program == GREP && !leaves_out_what_it_finds(&ran.ran.args))
        .flat_map(|ran| &ran.ran.args)
        .flat_map(|arg| uuids_in(arg))
        .map(str::to_owned)
        .collect()
}

pub(super) fn picks_a_transcript(command: &str) -> bool {
    let is_among_transcripts = || {
        App::ALL
            .iter()
            .any(|app| command.contains(app.keeps_transcripts_in()))
    };
    let asks_for_a_name =
        || uuids_in(command).next().is_some() || FIND_BY_NAME.iter().any(|by| command.contains(by));
    command.contains(TRANSCRIPT) || (is_among_transcripts() && asks_for_a_name())
}

pub(super) fn may_name_a_transcript(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_none_or(|extension| extension.to_string_lossy().contains(TRANSCRIPT))
}

pub(super) fn is_filled_in_later(name: &str) -> bool {
    name.contains('$')
}

pub(super) fn wherever_it_lies(app: App, name: &str) -> String {
    let below = name
        .split_once(app.keeps_transcripts_in())
        .map_or(name, |(_, below)| below);
    let (folders, file) = below.rsplit_once('/').unwrap_or(("", below));
    let folders = folders
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .map(|part| match part {
            ANYTHING => ANY_FOLDERS,
            part => part,
        });
    let file = match file {
        ANYTHING if name.contains('/') => ANY_FOLDERS,
        file => file,
    };
    std::iter::once(ANY_FOLDERS)
        .chain(folders)
        .chain([file])
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use wf::report::shell::everything_ran_in_the_past_with_folders_as_named;

    use super::super::named::App;
    use super::{Search, may_name_a_transcript, wherever_it_lies};

    fn only(command: &str) -> Vec<Vec<String>> {
        let ran = everything_ran_in_the_past_with_folders_as_named(command, Path::new("/w"));
        Search::of(&ran[0]).only
    }

    #[test]
    fn the_names_a_search_is_held_to_are_read_from_its_flags() {
        for (command, names) in [
            ("find a -type f", vec![]),
            ("find a -name b", vec![vec!["b"]]),
            ("find a -path '*/p/*' -name b", vec![vec!["*/p/*", "b"]]),
            ("find a -name b -o -name c", vec![vec!["b"], vec!["c"]]),
            ("find a -name b ! -name c", vec![vec!["b"]]),
            ("find a -name b -exec find {} -name c +", vec![vec!["b"]]),
            ("grep -r --include=b x a", vec![vec!["b"]]),
            ("grep -r --include b x a", vec![vec!["b"]]),
            ("rg -g b -g '!c' x a", vec![vec!["b"]]),
            ("rg -gb --glob=c x a", vec![vec!["b"], vec!["c"]]),
        ] {
            assert_eq!(only(command), names, "{command}");
        }
    }

    #[test]
    fn a_name_is_looked_for_in_every_folder_below() {
        for (name, pattern) in [
            ("a.jsonl", "**/a.jsonl"),
            ("*", "**/*"),
            ("*/-w/*.jsonl", "**/**/-w/*.jsonl"),
            ("*/-w/*", "**/**/-w/**"),
            ("/h/.claude/projects/-w/a.jsonl", "**/-w/a.jsonl"),
        ] {
            assert_eq!(wherever_it_lies(App::ClaudeCode, name), pattern, "{name}");
        }
    }

    #[test]
    fn a_name_that_ends_as_another_kind_of_file_is_no_transcript() {
        for name in ["a", "a*", "a.jsonl", "*.jsonl*", "*.{json,jsonl}"] {
            assert!(may_name_a_transcript(name), "{name}");
        }
        for name in ["*.md", "a.json", "b/a.txt"] {
            assert!(!may_name_a_transcript(name), "{name}");
        }
    }
}
