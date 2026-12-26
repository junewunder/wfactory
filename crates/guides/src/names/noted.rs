use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;
use wf::report::shell::{everything_ran_from, is_well_known};

use super::commands::{self, Past, Repo};
use super::history::History;
use super::joined;
use super::spans::{self, Written, is_a_placeholder};
use crate::cues;

const BEGIN_WHAT_IS_FILLED_IN: [char; 4] = ['<', '{', '$', '\u{2026}'];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Noted {
    pub paths: BTreeSet<String>,
    pub commands: BTreeSet<String>,
    pub names_a_path_that_is_gone: bool,
}

impl Noted {
    pub fn could_have_a_cue(&self) -> bool {
        !self.paths.is_empty() || !self.commands.is_empty()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct NotedInEach {
    pub noted: Vec<Noted>,
    pub history_is_whole: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Said {
    paths: BTreeSet<String>,
    spans: Vec<String>,
}

pub fn noted_in(tree: &WorkTree, files: &[PathBuf], texts: &[&str]) -> anyhow::Result<NotedInEach> {
    let history = History::of(tree)?;
    let past = Past::default();
    let repo = Repo {
        files,
        history: &history,
        past: &past,
        only_what_it_once_had_is_stale: false,
    };
    let every_said: Vec<Said> = texts.iter().map(|text| said_in(text)).collect();
    let missing: BTreeSet<&str> = every_said
        .iter()
        .flat_map(|said| &said.paths)
        .filter(|path| glob_for(path, files).is_none() && !history.has(path))
        .map(String::as_str)
        .collect();
    let gone = history.gone(missing)?;
    let noted = every_said
        .iter()
        .map(|said| {
            let mut noted = Noted {
                names_a_path_that_is_gone: said.paths.iter().any(|path| {
                    gone.get(path)
                        .is_some_and(|gone| gone.was_a_file || path.contains('/'))
                }),
                ..Noted::default()
            };
            let globs = said.paths.iter().filter_map(|path| glob_for(path, files));
            noted.paths.extend(globs);
            for span in &said.spans {
                let begun = begins_of_commands(span);
                if !begun.is_empty() && commands::judged(span, &repo)?.is_empty() {
                    noted.commands.extend(begun);
                }
            }
            Ok(noted)
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(NotedInEach {
        noted,
        history_is_whole: history.is_whole,
    })
}

fn said_in(text: &str) -> Said {
    let mut said = Said::default();
    for written in spans::written_in(text, &(0..text.len())) {
        match written {
            Written::Link(target) => {
                let linked = instructions::file_linked(&target).filter(|path| path.contains('/'));
                said.paths.extend(linked.as_deref().and_then(from_the_top));
            }
            Written::Code(span) => {
                let named = span.split_whitespace().filter_map(spans::path_named);
                said.paths
                    .extend(named.filter_map(|named| from_the_top(&named.path)));
                said.spans.push(span);
            }
        }
    }
    let plain = text
        .split(|letter: char| letter.is_whitespace() || letter == '`')
        .filter_map(spans::path_named)
        .filter(|named| named.surely_a_path);
    said.paths
        .extend(plain.filter_map(|named| from_the_top(&named.path)));
    said
}

fn from_the_top(path: &str) -> Option<String> {
    let git_can_be_asked_about_it = !path.starts_with(':') && !path.contains('\0');
    git_can_be_asked_about_it
        .then(|| joined("", path))
        .flatten()
        .filter(|path| !path.is_empty())
}

fn glob_for(path: &str, files: &[PathBuf]) -> Option<String> {
    let is_a_folder = files
        .iter()
        .any(|file| file.starts_with(path) && file != Path::new(path));
    let glob = if is_a_folder {
        format!("{}/**", globset::escape(path))
    } else {
        globset::escape(&file_named(path, files)?)
    };
    cues::paths::fault(&glob).is_none().then_some(glob)
}

fn file_named(path: &str, files: &[PathBuf]) -> Option<String> {
    if files.iter().any(|file| file == Path::new(path)) {
        return Some(path.to_owned());
    }
    let mut end_as_it: BTreeSet<&str> = files
        .iter()
        .filter(|file| file.ends_with(path))
        .filter_map(|file| file.to_str())
        .collect();
    let only = end_as_it.pop_first()?;
    end_as_it.is_empty().then(|| only.to_owned())
}

fn begins_of_commands(span: &str) -> Vec<String> {
    let typed = span
        .split(BEGIN_WHAT_IS_FILLED_IN)
        .next()
        .unwrap_or_default();
    everything_ran_from(typed, Path::new("/"))
        .iter()
        .filter(|ran| is_well_known(&ran.ran.program))
        .filter_map(|ran| {
            let args = &ran.ran.args;
            let whole = args
                .iter()
                .position(|arg| is_filled_in(arg))
                .unwrap_or(args.len());
            let mut words = vec![ran.program_as_typed.as_str()];
            words.extend(args[..whole].iter().map(String::as_str));
            if whole < args.len() {
                while words.last().is_some_and(|word| word.starts_with('-')) {
                    words.pop();
                }
            }
            let written = words.join(" ");
            (words.len() > 1 && (cues::commands::KIND.fault)(&written).is_none()).then_some(written)
        })
        .collect()
}

fn is_filled_in(arg: &str) -> bool {
    arg.contains("...") || (!arg.starts_with('-') && is_a_placeholder(arg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_taken_up_to_what_is_filled_in_and_a_program_alone_is_none() {
        for (span, commands) in [
            ("git worktree add", vec!["git worktree add"]),
            ("cargo test -p PACKAGE --lib", vec!["cargo test"]),
            ("cd web && pnpm lint", vec!["pnpm lint"]),
            ("just deploy <place>", vec!["just deploy"]),
            ("git commit -m 'two words'", vec!["git commit"]),
            ("git", vec![]),
            ("fn main()", vec![]),
            ("let x = 1", vec![]),
        ] {
            assert_eq!(begins_of_commands(span), commands, "{span}");
        }
    }

    #[test]
    fn a_path_is_found_whole_as_a_folder_or_as_the_only_end_of_one() {
        let files = [
            "app/[id]/page.tsx",
            "app/a/mod.rs",
            "app/b/mod.rs",
            "app/b/only.rs",
        ]
        .map(PathBuf::from);
        for (path, glob) in [
            ("app/a/mod.rs", Some("app/a/mod.rs")),
            ("app/a", Some("app/a/**")),
            ("only.rs", Some("app/b/only.rs")),
            ("b/only.rs", Some("app/b/only.rs")),
            ("app/[id]/page.tsx", Some("app/[[]id[]]/page.tsx")),
            ("mod.rs", None),
            ("ly.rs", None),
        ] {
            assert_eq!(glob_for(path, &files).as_deref(), glob, "{path}");
        }
    }

    #[test]
    fn plain_text_names_a_path_only_with_a_folder() {
        let said = said_in("See src/a.rs, `b.rs:3` and c.rs; not https://a.example/d or :/e.");
        assert_eq!(
            said.paths,
            BTreeSet::from(["b.rs", "src/a.rs"].map(String::from))
        );
    }
}
