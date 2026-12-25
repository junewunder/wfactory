use std::path::{Component, Path, PathBuf};

use wf::report::shell::{Pipeline, Ran, Scope, pipelines};

use crate::calls::{Call, Calls, HOME};

pub const DETOUR: &str = "jobs-directory-search";

const GLOB: [char; 3] = ['*', '?', '['];

pub fn is_searched_by(calls: &Calls, call: &Call) -> bool {
    Shell::starting(calls, call).searches(&call.pipelines_besides_submit)
}

#[derive(Clone)]
struct Shell {
    jobs_directory: PathBuf,
    may_be_in: Vec<PathBuf>,
    scope: Scope,
}

impl Shell {
    fn starting(calls: &Calls, call: &Call) -> Shell {
        Shell {
            jobs_directory: jobs_directory_of(calls),
            may_be_in: may_start_in(calls, call),
            scope: Scope::from(calls.variables_given_to_the_shell()),
        }
    }

    fn searches(&mut self, pipelines: &[Pipeline]) -> bool {
        pipelines.iter().any(|pipeline| self.search_in(pipeline))
    }

    fn search_in(&mut self, pipeline: &Pipeline) -> bool {
        let is_alone = pipeline.commands.len() == 1;
        for command in &pipeline.commands {
            self.scope.enter(command);
            let substituted = command.substitutions();
            if self.with(self.scope.inside()).searches(&substituted) {
                return true;
            }
            let ran = self.scope.ran(command);
            let script = self.scope.script_of(command).unwrap_or_default();
            let names_it = ran.as_ref().is_some_and(|ran| {
                ran.paths_named
                    .iter()
                    .chain(&ran.read_from)
                    .any(|path| self.names_the_jobs_directory(path))
            });
            if names_it
                || self
                    .with(self.scope.given_to(command))
                    .searches(&pipelines(&script))
            {
                return true;
            }
            self.scope.follow(command);
            if is_alone && let Some(target) = ran.as_ref().and_then(Ran::changes_directory_to) {
                self.may_be_in = self.places(target);
            }
        }
        false
    }

    fn with(&self, scope: Scope) -> Shell {
        Shell {
            scope,
            ..self.clone()
        }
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
        places_from(&self.may_be_in, Path::new(&path))
    }

    fn expanded(&self, text: &str) -> Option<String> {
        if text.contains(['$', '`']) {
            return None;
        }
        match text.strip_prefix('~') {
            Some(below) if below.is_empty() || below.starts_with('/') => {
                Some(format!("{}{below}", self.scope.value(HOME)?))
            }
            Some(_) => None,
            None => Some(text.to_owned()),
        }
    }
}

pub(crate) fn jobs_directory_of(calls: &Calls) -> PathBuf {
    resolved(&calls.state_dir.join(lane::JOBS_DIR))
}

pub(crate) fn may_start_in(calls: &Calls, call: &Call) -> Vec<PathBuf> {
    calls
        .directory(call)
        .into_iter()
        .chain(calls.state_dir.parent())
        .map(Path::to_path_buf)
        .collect()
}

pub(crate) fn places_from(may_be_in: &[PathBuf], path: &Path) -> Vec<PathBuf> {
    if path.is_absolute() {
        return vec![resolved(path)];
    }
    may_be_in
        .iter()
        .map(|directory| resolved(&directory.join(path)))
        .collect()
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
