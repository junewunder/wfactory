use std::collections::BTreeMap;

use super::super::super::through::{FILLED_IN_LATER, as_one_word, typed};
use super::{Lexer, PYTHON, Token};

const SUBPROCESS: &str = "subprocess";
const OS: &str = "os";
const RUNS_WORDS: [&str; 5] = ["run", "call", "check_call", "check_output", "Popen"];
const RUNS_A_LINE: [&str; 2] = ["system", "popen"];
const RUNS_A_LINE_OF_ITS_WORDS: [&str; 2] = ["getoutput", "getstatusoutput"];
const CHANGES_FOLDER: &str = "chdir";
const GOES_TO_A_FOLDER_UNKNOWN: &str = "popd";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Module {
    Subprocess,
    Os,
}

impl Module {
    fn named(name: &str) -> Option<Module> {
        match name {
            SUBPROCESS => Some(Module::Subprocess),
            OS => Some(Module::Os),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Imported {
    modules: BTreeMap<String, Module>,
    functions: BTreeMap<String, (Module, String)>,
}

pub(in crate::report::shell) fn shell_calls_of_python(code: &str) -> String {
    let mut lexer = Lexer {
        chars: code.chars().collect(),
        at: 0,
        interpreter: PYTHON,
        tokens: Vec::new(),
        lost_its_place: false,
    };
    lexer.scan();
    let tokens = lexer.tokens;
    let imported = Imported::by(&tokens);
    let calls: Vec<String> = (0..tokens.len())
        .filter_map(|at| {
            let (module, function) = imported.called_at(&tokens, at)?;
            shell_call(module, &function, &arguments(&tokens[at + 2..]))
        })
        .collect();
    calls.join("\n")
}

fn name(token: Option<&Token>) -> Option<&str> {
    match token {
        Some(Token::Name(name)) => Some(name),
        _ => None,
    }
}

fn is_mark(token: Option<&Token>, mark: &str) -> bool {
    matches!(token, Some(Token::Mark(found)) if found == mark)
}

impl Imported {
    fn by(tokens: &[Token]) -> Imported {
        let mut imported = Imported::default();
        for (at, _) in tokens.iter().enumerate() {
            let word = |ahead: usize| name(tokens.get(at + ahead));
            match (word(0), word(1), word(2)) {
                (Some("from"), Some(module), Some("import")) => {
                    let Some(module) = Module::named(module) else {
                        continue;
                    };
                    for (function, known_as) in named_with_their_aliases(&tokens[at + 3..]) {
                        let function = (module, function.to_owned());
                        imported.functions.insert(known_as.to_owned(), function);
                    }
                }
                (Some("import"), Some(_), _) => {
                    for (module, known_as) in named_with_their_aliases(&tokens[at + 1..]) {
                        if let Some(module) = Module::named(module) {
                            imported.modules.insert(known_as.to_owned(), module);
                        }
                    }
                }
                _ => {}
            }
        }
        imported
    }

    fn called_at(&self, tokens: &[Token], at: usize) -> Option<(Module, String)> {
        let function = name(tokens.get(at))?;
        if !is_mark(tokens.get(at + 1), "(") {
            return None;
        }
        let before = |back: usize| at.checked_sub(back).and_then(|at| tokens.get(at));
        if !is_mark(before(1), ".") {
            let is_defined_here = name(before(1)) == Some("def");
            return self
                .functions
                .get(function)
                .filter(|_| !is_defined_here)
                .cloned();
        }
        let module = name(before(2)).filter(|_| !is_mark(before(3), "."))?;
        Some((*self.modules.get(module)?, function.to_owned()))
    }
}

fn named_with_their_aliases(from_here: &[Token]) -> Vec<(&str, &str)> {
    let is_in_parens = is_mark(from_here.first(), "(");
    let ends = |token: &Token| {
        if is_in_parens {
            is_mark(Some(token), ")")
        } else {
            matches!(token, Token::NewLine { .. }) || is_mark(Some(token), ";")
        }
    };
    let end = from_here.iter().position(ends).unwrap_or(from_here.len());
    from_here[..end]
        .split(|token| is_mark(Some(token), ","))
        .filter_map(|named| {
            let names: Vec<&str> = named.iter().filter_map(|token| name(Some(token))).collect();
            match names.as_slice() {
                [name] => Some((*name, *name)),
                [name, "as", known_as] => Some((*name, *known_as)),
                _ => None,
            }
        })
        .collect()
}

#[derive(Default)]
struct Arguments<'a> {
    in_order: Vec<&'a [Token]>,
    named: BTreeMap<&'a str, &'a [Token]>,
}

fn arguments(after_the_paren: &[Token]) -> Arguments<'_> {
    let mut arguments = Arguments::default();
    for given in split_at_commas(after_the_paren) {
        let given = without_new_lines(given);
        match (name(given.first()), is_mark(given.get(1), "=")) {
            (Some(name), true) => {
                arguments.named.insert(name, &given[2..]);
            }
            _ if given.is_empty() => {}
            _ => arguments.in_order.push(given),
        }
    }
    arguments
}

fn without_new_lines(mut tokens: &[Token]) -> &[Token] {
    while let Some((Token::NewLine { .. }, rest)) = tokens.split_first() {
        tokens = rest;
    }
    while let Some((Token::NewLine { .. }, rest)) = tokens.split_last() {
        tokens = rest;
    }
    tokens
}

fn split_at_commas(tokens: &[Token]) -> Vec<&[Token]> {
    let mut split = Vec::new();
    let mut open = 0_usize;
    let mut from = 0;
    for (at, token) in tokens.iter().enumerate() {
        let Token::Mark(mark) = token else {
            continue;
        };
        match mark.as_str() {
            "(" | "[" | "{" => open += 1,
            ")" | "]" | "}" if open == 0 => {
                split.push(&tokens[from..at]);
                return split;
            }
            ")" | "]" | "}" => open -= 1,
            "," if open == 0 => {
                split.push(&tokens[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    split.push(&tokens[from..]);
    split
}

fn literal(tokens: &[Token]) -> Option<String> {
    let mut whole = None;
    for token in tokens {
        match token {
            Token::Text(Some(text)) => whole.get_or_insert_with(String::new).push_str(text),
            Token::NewLine { .. } => {}
            _ => return None,
        }
    }
    whole
}

fn listed(tokens: &[Token]) -> Option<Vec<String>> {
    if !is_mark(tokens.first(), "[") && !is_mark(tokens.first(), "(") {
        return None;
    }
    let words: Vec<String> = split_at_commas(&tokens[1..])
        .into_iter()
        .map(without_new_lines)
        .filter(|word| !word.is_empty())
        .map(|word| literal(word).unwrap_or_else(|| FILLED_IN_LATER.to_owned()))
        .collect();
    words
        .first()
        .is_some_and(|program| program != FILLED_IN_LATER)
        .then_some(words)
}

fn as_a_line(line: &str) -> String {
    typed(&["sh", "-c", line])
}

fn shell_call(module: Module, function: &str, given: &Arguments<'_>) -> Option<String> {
    let first = given
        .in_order
        .first()
        .or_else(|| given.named.get("args"))
        .copied();
    if module == Module::Os && function == CHANGES_FOLDER {
        return Some(goes_to(first?));
    }
    if module == Module::Os {
        return RUNS_A_LINE
            .contains(&function)
            .then(|| literal(first?).map(|line| as_a_line(&line)))?;
    }
    if RUNS_A_LINE_OF_ITS_WORDS.contains(&function) {
        return literal(first?).map(|line| as_a_line(&line));
    }
    if !RUNS_WORDS.contains(&function) {
        return None;
    }
    let is_given_to_a_shell = given
        .named
        .get("shell")
        .is_some_and(|value| name(value.first()) == Some("True"));
    let command = match literal(first?) {
        Some(line) if is_given_to_a_shell => as_a_line(&line),
        Some(program) => as_one_word(&program),
        None => {
            let words = listed(first?)?;
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            typed(&words)
        }
    };
    Some(match given.named.get("cwd") {
        Some(folder) if name(folder.first()) != Some("None") => {
            format!("({} && {command})", goes_to(folder))
        }
        _ => command,
    })
}

fn goes_to(folder: &[Token]) -> String {
    literal(folder).map_or_else(
        || GOES_TO_A_FOLDER_UNKNOWN.to_owned(),
        |folder| typed(&["cd", &folder]),
    )
}

#[cfg(test)]
mod tests {
    use super::shell_calls_of_python;

    #[test]
    fn a_python_script_is_read_for_the_literal_words_it_gives_to_a_shell_or_a_program() {
        for (code, calls) in [
            (
                "import subprocess\nsubprocess.run([\"git\", \"push\", \"--force\"])",
                "git push --force",
            ),
            (
                "import subprocess as sp, sys\nif x:\n    sp.check_call(\n        ('git', 'push',\n         '--force'),\n        check=True)",
                "git push --force",
            ),
            (
                "from subprocess import run as r, Popen\nr(['git', f'{x}', y, 'a b'])\nPopen('ls')",
                "git {} {} 'a b'\nls",
            ),
            (
                "from subprocess import (\n    run,\n    call,\n)\ncall(['ls'])",
                "ls",
            ),
            (
                "import subprocess\nsubprocess.run('git push && ls', shell=True)",
                "sh -c 'git push && ls'",
            ),
            (
                "import os\nos.chdir('a')\nos.system('git push')\nos.chdir(b)\nos.popen('ls')",
                "cd a\nsh -c 'git push'\npopd\nsh -c ls",
            ),
            (
                "import subprocess\nsubprocess.run(['ls'], cwd='a b')\nsubprocess.run(['ls'], cwd=x)\nsubprocess.run(['ls'], cwd=None)",
                "(cd 'a b' && ls)\n(popd && ls)\nls",
            ),
            (
                "import subprocess\nsubprocess.run([\n  'git',\n  'push',\n  '--force',",
                "git push --force",
            ),
            (
                "import subprocess\n# subprocess.run(['ls'])\nx = \"subprocess.run(['ls'])\"",
                "",
            ),
            (
                "import subprocess\nsubprocess.run([x, 'ls'])\nsubprocess.run(x)\nsubprocess.run(f'ls {x}', shell=True)",
                "",
            ),
            ("run(['ls'])\nother.run(['ls'])\nclick.system('ls')", ""),
            ("import os\nos.path.join('a')\ndef run(a):\n  pass", ""),
        ] {
            assert_eq!(shell_calls_of_python(code), calls, "{code}");
        }
    }
}
