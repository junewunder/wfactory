#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use wf::{Gh, Value, json};

const FAKE_GH: &str = include_str!("../../../tests/support/pieces_gh.py");

const NOW: &str = "2026-01-01T00:00:00Z";

pub struct Fake {
    dir: tempfile::TempDir,
    clock: lane::SharedClock,
}

impl Fake {
    pub fn new() -> Fake {
        let fake = Fake {
            dir: tempfile::tempdir().unwrap(),
            clock: lane::SharedClock::new(lane::VirtualClock::new(NOW.parse().unwrap())),
        };
        os::write_program(fake.at("gh"), FAKE_GH).unwrap();
        fake
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }

    pub fn gh(&self) -> Gh {
        Gh {
            program: self.at("gh"),
            backoff: lane::Backoff {
                file: Some(self.at("github.json")),
                patience: Duration::ZERO,
                ..lane::Backoff::default()
            },
            clock: self.clock.clone(),
            ..crate::github()
        }
    }

    pub fn holds(&self, name: &str, value: &Value) {
        std::fs::write(self.at(name), value.to_string()).unwrap();
    }

    pub fn held(&self, name: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.at(name)).unwrap()).unwrap()
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        if self.at("calls").exists() {
            serde_json::from_value(self.held("calls")).unwrap()
        } else {
            Vec::new()
        }
    }

    pub fn writes(&self) -> Vec<Vec<String>> {
        let writes = |call: &Vec<String>| call.iter().any(|arg| arg == "POST");
        self.calls().into_iter().filter(writes).collect()
    }

    pub fn links_written(&self) -> Vec<(String, String)> {
        self.writes()
            .into_iter()
            .filter(|call| call.iter().any(|arg| arg == "-F"))
            .map(|call| (call[4].clone(), call[6].clone()))
            .collect()
    }
}

pub fn someones_issue(number: u64, by: &str, body: &str) -> Value {
    json!({
        "id": 9000 + number,
        "node_id": format!("I_{number}"),
        "number": number,
        "title": "Someone's issue",
        "body": body,
        "labels": [],
        "by": by
    })
}
