#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::Path;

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

    fn text<T: Render>(self, value: &T) -> anyhow::Result<String> {
        let mut text = if self.json {
            serde_json::to_string(value)?
        } else {
            value.human()
        };
        if self.json || !text.ends_with('\n') {
            text.push('\n');
        }
        Ok(text)
    }

    pub fn show<T: Render>(self, value: &T) -> anyhow::Result<()> {
        let text = self.text(value)?;
        if self.aside {
            eprint!("{text}");
        } else {
            print!("{text}");
        }
        Ok(())
    }

    pub fn show_if_still_reading<T: Render>(self, value: &T) -> anyhow::Result<()> {
        let text = self.text(value)?;
        self.write_as_it_goes(|to| Ok(to.write_all(text.as_bytes())?))
    }

    pub fn write_as_it_goes(
        self,
        write: impl FnOnce(&mut dyn Write) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut to = BufWriter::new(io::stdout().lock());
        let written = write(&mut to).and_then(|()| Ok(to.flush()?));
        match written {
            Err(error) if reader_has_left(&error) => Ok(()),
            written => written,
        }
    }
}

fn reader_has_left(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .any(|cause| cause.kind() == ErrorKind::BrokenPipe)
}

pub fn hook_reply(reply: &serde_json::Value) {
    println!("{reply}");
}

pub fn error(error: &anyhow::Error) {
    eprintln!("error: {error:#}");
}

pub fn step(line: &str) {
    let _ = io::stderr().write_all(format!("{line}\n").as_bytes());
}

pub fn state_dir_not_ignored(file: &Path, error: &io::Error) {
    eprintln!(
        "warning: git may add or clean away the state directory: cannot write {}: {error}",
        file.display()
    );
}

pub fn log_dropped(path: &str, error: &logdb::Error) {
    eprintln!("warning: not logging to {path}: {error}");
}
