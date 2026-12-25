#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use test_services::{HttpServer, command_in_world};

const TOKEN: &str = "tk_synthetic0123456789abcdef";
const RECORDS_ITS_ARGUMENTS: &str = r#"#!/bin/sh
printf '%s\n' "$@" >> "$0.args"
PATH=${PATH#*:}
exec curl "$@"
"#;

struct Operator {
    dir: tempfile::TempDir,
}

impl Operator {
    fn new() -> Operator {
        let operator = Operator {
            dir: tempfile::tempdir().unwrap(),
        };
        os::write_program(operator.at("bin/curl"), RECORDS_ITS_ARGUMENTS).unwrap();
        operator
    }

    fn of(server: &HttpServer) -> Operator {
        let operator = Operator::new();
        std::fs::create_dir_all(operator.at("config/wf")).unwrap();
        std::fs::write(
            operator.file(),
            format!(
                "server = \"{}\"\ntopic = \"maps\"\ntoken_file = \"token\"\n",
                server.address()
            ),
        )
        .unwrap();
        std::fs::write(operator.at("config/wf/token"), TOKEN).unwrap();
        operator
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn file(&self) -> PathBuf {
        self.at("config/wf/ntfy.toml")
    }

    fn factory(&self, args: &[&str]) -> Output {
        let path = std::env::var("PATH").unwrap();
        let factory = env!("CARGO_BIN_EXE_question-factory");
        let output = command_in_world(factory, self.dir.path())
            .args(args)
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.at("state"))
            .env("XDG_CONFIG_HOME", self.at("config"))
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .output()
            .unwrap();
        for said in [&output.stdout, &output.stderr] {
            assert!(!holds_the_token(said), "{output:?}");
        }
        output
    }

    fn leaves_the_token_nowhere(&self) {
        let arguments = std::fs::read(self.at("bin/curl.args")).unwrap();
        assert!(!arguments.is_empty() && !holds_the_token(&arguments));
        assert!(self.at("state").is_dir());
        for file in files_under(&self.at("state")) {
            let holds = holds_the_token(&std::fs::read(&file).unwrap());
            assert!(!holds, "{} holds the token", file.display());
        }
    }
}

fn holds_the_token(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes).contains(TOKEN)
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[test]
fn a_test_message_arrives_and_what_the_server_answered_is_printed() {
    let answer = json!({"id": "m1", "event": "message", "topic": "maps"});
    let server = HttpServer::answering("200 OK", &answer.to_string()).unwrap();
    let operator = Operator::of(&server);
    let output = operator.factory(&["--json", "ntfy", "test"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"server": server.address(), "answer": answer, "reply_topic": null})
    );
    let heard = server.heard();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].head.contains(TOKEN), "{heard:?}");
    let sent: Value = serde_json::from_str(&heard[0].body).unwrap();
    assert_eq!(sent["topic"], "maps");
    operator.leaves_the_token_nowhere();
}

#[test]
fn a_test_also_reads_the_reply_topic_and_fails_when_it_may_not() {
    let answer = json!({"id": "m1", "event": "message", "topic": "maps"}).to_string();
    for (status, code) in [("200 OK", 0), ("403 Forbidden", 1)] {
        let answer = answer.clone();
        let server = HttpServer::answering_with(move |request| {
            if request
                .head
                .starts_with("GET /replies/json?poll=1&since=none ")
            {
                (status.to_owned(), String::new())
            } else {
                (String::from("200 OK"), answer.clone())
            }
        })
        .unwrap();
        let operator = Operator::of(&server);
        let file = std::fs::read_to_string(operator.file()).unwrap();
        std::fs::write(
            operator.file(),
            format!("{file}reply_topic = \"replies\"\n"),
        )
        .unwrap();
        let output = operator.factory(&["ntfy", "test"]);
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert_eq!(server.heard().len(), 2);
        let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        assert!(said.contains("replies"), "{said}");
    }
}

#[test]
fn a_test_message_the_server_refuses_fails_with_its_words() {
    let refusal = json!({"code": 40301, "error": format!("forbidden for {TOKEN}")});
    let server = HttpServer::answering("403 Forbidden", &refusal.to_string()).unwrap();
    let operator = Operator::of(&server);
    let output = operator.factory(&["ntfy", "test"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    for part in [server.address(), "403", "forbidden for (hidden)"] {
        assert!(said.contains(part), "{said}");
    }
    operator.leaves_the_token_nowhere();
}

#[test]
fn a_test_with_no_file_fails_and_names_the_file_to_write() {
    let operator = Operator::new();
    let output = operator.factory(&["ntfy", "test"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains(operator.file().to_str().unwrap()), "{said}");
    assert!(!operator.at("bin/curl.args").exists());
}

#[test]
fn the_line_that_adds_the_command_also_gives_the_factory_its_sender() {
    let output = Operator::new().factory(&["describe"]);
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(said.contains("the factory's own sender"), "{output:?}");
}
