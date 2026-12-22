#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use lane::{Reviewed, Reviewer, Said, ToolCall, Transcript};
use mining::{READ_EVENTS, ReadEvent, StateLog, Writer};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use tracing_subscriber::layer::SubscriberExt;
use tracker::UnitId;

const LOGGING_MACROS: [&str; 6] = ["trace", "debug", "info", "warn", "error", "event"];
const DECLARED_IN: &str = "READ_EVENTS in crates/mining/src/events.rs";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Written {
    name: Option<String>,
    fields: BTreeSet<String>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn tokens(source: &str) -> Vec<TokenTree> {
    source.parse::<TokenStream>().unwrap().into_iter().collect()
}

fn is_punct(token: Option<&TokenTree>, wanted: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == wanted)
}

fn marks_tests(token: Option<&TokenTree>) -> bool {
    matches!(token, Some(TokenTree::Group(group))
        if group.delimiter() == Delimiter::Bracket
            && group.stream().to_string().replace(' ', "") == "cfg(test)")
}

fn ends_item(token: &TokenTree) -> bool {
    is_punct(Some(token), ';')
        || matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

fn without_tests(tokens: &[TokenTree]) -> Vec<TokenTree> {
    let mut kept = Vec::new();
    let mut rest = tokens;
    while let Some(token) = rest.first() {
        if is_punct(Some(token), '#') && marks_tests(rest.get(1)) {
            let end = rest.iter().position(ends_item).unwrap_or(rest.len() - 1);
            rest = &rest[end + 1..];
        } else {
            kept.push(token.clone());
            rest = &rest[1..];
        }
    }
    kept
}

fn written(tokens: &[TokenTree]) -> Vec<Written> {
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let TokenTree::Group(group) = token else {
            continue;
        };
        let inside: Vec<TokenTree> = group.stream().into_iter().collect();
        let logs = at >= 2
            && is_punct(tokens.get(at - 1), '!')
            && matches!(&tokens[at - 2], TokenTree::Ident(ident)
                if LOGGING_MACROS.contains(&ident.to_string().as_str()));
        if logs {
            found.push(event_in(&inside));
        }
        found.extend(written(&inside));
    }
    found
}

fn event_in(arguments: &[TokenTree]) -> Written {
    let mut event = Written {
        name: None,
        fields: BTreeSet::new(),
    };
    for argument in arguments.split(|token| is_punct(Some(token), ',')) {
        match argument {
            [message @ TokenTree::Literal(_)] => {
                event.name = literal_name(message);
                break;
            }
            [
                TokenTree::Ident(key),
                TokenTree::Punct(colon),
                name @ TokenTree::Literal(_),
            ] if key == "name" && colon.as_char() == ':' => {
                event.name = literal_name(name);
            }
            _ => match field_in(argument) {
                Some(field) if field == "message" => {
                    event.name = argument.last().and_then(literal_name);
                }
                field => event.fields.extend(field),
            },
        }
    }
    event
}

fn literal_name(token: &TokenTree) -> Option<String> {
    let TokenTree::Literal(literal) = token else {
        return None;
    };
    let text = literal.to_string();
    let name = text.strip_prefix('"')?.strip_suffix('"')?;
    (!name.contains(['{', '}'])).then(|| name.to_owned())
}

fn field_in(argument: &[TokenTree]) -> Option<String> {
    let has_sigil = is_punct(argument.first(), '%') || is_punct(argument.first(), '?');
    let mut field = String::new();
    for token in &argument[usize::from(has_sigil)..] {
        match token {
            TokenTree::Ident(ident) => field.push_str(&ident.to_string()),
            TokenTree::Punct(punct) if punct.as_char() == '.' => field.push('.'),
            TokenTree::Punct(punct) if punct.as_char() == '=' => break,
            _ => return None,
        }
    }
    (!field.is_empty()).then_some(field)
}

fn no_longer_written(event: &ReadEvent, by: &str, rows: &[Written]) -> Option<String> {
    let missing = rows
        .iter()
        .filter(|row| row.name.as_deref() == Some(event.name))
        .map(|row| {
            event
                .fields
                .iter()
                .copied()
                .filter(|field| !row.fields.contains(*field))
                .collect::<Vec<_>>()
        })
        .min_by_key(Vec::len);
    let lost = match missing {
        Some(fields) if fields.is_empty() => return None,
        Some(fields) => format!("without its field {}", fields.join(", ")),
        None => format!(
            "nowhere, so its fields {} are lost (the log stores an event under its message, and under name: only when it has no message)",
            event.fields.join(", ")
        ),
    };
    Some(format!(
        "{by} writes the event {} {lost}: mining would count zero without a word. Write it again, or update {} and then {DECLARED_IN}",
        event.name, event.reader
    ))
}

