use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use store::Store;
use tracker::Tracker;

use crate::output::{Output, Render};

pub struct Hand<'a> {
    pub(crate) store: &'a mut Store,
    pub(crate) state_dir: &'a Path,
    pub(crate) clock: &'a dyn Fn() -> Timestamp,
    pub(crate) root: Option<PathBuf>,
    pub(crate) gh: lane::Gh,
    pub(crate) out: Output,
}

impl Hand<'_> {
    pub fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(self.store)
    }

    pub fn state_dir(&self) -> &Path {
        self.state_dir
    }

    pub fn now(&self) -> Timestamp {
        (self.clock)()
    }

    pub fn root(&self) -> anyhow::Result<&Path> {
        self.root.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "this needs the factory's git checkout, and the directory it runs in is not in one"
            )
        })
    }

    pub fn checks_at(&mut self, rev: &str) -> anyhow::Result<crate::ChecksAt> {
        let root = self.root()?.to_path_buf();
        crate::checks::checks_at(self.store, &root, rev)
    }

    pub fn run_copy(&mut self) -> crate::RunCopy {
        crate::RunCopy::of_open_run(self.store, self.state_dir)
    }

    pub fn run_holds(&self, copy: &crate::RunCopy, rev: &str) -> crate::Holds {
        match self.root() {
            Ok(root) => copy.holds(root, rev),
            Err(error) => crate::Holds::CannotTell {
                why: error.to_string(),
            },
        }
    }

    pub fn failed_at(
        &mut self,
        rev: &str,
        check: &lane::RunCheck,
    ) -> anyhow::Result<Option<lane::FailedAt>> {
        let root = self.root()?.to_path_buf();
        Ok(lane::failed_at(self.store.sql()?, &root, rev, check)?)
    }

    pub fn say(&self, text: &str) -> anyhow::Result<()> {
        self.out.show(&Said {
            said: text.to_owned(),
        })
    }

    pub fn show(&self, human: &str, json: &Value) -> anyhow::Result<()> {
        self.out.show(&Shown {
            human: human.to_owned(),
            json: json.clone(),
        })
    }
}

#[derive(Serialize)]
struct Said {
    said: String,
}

impl Render for Said {
    fn human(&self) -> String {
        self.said.clone()
    }
}

struct Shown {
    human: String,
    json: Value,
}

impl Serialize for Shown {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.json.serialize(serializer)
    }
}

impl Render for Shown {
    fn human(&self) -> String {
        self.human.clone()
    }
}
