use std::path::{Path, PathBuf};

use os::{where_it_is_even_if_a_link, where_it_is_or_would_be};
use wf::guard::Asked;
use wf::report::shell::{self, RanIn};

use crate::patterns::{READ_AS_A_PATTERN, matching};

const RUNS_THE_FILE: u32 = 0o100;
const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];
const LINKS_FOLLOWED: usize = 40;
const FILLED_IN_LATER: &str = "{}";
const GIVEN_TO_A_SCRIPT: [&str; 4] = ["$@", "$*", "$0", "$1"];
const FOUND_THERE: &str = "what-find-finds";
const FIND: &str = "find";
const LN: &str = "ln";
const CHMODS_OWN_LETTERS: [char; 8] = ['R', 'v', 'c', 'f', 'h', 'H', 'L', 'P'];
const TAKES_THE_MODE_OF_ANOTHER_FILE: &str = "--ref";
const REPLACES_OR_REMOVES_A_WHOLE_FOLDER: [&str; 4] = ["rm", "unlink", "mv", "ln"];
const ENDS_THE_FLAGS: &str = "--";
const INTO_THE_FOLDER: &str = "--target-directory";
const ONTO_THE_NAME_ITSELF: &str = "--no-target-directory";
const KEEPS_THE_OLD_ONE_AS: &str = "--suffix";
const NEVER_THROUGH_A_LINK: &str = "--no-dereference";
const SHORTEST_NAMES: [(&str, &str); 4] = [
    ("--t", INTO_THE_FOLDER),
    ("--no-t", ONTO_THE_NAME_ITSELF),
    ("--su", KEEPS_THE_OLD_ONE_AS),
    ("--no-d", NEVER_THROUGH_A_LINK),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChanged {
    pub path: PathBuf,
    pub with_all_below_it: bool,
}

pub fn files_written(asked: &Asked<'_>) -> Vec<PathBuf> {
    files_changed_as_named(asked, &[])
        .iter()
        .flat_map(|changed| places_of(&changed.path))
        .collect()
}

pub fn files_changed_as_named(asked: &Asked<'_>, leaves_out: &[&str]) -> Vec<FileChanged> {
    let mut named: Vec<FileChanged> = asked
        .written_files_as_named()
        .into_iter()
        .map(|path| FileChanged {
            path: path.to_path_buf(),
            with_all_below_it: true,
        })
        .collect();
    let mut searched: Vec<PathBuf> = Vec::new();
    let mut ran = asked.ran_in_folders();
    ran.retain(|found| !leaves_out.contains(&found.ran.program.as_str()));
    for found in ran {
        let folder = found.folder.as_deref();
        let (program, args) = (found.ran.program.as_str(), &found.ran.args);
        if program == FIND {
            searched = searched_by_find(args)
                .into_iter()
                .flat_map(|word| named_by(word, folder))
                .collect();
        }
        let with_all_below_it = REPLACES_OR_REMOVES_A_WHOLE_FOLDER.contains(&program);
        let linked = if program == LN {
            linked_by(args, folder)
        } else {
            Vec::new()
        };
        named.extend(
            changed_by(program, args)
                .into_iter()
                .filter(|word| !word.is_empty())
                .flat_map(|word| named_by(word, folder))
                .chain(linked)
                .map(|path| FileChanged {
                    path,
                    with_all_below_it,
                }),
        );
        named.extend(
            searched
                .iter()
                .filter(|start| changes_what_is_found_below(start, &found))
                .map(|start| FileChanged {
                    path: start.clone(),
                    with_all_below_it: false,
                }),
        );
    }
    named
}

fn places_of(named: &Path) -> Vec<PathBuf> {
    let mut places = Vec::new();
    let mut next = named.to_path_buf();
    for _ in 0..LINKS_FOLLOWED {
        if next.file_name().is_none() {
            break;
        }
        let place = where_it_is_even_if_a_link(&next);
        let leads_to = place.read_link();
        next.clone_from(&place);
        places.push(place);
        match leads_to {
            Ok(target) => {
                next.pop();
                next.push(target);
            }
            Err(_) => return places,
        }
    }
    places.push(where_it_is_or_would_be(named));
    places
}

pub fn named_by(word: &str, folder: Option<&Path>) -> Vec<PathBuf> {
    let below_home = HOME
        .iter()
        .filter_map(|home| word.strip_prefix(home))
        .find(|rest| rest.is_empty() || rest.starts_with('/'));
    let (from, rest) = match below_home {
        Some(rest) => (std::env::home_dir(), rest),
        None if word.starts_with('/') => (Some(PathBuf::from("/")), word),
        None => (folder.map(Path::to_path_buf), word),
    };
    let rest = rest.trim_start_matches('/');
    match from {
        None => Vec::new(),
        Some(from) if rest.contains(READ_AS_A_PATTERN) => matching(&from, rest),
        Some(from) => vec![from.join(rest)],
    }
}

pub fn searched_by_find(args: &[String]) -> Vec<&str> {
    let mut rest = args;
    while let [flag, after @ ..] = rest
        && (["-H", "-L", "-P", "-D"].contains(&flag.as_str()) || flag.starts_with("-O"))
    {
        rest = after.get(usize::from(flag == "-D")..).unwrap_or_default();
    }
    let starts: Vec<&str> = rest
        .iter()
        .map(String::as_str)
        .take_while(|arg| !arg.starts_with(['-', '(', '!']))
        .collect();
    if starts.is_empty() { vec!["."] } else { starts }
}

fn changes_what_is_found_below(start: &Path, found: &RanIn) -> bool {
    if found.ran.program == FIND {
        return false;
    }
    let one_found = start.join(FOUND_THERE);
    let filled_in = one_found.to_string_lossy();
    let is_handed_on = found.ran.args.iter().any(|arg| arg == FILLED_IN_LATER);
    let stands_for_it: Vec<&str> = found
        .filled_in_later
        .iter()
        .map(String::as_str)
        .filter(|word| !word.is_empty())
        .chain([FILLED_IN_LATER])
        .chain(GIVEN_TO_A_SCRIPT.into_iter().filter(|_| is_handed_on))
        .collect();
    let args: Vec<String> = found
        .ran
        .args
        .iter()
        .map(
            |arg| match stands_for_it.iter().find(|word| arg.contains(**word)) {
                Some(word) => arg.replace(word, &filled_in),
                None => arg.clone(),
            },
        )
        .collect();
    if args == found.ran.args {
        return false;
    }
    let typed: Vec<String> = std::iter::once(&found.ran.program)
        .chain(&args)
        .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
        .collect();
    let folder = found.folder.as_deref().unwrap_or(start);
    changed_by(&found.ran.program, &args).contains(&&*filled_in)
        || found.ran.program == LN && linked_by(&args, Some(folder)).contains(&one_found)
        || shell::files_written(&typed.join(" "), folder)
            .named
            .contains(&one_found)
}

fn changed_by<'a>(program: &str, args: &'a [String]) -> Vec<&'a str> {
    let all = args;
    let args = || all.iter().map(String::as_str);
    let operands = || args().filter(|arg| !arg.starts_with('-'));
    match program {
        "rm" | "unlink" | "truncate" | "shred" => operands().collect(),
        "sed" | "perl" if args().any(edits_in_place) => operands().collect(),
        "chmod" => changed_by_chmod(all),
        "mv" => {
            let mut moved = Placing::by(all);
            if moved.into_folder.is_none() && moved.operands.len() > 1 {
                moved.operands.pop();
            }
            moved.operands
        }
        "dd" => args().filter_map(|arg| arg.strip_prefix("of=")).collect(),
        FIND if args().any(|arg| arg == "-delete") => searched_by_find(all),
        _ => Vec::new(),
    }
}

