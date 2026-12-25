use std::path::{Path, PathBuf};
use std::sync::Arc;

use lane::{Finding, Script, SessionEnv, Submitted, Transcript, Worker};

pub const PROGRAM: &str = "a-scripted-session";

type Does = Arc<dyn Fn(&Path) + Send + Sync>;

#[derive(Clone, Default)]
pub struct Session {
    pub(crate) does: Vec<Does>,
    pub(crate) says: Option<(Submitted, String)>,
    pub(crate) finds: Vec<Finding>,
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    pub fn does(mut self, act: impl Fn(&Path) + Send + Sync + 'static) -> Session {
        self.does.push(Arc::new(act));
        self
    }

    pub fn writes(self, file: &str, content: &str) -> Session {
        let (file, content) = (PathBuf::from(file), content.to_owned());
        self.does(move |tree| {
            let path = tree.join(&file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &content).unwrap();
        })
    }

    pub fn says(mut self, outcome: Submitted, report: &str) -> Session {
        self.says = Some((outcome, report.to_owned()));
        self
    }

    pub fn done(self, report: &str) -> Session {
        self.says(Submitted::Done, report)
    }

    pub fn finds(mut self, findings: &[Finding]) -> Session {
        self.finds.extend_from_slice(findings);
        self
    }
}

pub struct Player(Script);

impl Player {
    pub fn new() -> Player {
        Player(Script {
            command: vec![String::from(PROGRAM)],
        })
    }
}

impl Worker for Player {
    fn provider(&self) -> &str {
        PROGRAM
    }

    fn assigns_native_id(&self) -> bool {
        true
    }

    fn can_continue(&self, _: &str, _: &Path) -> Result<(), String> {
        Ok(())
    }

    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        self.0.command(prompt, env)
    }

    fn read(&self, output: &Path) -> Transcript {
        self.0.read(output)
    }
}
