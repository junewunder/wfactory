use std::path::{Path, PathBuf};

use harness_file::Command;

use crate::report::shell::{everything_ran_from, typed, words_at_any_depth};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartedBy {
    Script(PathBuf),
    Command(Command),
}

impl StartedBy {
    pub(super) fn program_and_args(&self, top: &Path) -> (PathBuf, Vec<String>) {
        let command = match self {
            StartedBy::Script(script) => return (script.clone(), Vec::new()),
            StartedBy::Command(command) => command,
        };
        let mut words = command.words().into_iter();
        let program = words.next().unwrap_or_default();
        let program = match program.contains('/') {
            true => top.join(program),
            false => PathBuf::from(program),
        };
        (program, words.collect())
    }

    pub(crate) fn files(&self, top: &Path) -> Vec<PathBuf> {
        let command = match self {
            StartedBy::Script(script) => return vec![script.clone()],
            StartedBy::Command(command) => command,
        };
        let line = match command {
            Command::Words(words) => {
                typed(&words.iter().map(String::as_str).collect::<Vec<&str>>())
            }
            Command::Shell(line) => line.clone(),
        };
        let as_written = words_at_any_depth(&line)
            .into_iter()
            .map(|word| top.join(word));
        let where_it_runs = everything_ran_from(&line, top)
            .into_iter()
            .flat_map(|found| {
                let folder = found.folder.unwrap_or_else(|| top.to_path_buf());
                let words = std::iter::once(found.program_as_typed).chain(found.ran.args);
                words.map(move |word| folder.join(word))
            });
        let mut files: Vec<PathBuf> = Vec::new();
        for file in as_written.chain(where_it_runs) {
            let file: PathBuf = file.components().collect();
            if file.is_file() && lies_in(top, &file) && !files.contains(&file) {
                files.push(file);
            }
        }
        files
    }

    pub(crate) fn command(&self) -> Option<Vec<String>> {
        match self {
            StartedBy::Script(_) => None,
            StartedBy::Command(command) => Some(command.words()),
        }
    }
}

fn lies_in(top: &Path, file: &Path) -> bool {
    let resolved = |path: &Path| path.canonicalize().ok();
    file.starts_with(top)
        || resolved(top)
            .zip(resolved(file))
            .is_some_and(|(top, file)| file.starts_with(top))
}

#[cfg(test)]
mod tests {
    use harness_file::Command;

    use super::StartedBy;

    fn named_by(command: impl Fn(&str) -> Command) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        for folder in ["bin", "my bin"] {
            std::fs::create_dir(top.join(folder)).unwrap();
            std::fs::write(top.join(folder).join("show"), "").unwrap();
        }
        let by = StartedBy::Command(command(top.to_str().unwrap()));
        let files = by.files(&top).into_iter();
        files
            .map(|file| {
                let within = file.strip_prefix(&top).unwrap();
                within.to_str().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn a_script_is_found_however_a_shell_line_names_it() {
        for line in [
            "bin/show",
            "bin/show|sort",
            "true|bin/show",
            "bin/show;true",
            "true&&bin/show||true",
            "bin/show>&2",
            "sh<bin/show",
            "(bin/show)",
            "echo $(bin/show)",
            "echo \"$(bin/show)\"",
            "echo `bin/show`",
            "x=$(bin/show);echo $x",
            "cat <(bin/show)",
            "SHOW=bin/show;$SHOW",
            "bin/'show'",
            "bin/sh\\ow",
            "sh -c 'bin/show;true'",
            "sh -c \"sh -c 'bin/show|sort'\"",
            "tool --with=bin/show",
            "cd bin&&./show",
            "sh <<END\nbin/show;true\nEND",
            "sh TOP/bin/show",
            "TOP/bin/show|sort",
        ] {
            let named = named_by(|top| Command::Shell(line.replace("TOP", top)));
            assert_eq!(named, ["bin/show"], "{line}");
        }
        for line in ["'my bin/show'|sort", "echo \"$('my bin/show')\""] {
            let named = named_by(|_| Command::Shell(line.to_owned()));
            assert_eq!(named.first().unwrap(), "my bin/show", "{line}");
        }
    }

    #[test]
    fn a_script_is_found_in_a_list_of_words() {
        for (words, script) in [
            (vec!["sh", "bin/show"], "bin/show"),
            (vec!["sh", "TOP/bin/show"], "bin/show"),
            (vec!["TOP/bin/show"], "bin/show"),
            (vec!["sh", "-c", "bin/show|sort"], "bin/show"),
            (vec!["sh", "my bin/show"], "my bin/show"),
        ] {
            let named = named_by(|top| {
                let words = words.iter().map(|word| word.replace("TOP", top));
                Command::Words(words.collect())
            });
            assert_eq!(named.first().map(String::as_str), Some(script), "{words:?}");
        }
    }

    #[test]
    fn a_file_outside_the_checkout_and_a_comment_name_no_script() {
        for line in ["/bin/sh -c true", "true # bin/show"] {
            let named = named_by(|_| Command::Shell(line.to_owned()));
            assert!(named.is_empty(), "{line}: {named:?}");
        }
    }
}