#[derive(Default)]
struct Placing<'a> {
    operands: Vec<&'a str>,
    into_folder: Option<&'a str>,
    onto_the_name_itself: bool,
    never_through_a_link: bool,
}

impl<'a> Placing<'a> {
    fn by(args: &'a [String]) -> Placing<'a> {
        let mut placing = Placing::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            if arg == ENDS_THE_FLAGS {
                placing.operands.extend(args.by_ref());
            } else if arg.starts_with(ENDS_THE_FLAGS) {
                let (name, joined) = match arg.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (arg, None),
                };
                let meant = SHORTEST_NAMES
                    .iter()
                    .find(|(shortest, whole)| name.starts_with(shortest) && whole.starts_with(name))
                    .map(|(_, whole)| *whole);
                match meant {
                    Some(INTO_THE_FOLDER) => {
                        placing.into_folder = joined.or_else(|| args.next());
                    }
                    Some(KEEPS_THE_OLD_ONE_AS) if joined.is_none() => {
                        args.next();
                    }
                    Some(ONTO_THE_NAME_ITSELF) => placing.onto_the_name_itself = true,
                    Some(NEVER_THROUGH_A_LINK) => placing.never_through_a_link = true,
                    _ => {}
                }
            } else if let Some(letters) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                placing.read_letters(letters, &mut args);
            } else {
                placing.operands.push(arg);
            }
        }
        placing
    }

    fn read_letters(&mut self, letters: &'a str, args: &mut impl Iterator<Item = &'a str>) {
        for (at, letter) in letters.char_indices() {
            let joined = Some(&letters[at + letter.len_utf8()..]).filter(|rest| !rest.is_empty());
            match letter {
                't' => {
                    self.into_folder = joined.or_else(|| args.next());
                    return;
                }
                'S' => {
                    if joined.is_none() {
                        args.next();
                    }
                    return;
                }
                'T' => self.onto_the_name_itself = true,
                'n' | 'h' => self.never_through_a_link = true,
                _ => {}
            }
        }
    }

    fn goes_into(&self, last: &str, folder: Option<&Path>) -> bool {
        let is_written_as_a_folder =
            last.ends_with('/') || matches!(last.rsplit('/').next(), Some("." | ".."));
        let is_a_folder =
            |path: &PathBuf| path.is_dir() && !(self.never_through_a_link && path.is_symlink());
        !self.onto_the_name_itself
            && (self.operands.len() > 2
                || is_written_as_a_folder
                || HOME.contains(&last)
                || named_by(last, folder).iter().any(is_a_folder))
    }
}

