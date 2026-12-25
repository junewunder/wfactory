use std::path::{Component, Path, PathBuf};

use super::{Lexer, Pipeline, Ran, SHELLS, Scope, Simple, Variables, Word, pipelines};

const MAY_LEAVE_IT_ANYWHERE: [&str; 6] = ["popd", "eval", "source", ".", "chdir", "trap"];
const HOME: &str = "HOME";
const ALL_IT_IS_GIVEN: &str = "$@";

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
    words_handed_on(&simple)
        .unwrap_or_else(|| Scope::default().words_run(&simple).unwrap_or_default())
}

fn words_handed_on(simple: &Simple) -> Option<Vec<String>> {
    let scope = Scope::default();
    let ran = scope
        .ran(simple)
        .filter(|ran| SHELLS.contains(&ran.program.as_str()))?;
    let script = scope.held_by(simple, &ran)?.script;
    let after_the_script = ran.args.iter().position(|arg| *arg == script)? + 1;
    let its_name = 1;
    let given = ran.args.iter().skip(after_the_script + its_name);
    let pipeline = pipelines(&script).pop()?;
    let [last] = pipeline.commands.as_slice() else {
        return None;
    };
    let words: Vec<String> = last.words.iter().map(|word| word.text.clone()).collect();
    let before = words.strip_suffix(&[String::from(ALL_IT_IS_GIVEN)])?;
    Some(words_that_run(
        &before.iter().chain(given).cloned().collect::<Vec<_>>(),
    ))
}

pub fn placed(pipelines: &[Pipeline], folder: &Path, variables: Variables) -> Vec<Placed> {
    let mut found = Vec::new();
    walk(
        pipelines,
        Some(without_dots(folder)),
        Scope::from(variables),
        &mut found,
    );
    found
}

struct Subshell {
    id: usize,
    folder_outside: Option<PathBuf>,
}

fn walk(
    pipelines: &[Pipeline],
    mut folder: Option<PathBuf>,
    mut scope: Scope,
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
            scope.enter(simple);
            let ran = scope.ran(simple);
            for substitution in simple.substitutions_it_runs() {
                walk(
                    &self::pipelines(substitution),
                    folder.clone(),
                    scope.inside(),
                    found,
                );
            }
            let Some(ran) = ran else {
                scope.follow(simple);
                continue;
            };
            let its_folder = folder.clone().filter(|_| !scope.starts_elsewhere(simple));
            found.push(Placed {
                words: scope.words_run(simple).unwrap_or_default(),
                folder: its_folder.clone(),
            });
            if let Some(held) = scope
                .held_by(simple, &ran)
                .filter(|held| is_complete(&held.script))
            {
                walk(
                    &self::pipelines(&held.script),
                    its_folder.filter(|_| !held.runs_in_another_folder),
                    scope.given_to(simple),
                    found,
                );
            }
            if let [_] = pipeline.commands.as_slice() {
                folder = after(&ran, folder, &scope);
            }
            scope.follow(simple);
        }
    }
}

fn after(ran: &Ran, folder: Option<PathBuf>, scope: &Scope) -> Option<PathBuf> {
    if MAY_LEAVE_IT_ANYWHERE.contains(&ran.program.as_str()) {
        return None;
    }
    let Some(target) = ran.changes_directory_to() else {
        return folder;
    };
    let target = match target.strip_prefix('~') {
        Some(below) if below.is_empty() || below.starts_with('/') => {
            format!("{}{below}", scope.value(HOME)?)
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

    #[test]
    fn a_script_that_hands_on_what_it_is_given_is_read_as_the_command_it_ends_in() {
        let read = |script: &str, given: &[&str]| {
            let command = [&["sh", "-c", script], given].concat();
            words_that_run(&command.into_iter().map(String::from).collect::<Vec<_>>()).join(" ")
        };
        let either = "test -f a.rs && exec cargo run -- test \"$@\"; exec cargo test \"$@\"";
        assert_eq!(read(either, &["test"]), "cargo test");
        assert_eq!(read(either, &["test", "-p", "lane"]), "cargo test -p lane");
        for keeps_them in ["cargo test", "cargo test \"$@\" | tail"] {
            assert_eq!(
                read(keeps_them, &["test"]),
                format!("sh -c {keeps_them} test")
            );
        }
    }
}
