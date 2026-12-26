use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use lane::{NewTree, PersonsTrees, Prepared};
use serde::Serialize;

use super::Factory;
use crate::cli::{NewTreeArgs, TreesCommand};
use crate::output::{Output, Render};

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum When {
    Now,
    Before,
    FactoryNamesNothing,
}

impl From<&Prepared> for When {
    fn from(prepared: &Prepared) -> When {
        match prepared {
            Prepared::Now => When::Now,
            Prepared::Before { .. } => When::Before,
            Prepared::FactoryNamesNothing => When::FactoryNamesNothing,
        }
    }
}

const NAMES_NOTHING: &str = "The factory names nothing to prepare a work tree with (Factory::prepare), so it holds only what git tracks.";

#[derive(Serialize)]
struct Made {
    branch: String,
    branch_is_new: bool,
    commit: String,
    work_tree: PathBuf,
    prepared: When,
}

impl Render for Made {
    fn human(&self) -> String {
        let made = if self.branch_is_new {
            format!("Made branch {} at {}", self.branch, self.commit)
        } else {
            format!("Used branch {} as it is, at {}", self.branch, self.commit)
        };
        let prepared = match self.prepared {
            When::Now | When::Before => "Its work tree is prepared:",
            When::FactoryNamesNothing => NAMES_NOTHING,
        };
        format!("{made}\n{prepared}\n{}", self.work_tree.display())
    }
}

#[derive(Serialize)]
struct PreparedHere {
    work_tree: PathBuf,
    prepared: When,
    noted_in: Option<PathBuf>,
}

impl Render for PreparedHere {
    fn human(&self) -> String {
        let tree = self.work_tree.display();
        match (self.prepared, &self.noted_in) {
            (When::FactoryNamesNothing, _) => String::from(NAMES_NOTHING),
            (_, None) => format!("Prepared {tree}"),
            (_, Some(noted_in)) => format!(
                "{tree} was prepared before, so nothing changed. To have it prepared again, delete {} first",
                noted_in.display()
            ),
        }
    }
}

impl Factory {
    pub(super) fn trees(
        &self,
        command: &TreesCommand,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let main = crate::logging::main_checkout()
            .context("trees takes what git ignores from the factory's main checkout")?;
        let here = crate::logging::git_toplevel()
            .context("no git checkout here: run it inside one of the project's")?;
        let trees = PersonsTrees {
            main: &main,
            state_dir,
            prepare: self.prepare,
        };
        match command {
            TreesCommand::New(NewTreeArgs { name, from }) => {
                let made = trees.make(&NewTree {
                    branch: name,
                    from: from.as_deref(),
                    asked_in: &here,
                })?;
                out.show(&Made {
                    branch: name.clone(),
                    branch_is_new: made.branch_is_new,
                    commit: made.commit,
                    prepared: When::from(&made.prepared),
                    work_tree: made.path,
                })?;
            }
            TreesCommand::Prepare => {
                let prepared = trees.prepare(&here)?;
                out.show(&PreparedHere {
                    work_tree: here,
                    prepared: When::from(&prepared),
                    noted_in: match prepared {
                        Prepared::Before { noted_in } => Some(noted_in),
                        Prepared::Now | Prepared::FactoryNamesNothing => None,
                    },
                })?;
            }
        }
        Ok(ExitCode::SUCCESS)
    }
}
