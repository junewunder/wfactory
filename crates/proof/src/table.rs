use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Arg, ArgMatches, value_parser};

use crate::git;

const TABLE_IN: &str = "table-in";

pub fn arg() -> Arg {
    Arg::new(TABLE_IN)
        .long(TABLE_IN)
        .value_name("DIR")
        .value_parser(value_parser!(PathBuf))
        .help("Also write what is found to a file in this directory, named after this proof and the candidate's commit. In the work tree, name a directory git ignores. With no answer there is no such file")
}

pub fn table_file_name(proof: &str, candidate: &str) -> String {
    format!("{proof}-{candidate}.txt")
}

pub struct Table {
    file: Option<PathBuf>,
}

impl Table {
    pub fn begin(proof: &str, dir: &Path, matches: &ArgMatches) -> anyhow::Result<Table> {
        let Some(table_in) = matches.get_one::<PathBuf>(TABLE_IN) else {
            return Ok(Table { file: None });
        };
        let candidate = git::commit(dir, "HEAD")?;
        let file = dir.join(table_in).join(table_file_name(proof, &candidate));
        match std::fs::remove_file(&file) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(error).with_context(|| format!("cannot remove the earlier {}", file.display()))
            }
            _ => Ok(Table { file: Some(file) }),
        }
    }

    pub fn print(&self, found: &str) -> anyhow::Result<()> {
        if let Some(file) = &self.file {
            std::fs::write(file, found)
                .with_context(|| format!("cannot write what was found to {}", file.display()))?;
        }
        std::io::stdout()
            .write_all(found.as_bytes())
            .context("cannot print what was found")
    }
}
