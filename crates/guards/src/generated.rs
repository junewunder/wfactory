mod attributes;
mod header;
mod locks;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::Context;
use globset::{GlobBuilder, GlobMatcher};
use regex::Regex;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, ChangedFile, Example, Examples, Found, Guard, Pattern,
    WhatRan, where_it_is_or_would_be,
};
use wf::hook::Moment;
use wf::report::shell::files_written;

use self::attributes::{Attribute, Marked};

const TOLD_AT_MOST: usize = 3;
const DOES_NOTHING: &str = ":";
const MAY_STAND_BEFORE_A_COMMAND: [char; 8] = [';', '&', '|', '(', '{', '\'', '"', '`'];

static ENDS_A_COMMAND: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    let redirects = r"(?:[ \t]*|[ \t]+[0-9]+)(?:&>>?|>>|>\||>&|<&|<>|>|<)";
    let target = r#"(?:"[^"]*"|'[^']*'|\\.|[^\s;&|()<>'"`\\])+"#;
    Regex::new(&format!(
        r#"\A(?:{redirects}[ \t]*{target})*[ \t]*(?:\z|[\n;&|)}}'"`])"#
    ))
});

pub trait Generated {
    const FILES: &'static [GeneratedFiles];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeneratedFiles {
    pub glob: &'static str,
    pub made: Made,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    By { command: &'static str },
    From { source: &'static str },
}

pub struct OnlyMarked;

impl Generated for OnlyMarked {
    const FILES: &'static [GeneratedFiles] = &[];
}

pub fn guard() -> Guard {
    guard_for::<OnlyMarked>()
}

pub fn guard_for<G: Generated>() -> Guard {
    let globs_that_cannot_be_read = G::FILES
        .iter()
        .filter(|files| matcher(files.glob).is_err())
        .map(|files| Example::edits(files.glob));
    Guard {
        name: String::from("generated-files"),
        stops: Pattern::Where(may_change_a_generated_file::<G>),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This edits a generated, vendored or lock file by hand, and the edit is gone the next time the file is written.",
            ),
            instead: String::from(
                "Change what the file is made from, and run the command that writes it.",
            ),
        },
        examples: Examples {
            stopped: [
                "sed -i s/a/b/ Cargo.lock",
                "cd web && echo '{}' > package-lock.json",
                "cp /tmp/uv.lock uv.lock",
                "rm Cargo.lock && touch Cargo.lock",
                "git apply <<'EOF'\n--- a/go.sum\n+++ b/go.sum\n@@ -1 +1 @@\n-a\n+b\nEOF",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([
                Example::edits("Cargo.lock"),
                Example::edits("web/yarn.lock"),
            ])
            .chain(globs_that_cannot_be_read)
            .collect(),
            let_through: [
                "cargo update",
                "cat Cargo.lock",
                "sed s/a/b/ Cargo.lock",
                "rm Cargo.lock",
                "git rm yarn.lock",
                "mv Cargo.lock /tmp/kept",
                "cp Cargo.lock /tmp/kept",
                "git commit -m 'Say what sed -i s/a/b/ Cargo.lock does'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([Example::edits("src/lock.rs"), Example::edits("Cargo.toml")])
            .collect(),
        },
        looks_again: Some(names_what_writes_it::<G>),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_what_writes_it::<G>)),
        at_git: None,
    }
}

fn may_change_a_generated_file<G: Generated>(asked: &Asked<'_>) -> bool {
    let files = asked.changed_files();
    let is_about_to_run = asked.time_left().is_some();
    if is_about_to_run {
        return !files.is_empty();
    }
    files.iter().any(|changed| {
        changed.in_checkout.is_some_and(|path| {
            locks::command_for(path).is_some()
                || G::FILES
                    .iter()
                    .any(|files| matcher(files.glob).is_ok_and(|matcher| matcher.is_match(path)))
        })
    })
}

fn names_what_writes_it<G: Generated>(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    Ok(what_writes_it::<G>(asked)?.map(|advice| Found {
        answer: Answer::Refuse,
        advice,
    }))
}