fn linked_by(args: &[String], folder: Option<&Path>) -> Vec<PathBuf> {
    let placing = Placing::by(args);
    let (sources, into) = match (placing.into_folder, placing.operands.as_slice()) {
        (Some(into), sources) => (sources, into),
        (None, [_]) => (placing.operands.as_slice(), "."),
        (None, [sources @ .., last]) if placing.goes_into(last, folder) => (sources, *last),
        (None, [_, .., last]) => return named_by(last, folder),
        (None, []) => return Vec::new(),
    };
    let linked: Vec<PathBuf> = sources
        .iter()
        .flat_map(|source| named_by(source, folder.or(Some(Path::new("/")))))
        .collect();
    named_by(into, folder)
        .iter()
        .flat_map(|into| {
            linked
                .iter()
                .filter_map(|source| Some(into.join(source.file_name()?)))
        })
        .collect()
}

fn changed_by_chmod(args: &[String]) -> Vec<&str> {
    let (options, mut files): (Vec<&str>, Vec<&str>) = args
        .iter()
        .map(String::as_str)
        .partition(|arg| arg.starts_with('-'));
    let takes_it_from_another_file = options
        .iter()
        .any(|option| option.starts_with(TAKES_THE_MODE_OF_ANOTHER_FILE));
    let mut modes: Vec<String> = options
        .iter()
        .filter_map(|option| option.strip_prefix('-'))
        .filter(|letters| !letters.starts_with('-'))
        .map(|letters| letters.trim_start_matches(CHMODS_OWN_LETTERS))
        .filter(|mode| !mode.is_empty())
        .map(|mode| format!("-{mode}"))
        .collect();
    if modes.is_empty() && !takes_it_from_another_file && !files.is_empty() {
        modes.push(files.remove(0).to_owned());
    }
    if takes_it_from_another_file || takes_the_right_to_run_away(&modes.join(",")) {
        files
    } else {
        Vec::new()
    }
}

fn edits_in_place(arg: &str) -> bool {
    arg.starts_with("--in-place")
        || arg
            .strip_prefix('-')
            .is_some_and(|letters| !letters.starts_with('-') && letters.contains('i'))
}

