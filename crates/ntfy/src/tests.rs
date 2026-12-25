use std::path::PathBuf;

use serde_json::{Value, json};
use test_services::HttpServer;
use wf::{Message, MessageKind, MessageOption, NewsKind, QuietHours};

use crate::operator_file::quiet_hours;
use crate::sender::Sender;

mod replies;

const TOKEN: &str = "tk_synthetic/0123456789abcdef";
const ACCEPTED: &str = r#"{"id":"m1","event":"message","topic":"maps"}"#;
const RECORDS_ITS_ARGUMENTS: &str = r#"#!/bin/sh
printf '%s\n' "$@" >> "$0.args"
exec curl "$@"
"#;

struct Operator {
    dir: tempfile::TempDir,
}

impl Operator {
    fn with_no_file() -> Operator {
        let operator = Operator {
            dir: tempfile::tempdir().unwrap(),
        };
        os::write_program(operator.curl(), RECORDS_ITS_ARGUMENTS).unwrap();
        operator
    }

    fn who_wrote(file: &str) -> Operator {
        let operator = Operator::with_no_file();
        std::fs::write(operator.file(), file).unwrap();
        std::fs::write(operator.dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
        operator
    }

    fn of(server: &HttpServer) -> Operator {
        Operator::who_wrote(&format!(
            "server = \"{}/\"\ntopic = \"maps\"\ntoken_file = \"token\"\n",
            server.address()
        ))
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("ntfy.toml")
    }

    fn curl(&self) -> PathBuf {
        self.dir.path().join("recording-curl")
    }

    fn sends(&self, line: &str) -> Result<(), String> {
        let option = |key: &str, label: &str| MessageOption {
            key: key.to_owned(),
            label: label.to_owned(),
            reply: None,
        };
        Sender::with(self.file(), self.curl()).send(&Message {
            kind: MessageKind::News(NewsKind::QuestionAsked),
            factory: String::from("toy"),
            line: line.to_owned(),
            options: vec![option("short", "Short ones"), option("long", "Long ones")],
            held: Vec::new(),
        })
    }

    fn is_refused(&self) -> String {
        let why = self.sends("question asked: Which names?").unwrap_err();
        assert!(!why.contains(TOKEN), "{why}");
        why
    }

    fn arguments_of_curl(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("recording-curl.args")).unwrap_or_default()
    }
}

#[test]
fn a_question_arrives_with_its_title_and_topic_whatever_letters_the_title_has() {
    let server = HttpServer::answering("200 OK", ACCEPTED).unwrap();
    let operator = Operator::of(&server);
    let title = "Is \"a\\b\"\r\nor 'ü',\n\turl = \"http://elsewhere\" the name? {x} [1-2] @file %{http_code}";
    assert_eq!(operator.sends(title), Ok(()));
    let heard = server.heard();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].head.starts_with("POST / "), "{heard:?}");
    assert_eq!(
        serde_json::from_str::<Value>(&heard[0].body).unwrap(),
        json!({
            "topic": "maps",
            "title": "toy: question asked",
            "message": format!("{title}\n- Short ones\n- Long ones"),
        })
    );
}

#[test]
fn the_token_reaches_the_server_and_no_argument_of_curl_and_no_log_line() {
    let server = HttpServer::answering("200 OK", ACCEPTED).unwrap();
    let operator = Operator::of(&server);
    let log = operator.dir.path().join("log.db");
    let (layer, guard) =
        logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
    test_log::captured_by(layer, || operator.sends("Which names?")).unwrap();
    drop(guard);
    let head = &server.heard()[0].head;
    assert!(
        head.contains(&format!("Authorization: Bearer {TOKEN}\r\n")),
        "{head}"
    );
    assert_eq!(operator.arguments_of_curl(), "--disable\n--config\n-\n");
    let logged = std::fs::read(&log).unwrap();
    assert!(
        !String::from_utf8_lossy(&logged).contains(TOKEN),
        "the log holds the token"
    );
}

#[test]
fn a_refusal_is_told_in_the_servers_words_with_its_address_and_without_the_token() {
    let answers = [
        json!({"code": 40301, "http": 403, "error": format!("forbidden for {TOKEN}")}).to_string(),
        format!(
            r#"{{"error":"forbidden for {}"}}"#,
            TOKEN.replace('/', "\\/")
        ),
        format!("forbidden for {TOKEN}"),
    ];
    for answer in answers {
        let server = HttpServer::answering("403 Forbidden", &answer).unwrap();
        assert_eq!(
            Operator::of(&server).is_refused(),
            format!(
                "{} refused the message with 403: forbidden for (hidden)",
                server.address()
            )
        );
    }
}

#[test]
fn an_answer_that_is_no_ntfy_servers_is_no_acceptance() {
    for (status, body) in [
        ("200 OK", "<html>sign in first</html>"),
        ("302 Found", "sign in first"),
    ] {
        let server = HttpServer::answering(status, body).unwrap();
        let why = Operator::of(&server).is_refused();
        assert!(
            why.contains(server.address()) && why.contains("sign in first"),
            "{why}"
        );
    }
}

