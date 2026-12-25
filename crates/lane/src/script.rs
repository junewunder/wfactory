use std::path::Path;

use crate::session::{SessionEnv, Transcript, Worker};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub command: Vec<String>,
}

impl Worker for Script {
    fn accepts_legacy_step(&self, command: Option<&[String]>, finished: bool) -> bool {
        command.map_or(finished, |command| self.command == command)
    }

    fn program(&self) -> Option<&str> {
        let program = self.command.first()?;
        let in_the_work_tree = program.contains('/') && Path::new(program).is_relative();
        (!in_the_work_tree).then_some(program)
    }

    fn command(&self, _prompt: &str, _env: &SessionEnv) -> Result<Vec<String>, String> {
        Ok(self.command.clone())
    }

    fn sets_without_showing(&self) -> Vec<&'static str> {
        vec!["a command of its own"]
    }

    fn read(&self, _output: &Path) -> Transcript {
        Transcript::default()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::Script;
    use crate::session::{SessionEnv, SessionStart, Worker, WorkerChoice};

    #[test]
    fn a_script_runs_its_command_as_given_and_reads_no_transcript() {
        let script = Script {
            command: vec![String::from("./agent.sh"), String::from("--fast")],
        };
        let env = SessionEnv {
            submit_command: vec![String::from("wf"), String::from("submit")],
            may_run: Vec::new(),
            workspace: PathBuf::from("/work"),
            tools_command: None,
            choice: WorkerChoice::default(),
            session: SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        assert_eq!(
            script.command("the prompt", &env),
            Ok(script.command.clone())
        );
        assert_eq!(script.read(Path::new("/nowhere")), Default::default());
    }

    #[test]
    fn a_script_names_its_program_unless_only_the_work_tree_holds_it() {
        for (command, named) in [
            (vec!["agent", "--fast"], Some("agent")),
            (vec!["/opt/agent"], Some("/opt/agent")),
            (vec!["./agent.sh"], None),
            (vec!["tools/agent.sh"], None),
            (vec![], None),
        ] {
            let script = Script {
                command: command.into_iter().map(String::from).collect(),
            };
            assert_eq!(script.program(), named, "{script:?}");
        }
    }
}