fn takes_the_right_to_run_away(mode: &str) -> bool {
    if let Some(bits) = as_octal(mode) {
        return bits & RUNS_THE_FILE == 0;
    }
    let mut is_taken = false;
    for change in mode.split(',') {
        let whose = change.trim_start_matches(['u', 'g', 'o', 'a']);
        let who = &change[..change.len() - whose.len()];
        if !who.is_empty() && !who.contains(['u', 'a']) {
            continue;
        }
        for (at, sign) in whose.match_indices(['-', '+', '=']) {
            let after = &whose[at + 1..];
            let rights = after.split(['-', '+', '=']).next().unwrap_or(after);
            let names_it = match as_octal(rights) {
                Some(bits) => bits & RUNS_THE_FILE != 0,
                None => rights.contains(['x', 'X']),
            };
            let copies_from = |whose: &[char]| rights.contains(whose);
            is_taken = match sign {
                "+" => is_taken && !names_it,
                "-" => is_taken || names_it || copies_from(&['u', 'g', 'o']),
                _ => !names_it && (is_taken || !copies_from(&['u'])),
            };
        }
    }
    is_taken
}

fn as_octal(mode: &str) -> Option<u32> {
    let is_a_number = !mode.is_empty() && mode.bytes().all(|digit| digit.is_ascii_digit());
    is_a_number
        .then(|| u32::from_str_radix(mode, 8).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_named_where_it_is_made() {
        let made = tempfile::tempdir().unwrap();
        let folder = made.path().canonicalize().unwrap();
        std::fs::create_dir(folder.join("dir")).unwrap();
        std::os::unix::fs::symlink("dir", folder.join("link")).unwrap();
        for (args, names) in [
            ("-s /x/a b", vec!["b"]),
            ("-s /x/a", vec!["a"]),
            ("-s /x/a dir", vec!["dir/a"]),
            ("-s /x/a/ away/", vec!["away/a"]),
            ("-s /x/a b away", vec!["away/a", "away/b"]),
            ("-s -t dir /x/a b", vec!["dir/a", "dir/b"]),
            ("-stdir /x/a", vec!["dir/a"]),
            ("--target-directory=dir -s /x/a", vec!["dir/a"]),
            ("--target dir -s /x/a", vec!["dir/a"]),
            ("-s /x/a link", vec!["link/a"]),
            ("-sfn /x/a link", vec!["link"]),
            ("-sfT /x/a dir", vec!["dir"]),
            ("-S .old -s /x/a b", vec!["b"]),
            ("-s -- -a -b", vec!["-b"]),
            ("--help", vec![]),
        ] {
            let args: Vec<String> = args.split(' ').map(str::to_owned).collect();
            let names: Vec<PathBuf> = names.into_iter().map(|name| folder.join(name)).collect();
            assert_eq!(linked_by(&args, Some(&folder)), names, "{args:?}");
        }
    }

    #[test]
    fn a_move_takes_all_it_names_away_but_where_they_go() {
        for (args, moved) in [
            ("a b", vec!["a"]),
            ("a b dir", vec!["a", "b"]),
            ("-t dir a b", vec!["a", "b"]),
            ("a --target-directory dir", vec!["a"]),
        ] {
            let args: Vec<String> = args.split(' ').map(str::to_owned).collect();
            assert_eq!(changed_by("mv", &args), moved, "{args:?}");
        }
    }

    #[test]
    fn chmod_changes_its_files_whatever_options_stand_around_the_mode() {
        for (args, changed) in [
            ("-R -x a b", vec!["a", "b"]),
            ("-R 644 a", vec!["a"]),
            ("644 -R a", vec!["a"]),
            ("-v -x a", vec!["a"]),
            ("-Rx a", vec!["a"]),
            ("--recursive --verbose a=r a", vec!["a"]),
            ("-x -- a", vec!["a"]),
            ("--reference=b a", vec!["a"]),
            ("-R 755 a", vec![]),
            ("-R -w a", vec![]),
            ("-v +x a", vec![]),
        ] {
            let args: Vec<String> = args.split(' ').map(str::to_owned).collect();
            assert_eq!(changed_by_chmod(&args), changed, "{args:?}");
        }
    }

    #[test]
    fn a_mode_takes_the_right_to_run_away_only_when_the_owner_loses_it() {
        for (mode, taken) in [
            ("-x", true),
            ("a-x", true),
            ("u-rwx", true),
            ("644", true),
            ("0000", true),
            ("+x", false),
            ("755", false),
            ("u+x", false),
            ("go-w", false),
            ("a=r", true),
            ("u=rw", true),
            ("=", true),
            ("u=rw,u+x", false),
            ("-w-x", true),
            ("u=rwx,go=r", false),
            ("go=r", false),
            ("go-x", false),
            ("a=644", true),
            ("+644", false),
        ] {
            assert_eq!(takes_the_right_to_run_away(mode), taken, "{mode}");
        }
    }
}