#[test]
fn a_server_that_is_not_there_is_named_with_what_curl_says() {
    let operator = Operator::who_wrote(
        "server = \"http://127.0.0.1:1\"\ntopic = \"maps\"\ntoken_file = \"token\"\n",
    );
    let why = operator.is_refused();
    assert!(
        why.starts_with("http://127.0.0.1:1 was not reached: curl: (7)"),
        "{why}"
    );
}

#[test]
fn with_no_file_nothing_is_sent_and_nothing_fails() {
    let operator = Operator::with_no_file();
    assert_eq!(operator.sends("Which names?"), Ok(()));
    assert_eq!(operator.arguments_of_curl(), "");
}

#[test]
fn a_file_that_cannot_be_used_is_named_with_what_to_change_and_quotes_no_token() {
    let token_as_a_path = format!(
        "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\ntoken_file = \"{}\"",
        TOKEN
    );
    let token_in_the_address =
        format!("server = \"https://me:{TOKEN}@ntfy.example.org\"\ntopic = \"maps\"");
    let token_in_the_file =
        format!("server = \"https://ntfy.example.org\"\ntopic = \"maps\"\ntoken = \"{TOKEN}\"");
    for (file, says) in [
        (token_as_a_path.as_str(), "a file of its own"),
        (&token_in_the_address, "the file token_file names"),
        (&token_in_the_file, "unknown field `token`"),
        ("topic = \"maps\"", "missing field `server`"),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\nquiet_hours = \"23-8\"",
            "quiet_hours: \"23-8\" is not hours of the day",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\nring_anyway = [\"branch_broken\"]",
            "add quiet_hours",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\nquiet_hours = \"23:00-08:00\"\nring_anyway = [\"branch\"]",
            "\"branch\", which is no kind of news: use any of question_asked,",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\nreply_topic = \"maps\"",
            "name a second one",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\nreply_topic = \"my maps\"",
            "reply_topic is not a name",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\nreply_token_file = \"token\"",
            "add reply_topic",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\ntoken_file = \"token\"\nreply_topic = \"replies\"\nreply_token_file = \"token\"",
            "hold the same token",
        ),
        (
            "server = \"ntfy.example.org\"\ntopic = \"maps\"",
            "begins with https://",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"my maps\"",
            "topic is not a name",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\ntoken_file = \"nowhere\"",
            "cannot read the access token from",
        ),
        (
            "server = \"https://ntfy.example.org\"\ntopic = \"maps\"\ntoken_file = \"ntfy.toml\"",
            "holds no access token",
        ),
    ] {
        let operator = Operator::who_wrote(file);
        let why = operator.is_refused();
        assert!(
            why.contains(says) && why.contains(operator.file().to_str().unwrap()),
            "{why}"
        );
        assert_eq!(operator.arguments_of_curl(), "");
    }
}

#[test]
fn a_text_longer_than_ntfy_takes_is_cut_between_letters() {
    let server = HttpServer::answering("200 OK", ACCEPTED).unwrap();
    Operator::of(&server).sends(&"ü".repeat(4000)).unwrap();
    let body: Value = serde_json::from_str(&server.heard()[0].body).unwrap();
    assert_eq!(body["message"], format!("{}…", "ü".repeat(1500)));
}

#[test]
fn quiet_hours_come_from_the_operators_file_with_the_kinds_that_ring_anyway() {
    let read = |lines: &str| {
        let file = format!("server = \"https://ntfy.example.org\"\ntopic = \"maps\"\n{lines}");
        quiet_hours(&Operator::who_wrote(&file).file())
    };
    let night = QuietHours::new("23:00-08:00".parse().unwrap());
    assert_eq!(read("quiet_hours = \"23:00-08:00\""), Some(night.clone()));
    assert_eq!(
        read(crate::operator_file::QUIET_EXAMPLE),
        Some(night.clone())
    );
    assert_eq!(
        read("quiet_hours = \"23:00-08:00\"\nring_anyway = [\"question_asked\"]"),
        Some(QuietHours {
            ring_anyway: [NewsKind::QuestionAsked].into(),
            ..night
        })
    );
    assert_eq!(read(""), None);
    assert_eq!(read("quiet_hours = \"at night\""), None);
    assert_eq!(quiet_hours(&Operator::with_no_file().file()), None);
}

#[test]
fn what_was_held_arrives_as_one_message_with_a_line_for_each_title() {
    let server = HttpServer::answering("200 OK", ACCEPTED).unwrap();
    let operator = Operator::of(&server);
    let sent = Sender::with(operator.file(), operator.curl()).send(&Message {
        kind: MessageKind::HeldInQuietHours,
        factory: String::from("toy"),
        line: String::from("held in the quiet hours: 2 stuck units"),
        options: Vec::new(),
        held: vec![String::from("Name the maps"), String::from("Fold the maps")],
    });
    assert_eq!(sent, Ok(()));
    assert_eq!(
        serde_json::from_str::<Value>(&server.heard()[0].body).unwrap(),
        json!({
            "topic": "maps",
            "title": "toy: held in quiet hours",
            "message": "held in the quiet hours: 2 stuck units\n- Name the maps\n- Fold the maps",
        })
    );
}
