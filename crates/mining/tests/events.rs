#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use lane::{Reviewed, Reviewer, Said, ToolCall, Transcript};
use mining::{READ_EVENTS, READ_SPANS, ReadEvent, ReadSpan, StateLog, Writer};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use strum::IntoEnumIterator;
use tracing_subscriber::layer::SubscriberExt;
use tracker::UnitId;

const EVENT_MACROS: [&str; 6] = ["trace", "debug", "info", "warn", "error", "event"];
const SPAN_MACROS: [&str; 6] = [
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
    "span",
];
const DECLARED_IN: &str = "READ_EVENTS in crates/mining/src/events.rs";
const SPANS_DECLARED_IN: &str = "READ_SPANS in crates/mining/src/events.rs";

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
    calls_of(&EVENT_MACROS, event_in, tokens)
}

fn opened(tokens: &[TokenTree]) -> Vec<Written> {
    calls_of(&SPAN_MACROS, span_in, tokens)
}

fn calls_of(
    macros: &[&str],
    read: fn(&[TokenTree]) -> Written,
    tokens: &[TokenTree],
) -> Vec<Written> {
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let TokenTree::Group(group) = token else {
            continue;
        };
        let inside: Vec<TokenTree> = group.stream().into_iter().collect();
        let is_call = at >= 2
            && is_punct(tokens.get(at - 1), '!')
            && matches!(&tokens[at - 2], TokenTree::Ident(ident)
                if macros.contains(&ident.to_string().as_str()));
        if is_call {
            found.push(read(&inside));
        }
        found.extend(calls_of(macros, read, &inside));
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

fn span_in(arguments: &[TokenTree]) -> Written {
    let mut arguments = arguments.split(|token| is_punct(Some(token), ','));
    let name = arguments.find_map(|argument| match argument {
        [name @ TokenTree::Literal(_)] => Some(literal_name(name)),
        _ => None,
    });
    Written {
        name: name.flatten(),
        fields: arguments.filter_map(field_in).collect(),
    }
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

fn lost(name: &str, fields: &[&str], rows: &[Written]) -> Option<String> {
    let missing = rows
        .iter()
        .filter(|row| row.name.as_deref() == Some(name))
        .map(|row| {
            fields
                .iter()
                .copied()
                .filter(|field| !row.fields.contains(*field))
                .collect::<Vec<_>>()
        })
        .min_by_key(Vec::len);
    match missing {
        Some(fields) if fields.is_empty() => None,
        Some(fields) => Some(format!("without its field {}", fields.join(", "))),
        None => Some(format!(
            "nowhere, so its fields {} are lost",
            fields.join(", ")
        )),
    }
}

fn no_longer_written(event: &ReadEvent, by: &str, rows: &[Written]) -> Option<String> {
    let lost = lost(event.name, event.fields, rows)?;
    Some(format!(
        "{by} writes the event {} {lost}: mining would count zero without a word. The log stores an event under its message, and under name: only when it has no message. Write it again, or update {} and then {DECLARED_IN}",
        event.name, event.reader
    ))
}

fn no_longer_opened(span: &ReadSpan, rows: &[Written]) -> Option<String> {
    let lost = lost(span.name, span.fields, rows)?;
    Some(format!(
        "{} opens the span {} {lost}: mining would lose what ran inside it. Open it again, or update {} and then {SPANS_DECLARED_IN}",
        span.opened_in, span.name, span.reader
    ))
}

fn declared_in_source(path: &str) -> impl Iterator<Item = &'static ReadEvent> {
    READ_EVENTS
        .iter()
        .filter(move |event| matches!(event.writer, Writer::PrivateCodeIn(file) if file == path))
}

fn lost_from_source(path: &str, source: &str) -> Vec<String> {
    let source = without_tests(&tokens(source));
    let events = written(&source);
    let spans = opened(&source);
    declared_in_source(path)
        .filter_map(|event| no_longer_written(event, path, &events))
        .chain(
            READ_SPANS
                .iter()
                .filter(|span| span.opened_in == path)
                .filter_map(|span| no_longer_opened(span, &spans)),
        )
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
    let transcript = Transcript {
        tools: ["just check", "/opt/toy submit"]
            .map(|command| ToolCall {
                name: String::from("Bash"),
                input: serde_json::json!({"command": command}).to_string(),
                ..ToolCall::default()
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
                what_else: None,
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
        .chain(READ_SPANS.iter().map(|span| span.opened_in))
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
        store::Store::open(
            &state.path().join(wf::DATABASE_FILE),
            uuid::Uuid::from_u128(1),
        )
        .unwrap();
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
        for named in [
            "check.tried",
            "verdict",
            "crates/mining/src/check_reruns.rs",
        ] {
            assert!(lost[0].contains(named), "no {named} in: {}", lost[0]);
        }
    }
}

#[test]
fn a_renamed_span_or_its_dropped_field_names_the_span_the_field_and_the_reader() {
    let path = "crates/wf/src/factory/mcp.rs";
    let source = read(&root().join(path));
    let span = r#"info_span!("owner_session", owner_session)"#;
    assert!(source.contains(span), "{path} holds no {span}");
    for (to, how) in [
        (
            r#"info_span!("owner_server", owner_session)"#,
            "nowhere, so its fields owner_session",
        ),
        (
            r#"info_span!("owner_session", server = owner_session)"#,
            "without its field owner_session",
        ),
        (
            r#"info_span!("owner_session")"#,
            "without its field owner_session",
        ),
        (
            r#"info!(owner_session, "owner_session")"#,
            "nowhere, so its fields owner_session",
        ),
    ] {
        let lost = lost_from_source(path, &source.replace(span, to));
        assert_eq!(lost.len(), 1, "{to}: {lost:#?}");
        for named in [
            "the span owner_session",
            how,
            "StateLog::owner_sessions in crates/mining/src/owners.rs",
        ] {
            assert!(lost[0].contains(named), "no {named} in: {}", lost[0]);
        }
    }
}

#[test]
fn a_span_is_read_under_its_first_literal_with_the_fields_after_it() {
    for arguments in [
        r#""a.b", unit = 1, %why"#,
        r#"Level::INFO, "a.b", unit = 1, %why"#,
        r#"target: "c.d", parent: &outer, "a.b", unit = 1, %why"#,
    ] {
        let span = span_in(&tokens(arguments));
        assert_eq!(span.name.as_deref(), Some("a.b"), "{arguments}");
        assert_eq!(
            span.fields,
            ["unit", "why"].map(String::from).into(),
            "{arguments}"
        );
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

const NO_REASON_FOR_IDLING: [&str; 6] = [
    "lane.handed_back_outside_labels",
    "lane.kind_wont_fit",
    "lane.pause_not_recorded",
    "lane.probe_failed",
    "lane.ready_under_other_labels",
    "lane.resumed",
];

#[test]
fn every_event_a_lane_logs_between_units_is_counted_as_a_reason_or_known_to_be_none() {
    let unknown: Vec<String> = ["crates/lane/src/work.rs", "crates/lane/src/outage.rs"]
        .into_iter()
        .flat_map(|path| written(&without_tests(&tokens(&read(&root().join(path))))))
        .filter_map(|event| event.name)
        .filter(|name| name.starts_with("lane."))
        .filter(|name| !NO_REASON_FOR_IDLING.contains(&name.as_str()))
        .filter(|name| !mining::Idle::iter().any(|idle| idle.event() == Some(name)))
        .collect();
    assert!(
        unknown.is_empty(),
        "spent lanes would call a lane that logged one of these idle for no reason: {}. Add a reason to Idle in crates/mining/src/lanes_spent.rs and to {DECLARED_IN}, or name the event in NO_REASON_FOR_IDLING",
        unknown.join(", ")
    );
}

#[test]
fn every_reason_spent_lanes_counts_is_declared() {
    let undeclared: Vec<&str> = mining::Idle::iter()
        .filter_map(mining::Idle::event)
        .filter(|name| !READ_EVENTS.iter().any(|event| event.name == *name))
        .collect();
    assert!(
        undeclared.is_empty(),
        "add these to {DECLARED_IN}: {}",
        undeclared.join(", ")
    );
}
