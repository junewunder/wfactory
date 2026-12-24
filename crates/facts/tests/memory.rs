#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufReader, Read};

use facts::{NamedChecks, facts_of};
use serde_json::json;

const LINES: usize = 1_500;
const LINE_BYTES: usize = 16 << 10;
const MAY_GROW_BY_KB: u64 = 6 << 10;

struct Endless {
    n: usize,
    line: Vec<u8>,
    at: usize,
}

impl Endless {
    fn write_line(&mut self) {
        let call_never_answered = json!({
            "type": "assistant", "uuid": format!("line-{}", self.n), "sessionId": "one",
            "timestamp": "2026-01-01T00:00:00Z",
            "message": {"id": format!("reply-{}", self.n), "model": "a-model", "content": [{
                "type": "tool_use", "id": format!("call-{}", self.n), "name": "Bash",
                "input": {"command": "make check", "description": "x".repeat(LINE_BYTES)}
            }]}
        });
        self.line = format!("{call_never_answered}\n").into_bytes();
        self.at = 0;
        self.n += 1;
    }
}

impl Read for Endless {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.line.len() {
            if self.n == LINES {
                return Ok(0);
            }
            self.write_line();
        }
        let taken = into.len().min(self.line.len() - self.at);
        into[..taken].copy_from_slice(&self.line[self.at..self.at + taken]);
        self.at += taken;
        Ok(taken)
    }
}

fn most_memory_held_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let held = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap();
    held.trim().trim_end_matches(" kB").parse().unwrap()
}

#[test]
fn a_transcript_of_24_megabytes_is_read_in_the_memory_of_a_few_lines() {
    let named = NamedChecks::new([vec![String::from("make"), String::from("check")]]);
    let transcript = Endless {
        n: 0,
        line: Vec::new(),
        at: 0,
    };
    let before = most_memory_held_kb();
    let facts = facts_of("one", BufReader::new(transcript), &named).unwrap();
    let grown = most_memory_held_kb() - before;
    assert_eq!(facts.calls, Some(LINES as u64));
    assert_eq!(facts.checks.unwrap().unknown, LINES as u64);
    assert!(
        grown < MAY_GROW_BY_KB,
        "reading {LINES} lines of {LINE_BYTES} bytes took {grown} kB more: keep nothing of a line once its events are counted"
    );
}
