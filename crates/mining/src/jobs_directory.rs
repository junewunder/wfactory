use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use wf::report::shell::Pipeline;

use crate::calls::{Call, Calls};

pub const DETOUR: &str = "jobs-directory-search";

const HOME: &str = "HOME";
const GLOB: [char; 3] = ['*', '?', '['];

pub fn is_searched_by(calls: &Calls, call: &Call) -> bool {
    Shell::starting(calls, call).searches(&call.pipelines_besides_submit)
}

#[derive(Clone)]
struct Shell {
    jobs_directory: PathBuf,
    may_be_in: Vec<PathBuf>,
    variables: HashMap<String, String>,
}

impl Shell {
    fn starting(calls: &Calls, call: &Call) -> Shell {
        let state_dir = &calls.state_dir;
        let mut variables = HashMap::from([(
            String::from(lane::WF_STATE_DIR),
            state_dir.display().to_string(),
        )]);
        if let Some(home) = &calls.home {
            variables.insert(String::from(HOME), home.display().to_string());
        }
        Shell {
            jobs_directory: jobs_directory_of(calls),
            may_be_in: calls
                .directory(call)
                .into_iter()
                .chain(state_dir.parent())
                .map(Path::to_path_buf)
                .collect(),
            variables,
        }
    }

    fn searches(&mut self, pipelines: &[Pipeline]) -> bool {
        pipelines.iter().any(|pipeline| self.search_in(pipeline))
    }

    fn search_in(&mut self, pipeline: &Pipeline) -> bool {
        for command in &pipeline.commands {
            let in_a_subshell = self.clone().searches(&command.substitutions());
            if in_a_subshell
                || command
                    .paths_named()
                    .iter()
                    .any(|path| self.names_the_jobs_directory(path))
            {
                return true;
            }
        }
        if let [command] = pipeline.commands.as_slice() {
            for (name, value) in command.shell_variables_set() {
                match self.expanded(&value) {
                    Some(value) => self.variables.insert(name, value),
                    None => self.variables.remove(&name),
                };
            }
            if let Some(target) = command.changes_directory_to() {
                self.may_be_in = self.places(&target);
            }
        }
        false
    }

    fn names_the_jobs_directory(&self, path: &str) -> bool {
        self.places(path).iter().any(|place| {
            place
                .strip_prefix(&self.jobs_directory)
                .is_ok_and(|inside| {
                    inside
                        .components()
                        .next()
                        .is_none_or(|first| first.as_os_str().to_string_lossy().contains(GLOB))
                })
        })
    }

    fn places(&self, path: &str) -> Vec<PathBuf> {
        let Some(path) = self.expanded(path).filter(|path| path != "-") else {
            return Vec::new();
        };
        if Path::new(&path).is_absolute() {
            return vec![resolved(Path::new(&path))];
        }
        self.may_be_in
            .iter()
            .map(|directory| resolved(&directory.join(&path)))
            .collect()
    }

    fn expanded(&self, text: &str) -> Option<String> {
        let mut found = String::new();
        let mut rest = text;
        if let Some(below_home) = text.strip_prefix('~') {
            if !(below_home.is_empty() || below_home.starts_with('/')) {
                return None;
            }
            found.push_str(self.variables.get(HOME)?);
            rest = below_home;
        }
        while let Some((before, after)) = rest.split_once('$') {
            found.push_str(before);
            let (name, left) = match after.strip_prefix('{') {
                Some(braced) => braced.split_once('}')?,
                None => after.split_at(
                    after
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(after.len()),
                ),
            };
            found.push_str(self.variables.get(name)?);
            rest = left;
        }
        found.push_str(rest);
        Some(found)
    }
}

pub(crate) fn jobs_directory_of(calls: &Calls) -> PathBuf {
    resolved(&calls.state_dir.join(lane::JOBS_DIR))
}

pub(crate) fn resolved(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                found.pop();
            }
            other => found.push(other),
        }
    }
    found
}
