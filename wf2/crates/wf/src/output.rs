#![allow(clippy::print_stdout, clippy::print_stderr)]

use serde::Serialize;

pub trait Render: Serialize {
    fn human(&self) -> String;
}

#[derive(Debug, Clone, Copy)]
pub struct Output {
    pub json: bool,
}

impl Output {
    pub fn show<T: Render>(self, value: &T) -> anyhow::Result<()> {
        if self.json {
            println!("{}", serde_json::to_string(value)?);
        } else {
            let text = value.human();
            if text.ends_with('\n') {
                print!("{text}");
            } else {
                println!("{text}");
            }
        }
        Ok(())
    }
}

pub fn error(error: &anyhow::Error) {
    eprintln!("error: {error:#}");
}

pub fn log_dropped(path: &str, error: &logdb::Error) {
    eprintln!("warning: not logging to {path}: {error}");
}
