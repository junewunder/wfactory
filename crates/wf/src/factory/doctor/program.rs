use std::path::{Path, PathBuf};
use std::process::Stdio;

use os::FoundProgram;
use strum::IntoEnumIterator;

use super::Stands;
use super::files::git_can_restore;
use super::fix::{Command, PackageManager};
use super::shell_line::{Joined, Part, ShellLine, Word};

const SHELLS: [&str; 5] = ["sh", "bash", "dash", "zsh", "ksh"];
const PLAIN_SHELL_FLAGS: &str = "ceuvx";
const OPENS_A_BLOCK: [&str; 8] = ["if", "then", "elif", "else", "while", "until", "do", "!"];
const CLOSES_A_BLOCK: [&str; 3] = ["fi", "done", "}"];
const READ_ONLY_BY_THE_SHELL: [&str; 14] = [
    ".", "[[", "alias", "case", "coproc", "eval", "function", "popd", "pushd", "select", "source",
    "time", "trap", "hash",
];
const SETS_VARIABLES: [&str; 6] = ["export", "readonly", "typeset", "declare", "local", "unset"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Needed {
    pub(super) program: String,
    path: Option<String>,
    folder: Option<PathBuf>,
    shell: Option<String>,
    may_be_made_by_the_line: bool,
}

#[derive(Debug, Default)]
pub(super) struct Programs {
    pub(super) needed: Vec<Needed>,
    pub(super) not_told: Vec<String>,
}

#[derive(Debug, Clone, Default)]
enum Folder {
    #[default]
    Top,
    Below(PathBuf),
    NotKnown,
}

#[derive(Debug, Clone, Default)]
struct Place {
    path: Option<String>,
    folder: Folder,
    shell: Option<String>,
    is_after_others: bool,
}

pub(super) fn set_variable(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    is_variable_name(name).then_some((name, value))
}

pub(super) fn is_variable_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn needed_by(command: &[String], path: Option<&str>) -> Programs {
    let words: Vec<Word> = command.iter().map(|word| Word::given(word)).collect();
    let mut found = Programs::default();
    let place = Place {
        path: path.map(str::to_owned),
        ..Place::default()
    };
    found.read_command(&words, &place);
    found
}

impl Programs {
    fn not_told(&mut self, why: impl Into<String>) {
        self.not_told.push(why.into());
    }

    fn need(&mut self, program: &str, place: &Place) {
        let is_from_the_folder = program.contains('/') && !program.starts_with('/');
        let folder = match &place.folder {
            Folder::NotKnown if is_from_the_folder => {
                return self.not_told(format!(
                    "{program} is started from a folder that is known only once the line runs"
                ));
            }
            Folder::Below(folder) if is_from_the_folder => Some(folder.clone()),
            _ => None,
        };
        self.needed.push(Needed {
            program: program.to_owned(),
            path: place.path.clone(),
            folder,
            shell: place.shell.clone(),
            may_be_made_by_the_line: place.is_after_others && program.contains('/'),
        });
    }

    fn read_command(&mut self, words: &[Word], place: &Place) {
        let Some((first, rest)) = words.split_first() else {
            return;
        };
        if first.is_expanded {
            return self.not_told(format!(
                "which program {} names is known only once the line runs",
                first.text
            ));
        }
        let name = first.text.rsplit('/').next().unwrap_or_default();
        if name == "env" {
            return self.read_behind_env(first, rest, place);
        }
        self.need(&first.text, place);
        if SHELLS.contains(&name) {
            self.read_given_to_a_shell(name, rest, place);
        }
    }

    fn read_behind_env(&mut self, env: &Word, rest: &[Word], place: &Place) {
        let sets = rest
            .iter()
            .take_while(|word| set_variable(&word.text).is_some())
            .count();
        let (sets, behind) = rest.split_at(sets);
        let Some(program) = behind.first() else {
            return self.need(&env.text, place);
        };
        if program.text.starts_with('-') {
            self.need(&env.text, place);
            return self.not_told(format!(
                "env is given {}, and what it starts then is not read",
                program.text
            ));
        }
        let mut inside = Place {
            shell: None,
            ..place.clone()
        };
        for word in sets {
            match set_variable(&word.text) {
                Some((os::PATH, _)) if word.is_expanded => {
                    return self.not_told(format!(
                        "{} is looked for on a PATH that is known only once the line runs",
                        program.text
                    ));
                }
                Some((os::PATH, path)) => inside.path = Some(path.to_owned()),
                _ => {}
            }
        }
        self.read_command(behind, &inside);
    }

    fn read_given_to_a_shell(&mut self, shell: &str, rest: &[Word], place: &Place) {
        let Some((flags, behind)) = rest.split_first() else {
            return;
        };
        let Some(letters) = flags.text.strip_prefix('-') else {
            return;
        };
        let is_plain = letters.chars().all(|flag| PLAIN_SHELL_FLAGS.contains(flag));
        if !is_plain || flags.is_expanded {
            return self.not_told(format!(
                "{shell} is given {}, and what it runs then is not read",
                flags.text
            ));
        }
        if !letters.contains('c') {
            return;
        }
        match behind.first() {
            Some(line) if line.text.starts_with('-') || line.is_expanded => {
                self.not_told(format!(
                    "the line that {shell} runs, {}, is known only once it runs",
                    line.text
                ));
            }
            Some(line) => {
                let inside = Place {
                    shell: Some(shell.to_owned()),
                    ..place.clone()
                };
                self.read_line(&line.text, inside);
            }
            None => {}
        }
    }

    fn read_line(&mut self, line: &str, mut place: Place) {
        let read = ShellLine::of(line);
        let runs_in_turn = !read.parts.iter().any(|part| {
            let has_a_block = part.words.first().is_some_and(|word| {
                let word = word.text.as_str();
                OPENS_A_BLOCK.contains(&word) || matches!(word, "for" | "{")
            });
            has_a_block || part.after == Joined::InTheBackground
        });
        for part in &read.parts {
            if let Err(why) = self.read_part(part, &mut place, runs_in_turn) {
                return self.not_told(format!("{why}, so {line:?} is not read from there on"));
            }
        }
        if let Some(why) = read.not_read_on {
            self.not_told(format!("{why}, so {line:?} is not read from there on"));
        }
    }

    fn read_part(
        &mut self,
        part: &Part,
        place: &mut Place,
        runs_in_turn: bool,
    ) -> Result<(), String> {
        let mut words = part.words.as_slice();
        while let Some((first, rest)) = words.split_first()
            && first.is_bare()
        {
            match first.text.as_str() {
                "for" => return Ok(()),
                closes if CLOSES_A_BLOCK.contains(&closes) => return Ok(()),
                opens if opens == "{" || OPENS_A_BLOCK.contains(&opens) => words = rest,
                _ => break,
            }
        }
        let mut sets_the_path = false;
        while let Some((first, rest)) = words.split_first()
            && let Some((name, _)) = first.sets_a_variable()
        {
            sets_the_path |= name == os::PATH;
            words = rest;
        }
        let mut shell = place.shell.clone();
        while let Some((first, rest)) = words.split_first()
            && matches!(first.text.as_str(), "exec" | "command")
        {
            if let Some(flag) = rest.first().filter(|word| word.text.starts_with('-')) {
                return Err(format!("{} is given {}", first.text, flag.text));
            }
            if first.text == "exec" {
                shell = None;
            }
            words = rest;
        }
        let Some((first, rest)) = words.split_first() else {
            return if sets_the_path {
                Err(String::from("it sets PATH"))
            } else {
                Ok(())
            };
        };
        let name = first.text.as_str();
        if READ_ONLY_BY_THE_SHELL.contains(&name) {
            return Err(format!("only the shell can tell what {name} does"));
        }
        let names_the_path = |word: &Word| {
            word.text == os::PATH
                || set_variable(&word.text).is_some_and(|(name, _)| name == os::PATH)
        };
        if SETS_VARIABLES.contains(&name) && rest.iter().any(names_the_path) {
            return Err(String::from("it sets PATH"));
        }
        if sets_the_path {
            self.not_told(format!("{name} is looked for on a PATH that the line sets"));
        } else {
            let here = Place {
                shell,
                ..place.clone()
            };
            self.read_command(words, &here);
        }
        if name == "cd" {
            place.folder = folder_after(part, rest, &place.folder, runs_in_turn);
        } else {
            place.is_after_others = true;
        }
        Ok(())
    }
}

fn folder_after(part: &Part, to: &[Word], from: &Folder, runs_in_turn: bool) -> Folder {
    let surely_runs = matches!(
        (part.before, part.after),
        (Joined::InTurn, Joined::InTurn | Joined::IfItWorked)
            | (Joined::IfItWorked, Joined::IfItWorked)
    );
    match (to, from) {
        ([to], Folder::Top | Folder::Below(_))
            if runs_in_turn && surely_runs && !to.is_expanded && !to.text.starts_with('-') =>
        {
            match from {
                Folder::Below(from) => Folder::Below(from.join(&to.text)),
                _ => Folder::Below(PathBuf::from(&to.text)),
            }
        }
        _ => Folder::NotKnown,
    }
}

impl Needed {
    pub(super) fn on(program: &str, path: Option<&str>) -> Needed {
        Needed {
            program: program.to_owned(),
            path: path.map(str::to_owned),
            folder: None,
            shell: None,
            may_be_made_by_the_line: false,
        }
    }

    pub(super) fn why_it_does_not_run(
        &self,
        runner: Option<&dyn os::Os>,
        shell_path: Option<&str>,
        top: &Path,
        who: &str,
    ) -> Option<Stands> {
        let Needed { program, path, .. } = self;
        let dir = &match &self.folder {
            Some(folder) => top.join(folder),
            None => top.to_path_buf(),
        };
        let found = match runner {
            Some(runner) => runner.find_program(dir, program, path.as_deref()),
            None => os::find_program_from(dir, program, path.as_deref()),
        };
        match found {
            FoundProgram::Runnable => None,
            _ if self.may_be_made_by_the_line => Some(Stands::unknown(format!(
                "{who} starts {program}, which cannot be run from {} now, and an earlier command of the same line may make it or look for it",
                dir.display()
            ))),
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
            FoundProgram::Nowhere => match self.is_the_shells_own(top) {
                Ok(true) => None,
                Ok(false) => Some(self.is_nowhere(shell_path, who)),
                Err(why) => Some(Stands::unknown(why)),
            },
        }
    }

    fn is_the_shells_own(&self, top: &Path) -> Result<bool, String> {
        let Needed { program, shell, .. } = self;
        let Some(shell) = shell else {
            return Ok(false);
        };
        std::process::Command::new(shell)
            .args(["-c", "command -v \"$1\"", shell, program])
            .env(os::PATH, self.path.as_deref().unwrap_or_default())
            .current_dir(top)
            .stdin(Stdio::null())
            .output()
            .map(|told| told.status.success())
            .map_err(|error| {
                format!(
                    "{shell} could not be asked whether {program} is a command of its own: {error}"
                )
            })
    }

    fn is_nowhere(&self, shell_path: Option<&str>, who: &str) -> Stands {
        let Needed { program, path, .. } = self;
        let evidence = format!(
            "{who} starts {program}, which is not on its PATH ({})",
            path.as_deref().unwrap_or("<unset>")
        );
        let runs_from = |program: &str| {
            os::find_program(Path::new(program), shell_path) == FoundProgram::Runnable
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
    use std::path::PathBuf;

    use super::{Programs, needed_by};

    fn read(command: &[&str]) -> Programs {
        let command: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        needed_by(&command, Some("/given"))
    }

    fn names(programs: &Programs) -> Vec<&str> {
        let needed = programs.needed.iter();
        needed.map(|needed| needed.program.as_str()).collect()
    }

    #[test]
    fn the_programs_of_a_command_are_found_behind_env_and_in_every_part_of_a_shell_line() {
        for (command, expected) in [
            (&["lint", "--all"][..], &["lint"][..]),
            (&["env", "A=b c", "lint"], &["lint"]),
            (&["env", "A=1", "sh", "-c", "exec lint"], &["sh", "lint"]),
            (&["bash", "-euc", "lint"], &["bash", "lint"]),
            (&["sh", "lint.sh"], &["sh"]),
            (&["sh", "-x", "lint.sh"], &["sh"]),
            (&["sh", "-c", ""], &["sh"]),
            (&[], &[]),
        ] {
            let programs = read(command);
            assert_eq!(names(&programs), expected, "{command:?}");
            assert!(programs.not_told.is_empty(), "{command:?}: {programs:?}");
        }
        for (line, expected) in [
            ("lint --all | sort", &["lint", "sort"][..]),
            ("cd web && lint", &["cd", "lint"]),
            ("a || b; c & d", &["a", "b", "c", "d"]),
            ("A=1 B= tools/lint x", &["tools/lint"]),
            ("A=\"b c\" lint", &["lint"]),
            ("A=$B lint \"$C\" *.rs >out 2>&1", &["lint"]),
            ("if a; then b; else ! c; fi", &["a", "b", "c"]),
            ("for x in a b; do lint $x; done", &["lint"]),
            ("{ a; b; } | c", &["a", "b", "c"]),
            ("env A=$B a && sh -c 'b; c'", &["a", "sh", "b", "c"]),
            ("export A=1; 'my lint'", &["export", "my lint"]),
            ("exec 2>&1; command lint", &["lint"]),
        ] {
            let programs = read(&["sh", "-c", line]);
            assert_eq!(names(&programs)[1..], *expected, "{line}");
            assert!(programs.not_told.is_empty(), "{line}: {programs:?}");
        }
    }

    #[test]
    fn a_program_that_a_command_does_not_tell_is_said_with_why() {
        for (command, expected, why) in [
            (&["env", "-i", "lint"][..], &["env"][..], "env is given -i"),
            (&["bash", "-lc", "lint"], &["bash"], "bash is given -lc"),
            (&["sh", "-c", "$LINT; true"], &["sh", "true"], "$LINT names"),
            (&["sh", "-c", "~/lint"], &["sh"], "~/lint names"),
            (&["sh", "-c", "PATH=/other lint; a"], &["sh", "a"], "a PATH"),
            (&["sh", "-c", "env PATH=$A lint"], &["sh"], "a PATH"),
            (&["sh", "-c", "a; PATH=/b; c"], &["sh", "a"], "sets PATH"),
            (&["sh", "-c", "export PATH=/b; c"], &["sh"], "sets PATH"),
            (&["sh", "-c", ". ./env && lint"], &["sh"], "what . does"),
            (&["sh", "-c", "(lint)"], &["sh"], "parentheses"),
            (&["sh", "-c", "a $(b)"], &["sh", "a"], "$( )"),
            (
                &["sh", "-c", "command -v a || b"],
                &["sh"],
                "command is given -v",
            ),
            (
                &["sh", "-c", "cd $A && ./lint"],
                &["sh", "cd"],
                "./lint is started from",
            ),
            (
                &["sh", "-c", "cd a & ./lint"],
                &["sh", "cd"],
                "./lint is started from",
            ),
        ] {
            let programs = read(command);
            assert_eq!(names(&programs), expected, "{command:?}");
            let [told] = programs.not_told.as_slice() else {
                panic!("{command:?}: {programs:?}");
            };
            assert!(told.contains(why), "{command:?}: {told}");
        }
    }

    #[test]
    fn a_program_is_looked_for_where_the_command_starts_it() {
        let other = read(&["env", "PATH=/other", "lint"]);
        assert_eq!(other.needed[0].path.as_deref(), Some("/other"));
        let either = read(&["sh", "-c", "a && cd b; ./lint"]);
        assert_eq!(names(&either), ["sh", "a", "cd"]);
        assert_eq!(either.not_told.len(), 1, "{either:?}");
        let below = read(&["sh", "-c", "cd a && cd b && ./lint && ./made"]);
        let folders: Vec<_> = below.needed[3..]
            .iter()
            .map(|needed| (needed.folder.clone(), needed.may_be_made_by_the_line))
            .collect();
        let folder = Some(PathBuf::from("a/b"));
        assert_eq!(folders, [(folder.clone(), false), (folder, true)]);
    }
}
