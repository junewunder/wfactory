use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::commands::DATABASE_FILE;
use crate::output::Render;

pub const NO_STATE_EXIT: u8 = 4;

const ANY_PROGRAM_MAKES_IT_WITH: [&str; 2] = ["tracker add", "job run"];
const A_FACTORY_ALSO_WITH: [&str; 3] = ["mcp --install", "up", "lane"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhereNoStateIs {
    MakesOne,
    Fails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChosenBy {
    Flag,
    Variable,
    MainCheckout,
    CurrentDirectory,
}

impl ChosenBy {
    pub fn who_gave(dir: &Path, variable: Option<&OsStr>) -> ChosenBy {
        if variable == Some(dir.as_os_str()) {
            ChosenBy::Variable
        } else {
            ChosenBy::Flag
        }
    }

    fn why(self) -> &'static str {
        match self {
            ChosenBy::Flag => "which --state-dir names",
            ChosenBy::Variable => "which WF_STATE_DIR names",
            ChosenBy::MainCheckout => "the place for it in this repository's main checkout",
            ChosenBy::CurrentDirectory => {
                "the place for it in the current directory, which is in no git checkout"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateDirFound {
    pub dir: PathBuf,
    pub chosen_by: ChosenBy,
}

impl StateDirFound {
    pub fn refuse_without_state(&self) -> Result<(), NoState> {
        if self.dir.join(DATABASE_FILE).try_exists().unwrap_or(true) {
            return Ok(());
        }
        Err(NoState {
            state_dir: std::path::absolute(&self.dir).unwrap_or_else(|_| self.dir.clone()),
            chosen_by: self.chosen_by,
            directory_exists: self.dir.is_dir(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "there is no factory state in {}, {}: {}. This command only reads, so it made nothing. {} make the state, and in a factory's own program {} do too. To read a factory that has one, run this in its checkout or name its state directory with --state-dir",
    state_dir.display(),
    chosen_by.why(),
    if *directory_exists { "the directory holds no state.db" } else { "the directory does not exist" },
    ANY_PROGRAM_MAKES_IT_WITH.join(" and "),
    A_FACTORY_ALSO_WITH.join(", ")
)]
pub struct NoState {
    state_dir: PathBuf,
    chosen_by: ChosenBy,
    directory_exists: bool,
}

#[derive(Debug, Serialize)]
pub struct NoStateShown<'a> {
    no_state: NoStateFields<'a>,
}

#[derive(Debug, Serialize)]
struct NoStateFields<'a> {
    state_dir: &'a Path,
    chosen_by: ChosenBy,
    directory_exists: bool,
    made_by: Vec<&'static str>,
    message: String,
}

impl NoState {
    pub fn shown(&self) -> NoStateShown<'_> {
        NoStateShown {
            no_state: NoStateFields {
                state_dir: &self.state_dir,
                chosen_by: self.chosen_by,
                directory_exists: self.directory_exists,
                made_by: [&ANY_PROGRAM_MAKES_IT_WITH[..], &A_FACTORY_ALSO_WITH].concat(),
                message: self.to_string(),
            },
        }
    }
}

impl Render for NoStateShown<'_> {
    fn human(&self) -> String {
        self.no_state.message.clone()
    }
}