fn declared_in_source(path: &str) -> impl Iterator<Item = &'static ReadEvent> {
    READ_EVENTS
        .iter()
        .filter(move |event| matches!(event.writer, Writer::PrivateCodeIn(file) if file == path))
}

fn lost_from_source(path: &str, source: &str) -> Vec<String> {
    let rows = written(&without_tests(&tokens(source)));
    declared_in_source(path)
        .filter_map(|event| no_longer_written(event, path, &rows))
        .collect()
}

fn undeclared(source: &str) -> Vec<String> {
    written(&tokens(source))
        .into_iter()
        .filter_map(|row| match row.name {
            Some(name) if READ_EVENTS.iter().any(|event| event.name == name) => None,
            Some(name) => Some(format!(
                "the fixture event {name} is not declared: add it with its writer to {DECLARED_IN}"
            )),
            None => Some(format!(
                "a fixture event with the fields {:?} has no literal name: make its message the event's name, without placeholders, so that it can be looked up in {DECLARED_IN}",
                row.fields
            )),
        })
        .collect()
}

fn logged_by(writer: Writer) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    store::Store::open(
        &state.path().join(wf::DATABASE_FILE),
        uuid::Uuid::from_u128(1),
    )
    .unwrap();
    let transcript = Transcript {
        tools: ["just check", "/opt/toy submit"]
            .map(|command| ToolCall {
                name: String::from("Bash"),
                input: serde_json::json!({"command": command}).to_string(),
            })
            .into(),
        ..Transcript::default()
    };
    let workspace = Path::new("/w");
    let submit_command = &["/opt/toy", "submit"].map(String::from);
    let (unit, attempt, effect, job) = (UnitId(1), 1, 5, jobs::JobId(70));
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    tracing::subscriber::with_default(
        tracing_subscriber::registry().with(layer),
        || match writer {
            Writer::LogSessionEnded => lane::log_session_ended(&lane::SessionEnded {
                unit,
                attempt,
                effect,
                job,
                workspace,
                submit_command,
                said: &Said::Silent,
                transcript: &transcript,
            }),
            Writer::LogReviewEnded => lane::log_review_ended(&lane::ReviewEnded {
                unit,
                attempt,
                effect,
                reviewed: &Reviewed::NoVerdict {
                    why: String::from("fixture"),
                },
                session: None,
                diffed_from: None,
                reviewer: Some(Reviewer {
                    job,
                    workspace,
                    submit_command,
                    transcript: &transcript,
                }),
            }),
            Writer::PrivateCodeIn(path) => panic!("{path} has no public function to call"),
        },
    );
    drop(guard);
    state
}

