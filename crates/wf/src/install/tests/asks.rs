use serde_json::{Value, json};

use super::super::asks::{CLAUDE_CODE, CODEX, CURSOR, GEMINI, OPENCODE, ShownBy};
use super::super::{App, Asks};
use super::{gbaa, repo_with_manifest};
use crate::output::Render;

const EVERY: [Asks; 5] = [CLAUDE_CODE, CODEX, CURSOR, OPENCODE, GEMINI];

struct Tried {
    app: &'static str,
    version: &'static str,
    commands: &'static [&'static str],
}

const TRIED: [Tried; 4] = [
    Tried {
        app: "Claude Code",
        version: "2.1.358",
        commands: &[
            "/mcp",
            "claude mcp list",
            "claude mcp reset-project-choices",
        ],
    },
    Tried {
        app: "Codex",
        version: "0.180.0",
        commands: &["/hooks", "codex mcp list"],
    },
    Tried {
        app: "OpenCode",
        version: "1.19.6",
        commands: &["opencode mcp list"],
    },
    Tried {
        app: "Gemini CLI",
        version: "0.74.1",
        commands: &["/permissions trust", "gemini mcp list"],
    },
];

fn commands_in(asks: &Asks) -> Vec<String> {
    let mut commands: Vec<String> = asks
        .shown_by
        .iter()
        .map(|shown| shown.command.to_owned())
        .collect();
    let texts = [
        asks.first,
        asks.after_a_no,
        asks.when_the_hooks_change,
        asks.headless,
        asks.new_worktree,
        asks.shown_by.map_or("", |shown| shown.says),
    ];
    for text in texts {
        for (at, piece) in text.split('`').enumerate() {
            if at % 2 == 1 {
                commands.push(piece.to_owned());
                continue;
            }
            let typed_in_a_session = piece
                .split_whitespace()
                .filter(|word| word.starts_with('/'))
                .map(|word| word.trim_end_matches([',', ';', ':', '.']).to_owned());
            commands.extend(typed_in_a_session);
        }
    }
    commands
}

fn never_tried(asks: &Asks) -> Vec<String> {
    let tried = TRIED
        .iter()
        .find(|tried| tried.app == asks.app && Some(tried.version) == asks.seen_in_version);
    commands_in(asks)
        .into_iter()
        .filter(|command| !tried.is_some_and(|tried| tried.commands.contains(&command.as_str())))
        .collect()
}

#[test]
fn every_command_an_app_is_said_to_have_was_tried_in_the_version_named() {
    for asks in EVERY {
        assert_eq!(
            never_tried(&asks),
            [""; 0],
            "try each command in {} and add it to TRIED with the version, or leave it out",
            asks.app
        );
    }
    for tried in TRIED {
        let named: Vec<String> = EVERY
            .iter()
            .filter(|asks| asks.app == tried.app)
            .flat_map(commands_in)
            .collect();
        for command in tried.commands {
            assert!(
                named.iter().any(|named| named == command),
                "no text names {command} any more: take it out of TRIED"
            );
        }
    }
}

#[test]
fn a_made_up_command_or_one_of_a_version_nobody_tried_fails() {
    let made_up = Asks {
        after_a_no: "Type /made-up, or run `claude mcp ask-me-again`",
        shown_by: Some(ShownBy {
            command: "claude mcp state",
            says: "",
        }),
        ..CLAUDE_CODE
    };
    assert_eq!(
        never_tried(&made_up),
        ["claude mcp state", "/made-up", "claude mcp ask-me-again"]
    );
    let another_version = Asks {
        seen_in_version: Some("0.0.1"),
        ..GEMINI
    };
    assert_eq!(
        never_tried(&another_version),
        ["gemini mcp list", "/permissions trust"]
    );
}

fn installed(named: &[App]) -> (String, Value) {
    let repo = tempfile::tempdir().unwrap();
    repo_with_manifest(repo.path());
    let first = gbaa().write_entries(repo.path(), named).unwrap();
    let again = gbaa().write_entries(repo.path(), &[]).unwrap();
    assert_eq!(first.asks, again.asks);
    (first.human(), serde_json::to_value(&first).unwrap())
}

#[test]
fn each_app_written_for_has_one_part_that_says_what_it_asks_and_no_other_app_has_one() {
    for (named, written_for) in [
        (vec![], vec![CLAUDE_CODE, CODEX]),
        (vec![App::Gemini], vec![CLAUDE_CODE, CODEX, GEMINI]),
        (
            vec![App::Codex, App::Cursor, App::OpenCode],
            vec![CLAUDE_CODE, CODEX, CURSOR, OPENCODE],
        ),
    ] {
        let (said, fields) = installed(&named);
        for asks in EVERY {
            let part = format!("What {} asks you before the harness works", asks.app);
            let parts = usize::from(written_for.contains(&asks));
            assert_eq!(said.matches(&part).count(), parts, "{said}");
            assert_eq!(said.matches(&asks.part()).count(), parts, "{said}");
        }
        assert_eq!(fields["asks"], json!(written_for));
    }
}

#[test]
fn a_part_says_all_there_is_to_know_and_an_app_nobody_tried_is_said_to_be_unknown() {
    let part = CODEX.part();
    for said in [
        "tried in version 0.180.0",
        "asks for the review again whenever the text of wf's hooks",
        "Headless sessions: ",
        "A new worktree: ",
        "run `codex mcp list` here",
    ] {
        assert!(part.contains(said), "{part}");
    }
    let unknown = CURSOR.part();
    for line in ["Headless sessions", "A new worktree", "To see the result"] {
        assert!(unknown.contains(&format!("{line}: Unknown")), "{unknown}");
    }
    assert!(unknown.contains("not tried in any version"), "{unknown}");
}