fn says_what_writes_it<G: Generated>(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    Ok(what_writes_it::<G>(asked)?.map(|advice| WhatRan {
        happened: format!(
            "This may have edited by hand what a program writes. {}",
            advice.reason
        ),
        undo: String::from(
            "If the file held no other changes, git restore -- FILE takes the edit back. Then write the file with its command.",
        ),
        next_time: advice.instead,
    }))
}

fn what_writes_it<G: Generated>(asked: &Asked<'_>) -> anyhow::Result<Option<Advice>> {
    let rules = G::FILES
        .iter()
        .map(|files| Ok((matcher(files.glob)?, files.made)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let mut told = Vec::new();
    for changed in asked.changed_files() {
        if let Some(advice) = advice_on(changed, &rules, asked)? {
            told.push(advice);
        }
    }
    if told.is_empty() {
        return Ok(None);
    }
    let left_out = told.len().saturating_sub(TOLD_AT_MOST);
    told.truncate(TOLD_AT_MOST);
    let mut reasons: Vec<String> = told.iter().map(|advice| advice.reason.clone()).collect();
    if left_out > 0 {
        reasons.push(format!("So it is with {left_out} more files of this call."));
    }
    let mut said = BTreeSet::new();
    let instead: Vec<String> = told
        .into_iter()
        .map(|advice| advice.instead)
        .filter(|instead| said.insert(instead.clone()))
        .collect();
    Ok(Some(Advice {
        reason: reasons.join(" "),
        instead: instead.join(" "),
    }))
}

fn advice_on(
    ChangedFile { file, in_checkout }: ChangedFile<'_>,
    rules: &[(GlobMatcher, Made)],
    asked: &Asked<'_>,
) -> anyhow::Result<Option<Advice>> {
    let Some(path) = in_checkout else {
        return Ok(None);
    };
    let name = path.display();
    let rule = rules
        .iter()
        .find(|(matcher, _)| matcher.is_match(path))
        .map(|(_, made)| *made);
    if let Some(made) = rule {
        return Ok(match made {
            Made::By { command } if !is_edited_beside(command, file, asked)? => None,
            Made::By { command } => Some(Advice {
                reason: format!(
                    "{name} is written by a command, so an edit by hand is gone the next time that runs."
                ),
                instead: format!(
                    "Change what {name} is made from, and run `{command}`, which writes it."
                ),
            }),
            Made::From { source } => Some(Advice {
                reason: format!(
                    "{name} is made from {source}, so an edit by hand is gone the next time it is made."
                ),
                instead: format!(
                    "Edit {source}, and make {name} from it again.{}",
                    what_passes(&name.to_string(), asked)
                ),
            }),
        });
    }
    if let Some(command) = locks::command_for(path) {
        return Ok(Some(Advice {
            reason: format!("{name} is a lock file, which only its package manager keeps right."),
            instead: format!(
                "Change the manifest if the wanted versions differ, and run `{command}`, which writes {name}."
            ),
        }));
    }
    let top = top_above(file, path);
    if let Some(Marked { attribute, line }) = attributes::mark_on(&top, path)? {
        return Ok(Some(match attribute {
            Attribute::Generated => Advice {
                reason: format!(
                    "{name} is marked as generated, so an edit by hand is gone at the next generation. The mark is {line}."
                ),
                instead: how_to_find_what_writes(&name.to_string(), asked),
            },
            Attribute::Vendored => Advice {
                reason: format!(
                    "{name} is marked as a copy of another project's file, so an edit by hand is gone at the next copy. The mark is {line}."
                ),
                instead: format!(
                    "Change it in the project it comes from, or change the code here that uses it.{} If {name} has to differ from its original, ask the person.",
                    what_passes(&name.to_string(), asked)
                ),
            },
        }));
    }
    Ok(header::mark_in(file)?.map(|said| Advice {
        reason: format!(
            "{name} is generated, so an edit by hand is gone at the next generation. Its top says: `{said}`."
        ),
        instead: how_to_find_what_writes(&name.to_string(), asked),
    }))
}

fn how_to_find_what_writes(name: &str, asked: &Asked<'_>) -> String {
    format!(
        "Find what writes {name}, change what it is made from, and run that.{} If nothing here writes it, ask the person.",
        what_passes(name, asked)
    )
}

fn what_passes(name: &str, asked: &Asked<'_>) -> String {
    if matches!(asked.event().moment, Moment::AfterTool { .. }) {
        return String::new();
    }
    format!(
        " A command that writes {name} itself passes. One that copies, patches or redirects into {name} is refused like this one until the factory names that whole command for it with `Made::By` (guards::generated), so do not try that again: ask for it to be named, or for this one call to be let through."
    )
}

fn top_above(file: &Path, in_checkout: &Path) -> PathBuf {
    file.ancestors()
        .nth(in_checkout.components().count())
        .unwrap_or(file)
        .to_path_buf()
}

fn is_edited_beside(command: &str, file: &Path, asked: &Asked<'_>) -> anyhow::Result<bool> {
    let Some(call) = asked.command_and_scripts() else {
        return Ok(true);
    };
    let Some(rest) = without_the_command(&call, command)? else {
        return Ok(true);
    };
    let written = files_written(&rest, &asked.event().folder);
    Ok(written
        .named
        .iter()
        .filter(|named| !written.only_removed.contains(named))
        .any(|named| where_it_is_or_would_be(named) == file))
}

fn without_the_command(call: &str, command: &str) -> anyhow::Result<Option<String>> {
    let ends_a_command = ENDS_A_COMMAND
        .as_ref()
        .map_err(|error| anyhow::Error::new(error.clone()))?;
    let mut rest = String::new();
    let mut kept_to = 0;
    for (at, _) in call.match_indices(command) {
        let before = call[..at].chars().next_back();
        let begins =
            before.is_none_or(|c| c.is_whitespace() || MAY_STAND_BEFORE_A_COMMAND.contains(&c));
        let ends = ends_a_command.is_match(&call[at + command.len()..]);
        if begins && ends {
            rest.push_str(&call[kept_to..at]);
            rest.push_str(DOES_NOTHING);
            kept_to = at + command.len();
        }
    }
    Ok((kept_to > 0).then(|| rest + &call[kept_to..]))
}

pub(crate) fn matcher(glob: &str) -> anyhow::Result<GlobMatcher> {
    Ok(GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .with_context(|| format!("cannot read the glob {glob:?}"))?
        .compile_matcher())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;

    impl Generated for Broken {
        const FILES: &'static [GeneratedFiles] = &[GeneratedFiles {
            glob: "schema/[a",
            made: Made::From { source: "a.sql" },
        }];
    }

    #[test]
    fn a_glob_that_cannot_be_read_is_a_fault_of_the_guard() {
        let faults = wf::guard::faults(&[guard_for::<Broken>()]);
        assert_eq!(faults.len(), 1);
        assert!(faults[0].contains("schema/[a"), "{faults:?}");
    }

    #[test]
    fn only_the_whole_command_is_taken_out_of_a_call() {
        for (call, rest) in [
            ("make types", Some(":")),
            ("cd web && make types && ls", Some("cd web && : && ls")),
            ("sh -c 'make types'", Some("sh -c ':'")),
            ("make types; make types", Some(":; :")),
            ("make types > a", Some(": > a")),
            ("make types 2>&1 | tail -5", Some(": 2>&1 | tail -5")),
            (
                "make types >>'a b' 2> \"$log\" && ls",
                Some(": >>'a b' 2> \"$log\" && ls"),
            ),
            ("sh -c 'make types < a'", Some("sh -c ': < a'")),
            ("make types > a b", None),
            ("make types 2>&1 b", None),
            ("make types2>&1", None),
            ("make types <<EOF\nEOF", None),
            ("make types/b", None),
            ("make types b", None),
            ("remake types", None),
            ("ls", None),
        ] {
            assert_eq!(
                without_the_command(call, "make types").unwrap().as_deref(),
                rest,
                "{call}"
            );
        }
    }
}