fn rows_in(state: &Path) -> Vec<Written> {
    logdb::Reader::open(&wf::log_path(state), None)
        .unwrap()
        .events(&logdb::Filter {
            limit: u32::MAX,
            ..logdb::Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|row| Written {
            name: Some(row.name),
            fields: row.fields.as_object().unwrap().keys().cloned().collect(),
        })
        .collect()
}

fn mined(state: &Path) -> String {
    let log = StateLog::open(state).unwrap();
    let calls = log.calls(None, &[]).unwrap();
    format!(
        "{:#?}\n{:#?}\n{:#?}\n{:#?}",
        calls.sessions,
        calls.workspaces,
        mining::friction(&calls),
        log.logged_sessions(None).unwrap()
    )
}

fn keep_only_what_is_declared(state: &Path, writer: Writer) {
    let log = rusqlite::Connection::open(wf::log_path(state)).unwrap();
    for row in rows_in(state) {
        let name = row.name.unwrap();
        let declared = READ_EVENTS
            .iter()
            .find(|event| event.writer == writer && event.name == name);
        let Some(declared) = declared else {
            log.execute("DELETE FROM event WHERE name = ?1", [&name])
                .unwrap();
            continue;
        };
        for field in &row.fields {
            if !declared.fields.contains(&field.as_str()) {
                log.execute(
                    "UPDATE event SET fields = json_remove(fields, '$.' || ?1) WHERE name = ?2",
                    [field, &name],
                )
                .unwrap();
            }
        }
    }
}

#[test]
fn what_mining_reads_is_still_written_by_the_public_functions() {
    let lost: Vec<String> = [
        (Writer::LogSessionEnded, "lane::log_session_ended"),
        (Writer::LogReviewEnded, "lane::log_review_ended"),
    ]
    .into_iter()
    .flat_map(|(writer, by)| {
        let state = logged_by(writer);
        let rows = rows_in(state.path());
        READ_EVENTS
            .iter()
            .filter(move |event| event.writer == writer)
            .filter_map(move |event| no_longer_written(event, by, &rows))
    })
    .collect();
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

#[test]
fn what_mining_reads_is_still_written_in_private_code() {
    let paths: BTreeSet<&str> = READ_EVENTS
        .iter()
        .filter_map(|event| match event.writer {
            Writer::PrivateCodeIn(path) => Some(path),
            Writer::LogSessionEnded | Writer::LogReviewEnded => None,
        })
        .collect();
    let lost: Vec<String> = paths
        .into_iter()
        .flat_map(|path| lost_from_source(path, &read(&root().join(path))))
        .collect();
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

#[test]
fn what_mining_finds_needs_no_event_or_field_that_is_not_declared() {
    for writer in [Writer::LogSessionEnded, Writer::LogReviewEnded] {
        let state = logged_by(writer);
        let from_every_field = mined(state.path());
        keep_only_what_is_declared(state.path(), writer);
        assert_eq!(
            mined(state.path()),
            from_every_field,
            "A reader uses an event or field that {DECLARED_IN} leaves out for {writer:?}: add it there"
        );
    }
}

#[test]
fn every_event_a_fixture_writes_is_declared() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let found: Vec<String> = std::fs::read_dir(tests)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .flat_map(|path| undeclared(&read(&path)))
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_renamed_event_or_a_dropped_field_names_the_event_the_field_and_the_reader() {
    let path = "crates/lane/src/tools.rs";
    let source = read(&root().join(path));
    for (from, to) in [
        ("\"check.tried\"", "\"check.attempted\""),
        ("\"check.tried\"\n", "\"check.attempted\"\n"),
        ("\"check.tried\"\n", "\"tried {check}\"\n"),
        ("verdict = answer.verdict(),", ""),
    ] {
        assert!(source.contains(from), "{path} holds no {from:?}");
        let lost = lost_from_source(path, &source.replace(from, to));
        assert_eq!(lost.len(), 1, "{lost:#?}");
        for named in ["check.tried", "verdict", "crates/mining/src/detectors.rs"] {
            assert!(lost[0].contains(named), "no {named} in: {}", lost[0]);
        }
    }
}

#[test]
fn a_fixture_event_that_is_not_declared_or_has_no_literal_name_is_refused() {
    let refused = undeclared(
        r#"fn fixture() {
            tracing::info!(name: "session.ended", unit = 1, "session.ended");
            tracing::info!(name: "session.finished", unit = 1, "session.finished");
            tracing::info!(name: "session.ended", unit = 1, "session.stopped");
            tracing::info!(name: NAME, unit = 1, "{NAME}");
            tracing::info!(name: "session.ended", unit = 1, "ended {unit}");
            tracing::info!(unit = 1, "session.ended");
            tracing::info!(name: "session.ended", unit = 1);
        }"#,
    );
    let expected = [
        "session.finished",
        "session.stopped",
        "no literal name",
        "no literal name",
    ];
    assert_eq!(refused.len(), expected.len(), "{refused:#?}");
    for (refused, named) in refused.iter().zip(expected) {
        assert!(refused.contains(named), "no {named} in: {refused}");
    }
}

#[test]
fn an_event_is_read_under_the_name_the_log_stores() {
    for (arguments, stored) in [
        (r#"name: "a.b", unit = 1, "c.d""#, Some("c.d")),
        (r#"name: "a.b", unit = 1, "c {}", unit"#, None),
        (r#"name: "a.b", unit = 1, message = "c.d""#, Some("c.d")),
        (r#"name: "a.b", unit = 1, message"#, None),
        (r#"name: "a.b", unit = 1"#, Some("a.b")),
        (r#"unit = 1, "c.d""#, Some("c.d")),
        ("unit = 1", None),
    ] {
        let event = event_in(&tokens(arguments));
        assert_eq!(event.name.as_deref(), stored, "{arguments}");
        assert_eq!(event.fields, [String::from("unit")].into(), "{arguments}");
    }
}

#[test]
fn a_source_is_read_for_every_form_of_field_and_not_for_its_tests() {
    let source = r#"
        #[cfg(test)]
        use other::thing;
        fn log() {
            tracing::info!(name: "a.b", unit = self.unit.0, check, %why, ?how, at.path = %p.display(), "a {}", hidden);
        }
        #[cfg(test)]
        mod tests {
            fn log() { tracing::info!(name: "only.in_tests", "only.in_tests"); }
        }
    "#;
    assert_eq!(
        written(&without_tests(&tokens(source))),
        [Written {
            name: None,
            fields: ["unit", "check", "why", "how", "at.path"]
                .map(String::from)
                .into(),
        }]
    );
}
