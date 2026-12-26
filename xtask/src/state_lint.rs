use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

use crate::{comment_lint, files};

const MACHINES: &str = "crates/machines";

const STATE_WORDS: [&str; 3] = ["State", "Status", "Phase"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mirror {
    path: &'static str,
    name: &'static str,
}

const MIRRORS: &[Mirror] = &[
    Mirror {
        path: "crates/lane/src/fence.rs",
        name: "PullState",
    },
    Mirror {
        path: "crates/pulls/src/halfway/on_github.rs",
        name: "PullRequestState",
    },
    Mirror {
        path: "crates/os/src/services.rs",
        name: "ServiceState",
    },
];

const MOVED_BY_OUR_CODE: &str = "enum DoorState {
    Open,
    Closed,
}

impl Door {
    fn close(&mut self) {
        if matches!(self.state, DoorState::Open) {
            self.state = DoorState::Closed;
        }
    }
}
";

const ONLY_PARSED: &str = "#[derive(Deserialize)]
#[serde(tag = \"state\", rename_all = \"lowercase\")]
enum PullState {
    Open,
    Closed { merged: bool },
}

fn pull_state(answer: &str) -> serde_json::Result<PullState> {
    serde_json::from_str(answer)
}
";

struct Source {
    path: PathBuf,
    text: String,
}

struct Declared<'source> {
    path: &'source Path,
    line: usize,
    name: &'source str,
}

impl Declared<'_> {
    fn is(&self, mirror: &Mirror) -> bool {
        self.path == Path::new(mirror.path) && self.name == mirror.name
    }
}

fn state_enums(source: &str) -> Vec<(usize, &str)> {
    let mut offset = strip_shebang(source).unwrap_or(0);
    let mut found = Vec::new();
    let mut after_enum = false;
    for token in tokenize(&source[offset..], FrontmatterAllowed::Yes) {
        let start = offset;
        offset += token.len as usize;
        if matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            continue;
        }
        let word = &source[start..offset];
        let name = word.strip_prefix("r#").unwrap_or(word);
        if after_enum && STATE_WORDS.iter().any(|ending| name.ends_with(ending)) {
            found.push((comment_lint::line_of(source, start), name));
        }
        after_enum = word == "enum";
    }
    found
}

fn how_to_tell() -> String {
    format!(
        "an enum named *{} outside {MACHINES} needs one of two fixes.\n\
         If our code moves it from one value to another, it is a machine: move its states into a Machine in {MACHINES}, and change state only through machines::step. For example:\n\n\
         {MOVED_BY_OUR_CODE}\n\
         If it only mirrors states that something else owns, and our code parses it but never changes it, it is data: add its path and name to MIRRORS in xtask/src/state_lint.rs. For example:\n\n\
         {ONLY_PARSED}",
        STATE_WORDS.join(", *")
    )
}

fn stale_message(mirror: &Mirror) -> String {
    format!(
        "MIRRORS in xtask/src/state_lint.rs lists {} in {}, which declares no such state enum: remove the entry, or correct it if the enum moved or was renamed",
        mirror.name, mirror.path
    )
}

