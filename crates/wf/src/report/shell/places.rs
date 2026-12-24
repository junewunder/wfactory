use std::path::{Component, Path, PathBuf};

use super::{Lexer, Pipeline, Simple, Variables, Word, pipelines};

const CHANGES_FOLDER: [&str; 2] = ["cd", "pushd"];
const MAY_LEAVE_IT_ANYWHERE: [&str; 6] = ["popd", "eval", "source", ".", "chdir", "trap"];
const STARTS_ELSEWHERE: [&str; 2] = ["-C", "--chdir"];
const HOME: &str = "HOME";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub words: Vec<String>,
    pub folder: Option<PathBuf>,
}

impl Placed {
    pub fn runs_within(&self, work_tree: &Path) -> bool {
        self.folder.as_deref().is_some_and(|folder| {
            match (folder.canonicalize(), work_tree.canonicalize()) {
                (Ok(folder), Ok(work_tree)) => folder.starts_with(work_tree),
                _ => folder.starts_with(without_dots(work_tree)),
            }
        })
    }
}

pub fn is_complete(command: &str) -> bool {
    let mut lexer = Lexer::new(command.chars().collect(), 0);
    lexer.scan_all();
    !lexer.is_cut_off
}

pub fn words_that_run(command: &[String]) -> Vec<String> {
    let simple = Simple {
        words: command
            .iter()
            .map(|word| Word {
                text: word.clone(),
                quoted: true,
                ..Word::default()
            })
            .collect(),
        ..Simple::default()
    };
    simple.words_run(&Variables::new()).unwrap_or_default()
}

pub fn placed(pipelines: &[Pipeline], folder: &Path, variables: Variables) -> Vec<Placed> {
    let mut found = Vec::new();
    walk(pipelines, Some(without_dots(folder)), variables, &mut found);
    found
}

struct Subshell {
    id: usize,
    folder_outside: Option<PathBuf>,
}

fn walk(
    pipelines: &[Pipeline],
    mut folder: Option<PathBuf>,
    mut variables: Variables,
    found: &mut Vec<Placed>,
) {
    let mut inside: Vec<Subshell> = Vec::new();
    for pipeline in pipelines {
        for simple in &pipeline.commands {
            while let Some(left) = inside.pop_if(|shell| !simple.subshells.contains(&shell.id)) {
                folder = left.folder_outside;
            }
            for id in simple.subshells.iter().skip(inside.len()) {
                inside.push(Subshell {
                    id: *id,
                    folder_outside: folder.clone(),
                });
            }
            if simple.words.first().is_some_and(|word| word.is_data) {
                continue;
            }
            let (ran, assigned) = simple.ran(&variables);
            for substitution in simple.words.iter().flat_map(|word| &word.substitutions) {
                walk(
                    &self::pipelines(substitution),
                    folder.clone(),
                    variables.clone(),
                    found,
                );
            }
            let Some(ran) = ran else {
                variables = assigned;
                continue;
            };
            let its_folder = folder.clone().filter(|_| !simple.starts_elsewhere());
            found.push(Placed {
                words: simple.words_run(&variables).unwrap_or_default(),
                folder: its_folder.clone(),
            });
            if let Some(script) = simple
                .shell_script(&ran)
                .filter(|script| is_complete(script))
            {
                walk(&self::pipelines(&script), its_folder, assigned, found);
            }
            if let [_] = pipeline.commands.as_slice() {
                folder = after(&ran.program, &ran.args, folder, &variables);
            }
        }
    }
}

fn after(
    program: &str,
    args: &[String],
    folder: Option<PathBuf>,
    variables: &Variables,
) -> Option<PathBuf> {
    if MAY_LEAVE_IT_ANYWHERE.contains(&program) {
        return None;
    }
    if !CHANGES_FOLDER.contains(&program) {
        return folder;
    }
    let target = args
        .iter()
        .find(|arg| *arg == "-" || !arg.starts_with('-'))
        .map_or("~", String::as_str);
    let target = match target.strip_prefix('~') {
        Some(below) if below.is_empty() || below.starts_with('/') => {
            format!("{}{below}", variables.get(HOME)?)
        }
        _ => target.to_owned(),
    };
    let is_unclear = target.is_empty()
        || target.starts_with(['-', '+', '~'])
        || target.contains(['$', '`', '*', '?']);
    if is_unclear {
        return None;
    }
    let target = Path::new(&target);
    if target.is_absolute() {
        return Some(without_dots(target));
    }
    Some(without_dots(&folder?.join(target)))
}

