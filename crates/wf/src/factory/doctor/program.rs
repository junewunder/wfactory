use std::path::Path;
use std::process::Stdio;

use os::FoundProgram;
use strum::IntoEnumIterator;

use super::files::git_can_restore;
use super::fix::{Command, PackageManager};
use super::{Here, Stands};

const SHELLS: [&str; 5] = ["sh", "bash", "dash", "zsh", "ksh"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Needed {
    pub(super) program: String,
    pub(super) path: Option<String>,
    pub(super) is_first_in_a_shell_line: bool,
}

fn set_variable(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let is_a_name = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    is_a_name.then_some((name, value))
}

fn is_a_plain_word(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_'))
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_' | '-' | '+'))
}

fn first_program_of(line: &str) -> Option<&str> {
    for word in line.split_ascii_whitespace() {
        match set_variable(word) {
            Some((os::PATH, _)) => return None,
            Some((_, value)) if value.is_empty() || is_a_plain_word(value) => {}
            _ if word == "exec" => {}
            _ => return Some(word).filter(|word| is_a_plain_word(word)),
        }
    }
    None
}

pub(super) fn needed_by(command: &[String], path: Option<&str>) -> Vec<Needed> {
    let mut path = path.map(str::to_owned);
    let mut words = command;
    if let [first, rest @ ..] = command
        && first == "env"
    {
        let set = rest.iter().take_while(|word| set_variable(word).is_some());
        let behind = &rest[set.clone().count()..];
        if behind.first().is_some_and(|word| !word.starts_with('-')) {
            for (name, value) in set.filter_map(|word| set_variable(word)) {
                if name == os::PATH {
                    path = Some(value.to_owned());
                }
            }
            words = behind;
        }
    }
    let needed = |program: &str, is_first_in_a_shell_line| Needed {
        program: program.to_owned(),
        path: path.clone(),
        is_first_in_a_shell_line,
    };
    let Some(program) = words.first() else {
        return Vec::new();
    };
    let of_the_line = match words {
        [shell, flag, line, ..] if SHELLS.contains(&shell.as_str()) && flag == "-c" => {
            first_program_of(line)
        }
        _ => None,
    };
    std::iter::once(needed(program, false))
        .chain(of_the_line.map(|program| needed(program, true)))
        .collect()
}

impl Needed {
    pub(super) fn on(program: &str, path: Option<&str>) -> Needed {
        Needed {
            program: program.to_owned(),
            path: path.map(str::to_owned),
            is_first_in_a_shell_line: false,
        }
    }

    pub(super) fn why_it_does_not_run(
        &self,
        here: &Here<'_>,
        dir: &Path,
        who: &str,
    ) -> Option<Stands> {
        let Needed { program, path, .. } = self;
        let found = match &here.runner {
            Ok(runner) => runner.find_program(dir, program, path.as_deref()),
            Err(_) => os::find_program_from(dir, program, path.as_deref()),
        };
        match found {
            FoundProgram::Runnable => None,
            FoundProgram::NotExecutable(file) => Some(Stands::mended_by(
                format!(
                    "{who} starts {program}, and {} is not executable",
                    file.display()
                ),
                Command::MakeRunnable(file),
            )),
            FoundProgram::Nowhere if program.contains('/') => {
                let evidence = format!(
                    "{who} starts {program}, and there is no such file from {}",
                    dir.display()
                );
                Some(match git_can_restore(dir, program) {
                    Some(restore) => Stands::mended_by(evidence, restore),
                    None => Stands::mended_by_hand(
                        evidence,
                        format!("make {program}, or correct the command that starts it"),
                    ),
                })
            }
            FoundProgram::Nowhere if self.is_the_shells_own(dir) => None,
            FoundProgram::Nowhere => Some(self.is_nowhere(here, who)),
        }
    }

    fn is_the_shells_own(&self, dir: &Path) -> bool {
        self.is_first_in_a_shell_line
            && std::process::Command::new("sh")
                .args(["-c", "command -v \"$1\"", "sh", &self.program])
                .env(os::PATH, self.path.as_deref().unwrap_or_default())
                .current_dir(dir)
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|told| told.status.success())
    }

    fn is_nowhere(&self, here: &Here<'_>, who: &str) -> Stands {
        let Needed { program, path, .. } = self;
        let evidence = format!(
            "{who} starts {program}, which is not on its PATH ({})",
            path.as_deref().unwrap_or("<unset>")
        );
        let runs_from = |program: &str| {
            os::find_program(Path::new(program), here.path.as_deref()) == FoundProgram::Runnable
        };
        if runs_from(program) {
            return Stands::mended_by_hand(
                format!("{evidence}, though it is on this shell's"),
                "add its folder to the PATH that the factory or the command sets",
            );
        }
        match PackageManager::iter().find(|manager| runs_from(manager.program())) {
            Some(with) => Stands::mended_by(
                evidence,
                Command::InstallProgram {
                    with,
                    as_root: rustix::process::geteuid().is_root(),
                    program: program.clone(),
                },
            ),
            None => Stands::mended_by_hand(
                evidence,
                format!("install {program}, or correct the command that starts it"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::needed_by;

    fn programs(command: &[&str]) -> Vec<(String, Option<String>)> {
        let command: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        needed_by(&command, Some("/given"))
            .into_iter()
            .map(|needed| (needed.program, needed.path))
            .collect()
    }

    #[test]
    fn the_programs_of_a_command_are_found_behind_env_and_at_the_start_of_a_shell_line() {
        for (command, names, path) in [
            (&["lint", "--all"][..], &["lint"][..], "/given"),
            (&["env", "A=b c", "lint"], &["lint"], "/given"),
            (&["env", "PATH=/other", "lint"], &["lint"], "/other"),
            (&["env", "-i", "lint"], &["env"], "/given"),
            (
                &["sh", "-c", "lint --all | sort"],
                &["sh", "lint"],
                "/given",
            ),
            (
                &["env", "A=1", "sh", "-c", "exec lint"],
                &["sh", "lint"],
                "/given",
            ),
            (
                &["sh", "-c", "A=1 B= tools/lint x"],
                &["sh", "tools/lint"],
                "/given",
            ),
            (&["sh", "-c", "A=\"b c\" lint"], &["sh"], "/given"),
            (&["sh", "-c", "PATH=/other lint"], &["sh"], "/given"),
            (&["sh", "-c", "$LINT; true"], &["sh"], "/given"),
            (&["sh", "-c", ""], &["sh"], "/given"),
            (&["sh", "lint.sh"], &["sh"], "/given"),
            (&[], &[], "/given"),
        ] {
            let expected: Vec<(String, Option<String>)> = names
                .iter()
                .map(|name| ((*name).to_owned(), Some(path.to_owned())))
                .collect();
            assert_eq!(programs(command), expected, "{command:?}");
        }
    }
}