fn problems(sources: &[Source], mirrors: &[Mirror]) -> Vec<String> {
    let declared: Vec<Declared> = sources
        .iter()
        .filter(|source| files::is_source(&source.path) && !source.path.starts_with(MACHINES))
        .flat_map(|source| {
            state_enums(&source.text)
                .into_iter()
                .map(|(line, name)| Declared {
                    path: &source.path,
                    line,
                    name,
                })
        })
        .collect();
    let mut problems: Vec<String> = mirrors
        .iter()
        .filter(|mirror| !declared.iter().any(|found| found.is(mirror)))
        .map(stale_message)
        .collect();
    let refused: Vec<String> = declared
        .iter()
        .filter(|found| !mirrors.iter().any(|mirror| found.is(mirror)))
        .map(|found| {
            format!(
                "{}:{}: enum {}",
                found.path.display(),
                found.line,
                found.name
            )
        })
        .collect();
    if !refused.is_empty() {
        problems.extend(refused);
        problems.push(how_to_tell());
    }
    problems
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let mut sources = Vec::new();
    for path in files::with_extension(root, "rs")? {
        sources.push(Source {
            text: std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?,
            path: path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
        });
    }
    let found = problems(&sources, MIRRORS);
    if !found.is_empty() {
        bail!("{}", found.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        MIRRORS, MOVED_BY_OUR_CODE, Mirror, ONLY_PARSED, Source, how_to_tell, problems,
        stale_message,
    };

    const PULL_STATE: Mirror = Mirror {
        path: "crates/lane/src/fence.rs",
        name: "PullState",
    };

    fn found(path: &str, text: &str, mirrors: &[Mirror]) -> Vec<String> {
        let source = Source {
            path: PathBuf::from(path),
            text: String::from(text),
        };
        problems(&[source], mirrors)
    }

    #[test]
    fn an_enum_our_code_moves_is_refused_and_the_message_shows_both_kinds() {
        for path in ["crates/door/src/lib.rs", "examples/door/src/deep/hinge.rs"] {
            let said = found(path, MOVED_BY_OUR_CODE, &[]);
            assert_eq!(said, [format!("{path}:1: enum DoorState"), how_to_tell()]);
            let said = said.join("\n");
            assert!(said.contains(MOVED_BY_OUR_CODE), "{said}");
            assert!(said.contains(ONLY_PARSED), "{said}");
        }
    }

    #[test]
    fn an_enum_only_parsed_is_refused_until_it_is_listed() {
        assert_eq!(
            found(PULL_STATE.path, ONLY_PARSED, &[]),
            [
                format!("{}:3: enum PullState", PULL_STATE.path),
                how_to_tell()
            ]
        );
        assert!(MIRRORS.contains(&PULL_STATE));
        assert!(found(PULL_STATE.path, ONLY_PARSED, &[PULL_STATE]).is_empty());
    }

    #[test]
    fn a_listed_enum_excuses_no_other_file_or_name() {
        let elsewhere = "crates/door/src/lib.rs";
        assert_eq!(
            found(elsewhere, ONLY_PARSED, &[PULL_STATE]),
            [
                stale_message(&PULL_STATE),
                format!("{elsewhere}:3: enum PullState"),
                how_to_tell()
            ]
        );
    }

    #[test]
    fn a_listed_enum_that_is_gone_is_refused() {
        assert_eq!(
            found(PULL_STATE.path, "struct PullState;", &[PULL_STATE]),
            [stale_message(&PULL_STATE)]
        );
    }

    #[test]
    fn status_and_phase_count_as_states_however_the_enum_is_spelled() {
        let source =
            "pub enum DoorStatus {}\npub(crate) enum\n    Phase<T> { A(T) }\nenum r#State {}\n";
        assert_eq!(
            found("crates/door/src/lib.rs", source, &[]),
            [
                "crates/door/src/lib.rs:1: enum DoorStatus",
                "crates/door/src/lib.rs:3: enum Phase",
                "crates/door/src/lib.rs:4: enum State",
                &how_to_tell()
            ]
        );
    }

    #[test]
    fn a_struct_a_string_and_an_enum_named_otherwise_pass() {
        let source = "struct UnitState { open: bool }\nconst TEXT: &str = \"enum DoorState {}\";\nenum StateError { Lost }\nenum Door { State }\n";
        assert!(found("crates/door/src/lib.rs", source, &[]).is_empty());
    }

    #[test]
    fn the_machines_crate_and_code_outside_the_sources_pass() {
        for path in [
            "crates/machines/src/door.rs",
            "crates/door/tests/door.rs",
            "xtask/src/door.rs",
        ] {
            assert!(found(path, MOVED_BY_OUR_CODE, &[]).is_empty(), "{path}");
        }
        assert!(!found("crates/machines_door/src/lib.rs", MOVED_BY_OUR_CODE, &[]).is_empty());
    }
}