fn without_dots(path: &Path) -> PathBuf {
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

impl Simple {
    fn words_run(&self, variables: &Variables) -> Option<Vec<String>> {
        let (ran, _) = self.ran(variables);
        let ran = ran?;
        let program = self.words.len().checked_sub(ran.args.len() + 1)?;
        let program = self.words.get(program)?.expanded(variables);
        Some(
            std::iter::once(program)
                .chain(ran.args_as_sh_splits_them)
                .collect(),
        )
    }

    pub(super) fn starts_elsewhere(&self) -> bool {
        let before_the_program = self
            .ran(&Variables::new())
            .0
            .map_or(0, |ran| self.words.len().saturating_sub(ran.args.len() + 1));
        self.words[..before_the_program].iter().any(|word| {
            STARTS_ELSEWHERE
                .iter()
                .any(|flag| word.text.starts_with(flag))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders_of_ls(command: &str) -> Vec<Option<String>> {
        let variables = Variables::from([(String::from(HOME), String::from("/home/someone"))]);
        placed(&pipelines(command), Path::new("/w/t1"), variables)
            .into_iter()
            .filter(|placed| placed.words == ["ls", "-a"])
            .map(|placed| placed.folder.map(|folder| folder.display().to_string()))
            .collect()
    }

    #[test]
    fn a_command_runs_where_the_cd_before_it_leads() {
        for (command, folder) in [
            ("ls -a", "/w/t1"),
            ("cd crates && ls -a", "/w/t1/crates"),
            ("cd crates/../.. ; ls -a", "/w"),
            ("command cd /tmp && ls -a", "/tmp"),
            ("d=/tmp; cd \"$d\" && ls -a", "/tmp"),
            ("cd && ls -a", "/home/someone"),
            ("cd ~/x && ls -a", "/home/someone/x"),
            ("(cd /tmp && ls); ls -a", "/w/t1"),
            ("(cd /tmp && (cd x; ls -a))", "/tmp/x"),
            ("(cd /tmp && (cd x; ls); ls -a)", "/tmp"),
            ("(cd /tmp); (ls -a)", "/w/t1"),
            ("cd /tmp | ls -a", "/w/t1"),
            ("x=$(cd /tmp; pwd); ls -a", "/w/t1"),
            ("cd /tmp; x=$(ls -a)", "/tmp"),
            ("cd /tmp; bash -c 'cd x; ls -a'", "/tmp/x"),
            ("bash -c 'cd /tmp'; ls -a", "/w/t1"),
        ] {
            assert_eq!(
                folders_of_ls(command),
                [Some(folder.to_owned())],
                "{command}"
            );
        }
        for unknown in [
            "cd \"$ELSEWHERE\" && ls -a",
            "cd $(mktemp -d) && ls -a",
            "cd - && ls -a",
            "pushd /tmp; popd; ls -a",
            "env --chdir=/tmp ls -a",
            "env -C /tmp ls -a",
        ] {
            assert_eq!(folders_of_ls(unknown), [None], "{unknown}");
        }
        for not_run in [
            "x=(ls -a)",
            "echo 'ls -a'",
            "ssh host ls -a",
            "bash -c 'ls -a; \"'",
        ] {
            assert_eq!(folders_of_ls(not_run), [None; 0], "{not_run}");
        }
    }

    #[test]
    fn a_line_with_something_left_open_is_not_complete() {
        for whole in [
            "",
            "ls 'a b' \"c $(ls \"d\") `pwd`\" $'e\\'' # don't",
            "cat <<'EOF'\ndon't (\nEOF",
            "git commit -m \"$(cat <<'EOF'\ndon't :(\nEOF\n)\"",
            "case x in a) ls;; esac",
            "echo $((1 + 2)) ${x} $#",
        ] {
            assert!(is_complete(whole), "{whole}");
        }
        for open in [
            "ls 'a",
            "ls \"a",
            "ls $'a",
            "ls `pwd",
            "ls $(pwd",
            "ls \"$(echo 'a)\"",
            "(ls",
            "cat <<EOF\nls",
        ] {
            assert!(!is_complete(open), "{open}");
        }
    }

    #[test]
    fn an_offered_command_is_read_as_the_same_command_typed_is() {
        for (typed, same) in [
            ("A=1 timeout 60 cargo test 2>&1", "timeout 60 cargo test"),
            ("env A=1 ./check.sh 'a b'", "./check.sh 'a b'"),
        ] {
            let same: Vec<String> = pipelines(same)[0].commands[0]
                .words
                .iter()
                .map(|word| word.text.clone())
                .collect();
            let typed = placed(&pipelines(typed), Path::new("/w"), Variables::new());
            assert_eq!(typed[0].words, words_that_run(&same));
        }
        assert_eq!(words_that_run(&[]), [""; 0]);
    }
}
