#![allow(clippy::print_stdout, clippy::print_stderr)]

use serde::Serialize;

pub trait Render: Serialize {
    fn human(&self) -> String;
}

#[derive(Debug, Clone, Copy)]
pub struct Output {
    pub json: bool,
    aside: bool,
}

impl Output {
    pub const ASIDE: Output = Output {
        json: false,
        aside: true,
    };

    pub const fn of(json: bool) -> Output {
        Output { json, aside: false }
    }

    pub fn show<T: Render>(self, value: &T) -> anyhow::Result<()> {
        let mut text = if self.json {
            serde_json::to_string(value)?
        } else {
            value.human()
        };
        if self.json || !text.ends_with('\n') {
            text.push('\n');
        }
        if self.aside {
            eprint!("{text}");
        } else {
            print!("{text}");
        }
        Ok(())
    }
}

pub fn hook_reply(reply: &serde_json::Value) {
    println!("{reply}");
}

pub fn error(error: &anyhow::Error) {
    eprintln!("error: {error:#}");
}

pub fn log_dropped(path: &str, error: &logdb::Error) {
    eprintln!("warning: not logging to {path}: {error}");
}
