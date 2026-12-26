use std::collections::BTreeSet;

use instructions::NameKind;

use crate::instructions_needed::named::{NamedCommand, NamedPath, Repository};
use crate::instructions_needed::past::Touched;

const HANDLES_VARIABLES: [&str; 3] = ["export", "unset", "set"];

#[derive(Debug, Default)]
pub struct Names {
    paths: Vec<NamedPath>,
    commands: Vec<NamedCommand>,
    variables: BTreeSet<String>,
    is_a_path: bool,
}

pub struct Variable<'a> {
    pub name: &'a str,
    pub is_surely_one: bool,
}

impl Names {
    pub fn in_span(
        span: &str,
        beside: &str,
        repository: &Repository<'_>,
        known_variables: &BTreeSet<String>,
    ) -> Names {
        let whole = repository.path(span, beside);
        let is_a_path = whole.is_some();
        let has_several_words = span.contains(char::is_whitespace);
        let words = span
            .split_whitespace()
            .filter(|word| has_several_words && word.contains('/'))
            .filter_map(|word| repository.path(word, beside));
        Names {
            paths: whole.into_iter().chain(words).collect(),
            commands: repository.commands(span),
            variables: variables(span)
                .into_iter()
                .filter(|it| !is_a_path && (it.is_surely_one || known_variables.contains(it.name)))
                .map(|it| it.name.to_owned())
                .collect(),
            is_a_path,
        }
    }

    pub fn kind(&self) -> Option<NameKind> {
        if self.is_a_path {
            Some(NameKind::Path)
        } else if !self.variables.is_empty() {
            Some(NameKind::Variable)
        } else if !self.commands.is_empty() {
            Some(NameKind::Command)
        } else {
            (!self.paths.is_empty()).then_some(NameKind::Path)
        }
    }

    pub fn are_named_by(&self, other: &Names) -> bool {
        match self.kind() {
            None => false,
            Some(NameKind::Variable) => self.variables.is_subset(&other.variables),
            Some(NameKind::Command) => self
                .commands
                .iter()
                .all(|command| other.commands.iter().any(|it| it.runs(command))),
            Some(NameKind::Path) => self
                .paths
                .iter()
                .all(|path| other.paths.iter().any(|it| is_at_or_below(it, path))),
        }
    }
}

fn is_at_or_below(path: &NamedPath, other: &NamedPath) -> bool {
    match path {
        NamedPath::AtOrBelow(path) | NamedPath::AnywhereAs(path) => {
            other.holds(&Touched::Inside(path.clone()))
        }
        NamedPath::Outside(path) => other.holds(&Touched::Outside(path.clone())),
        NamedPath::Matching(glob) => {
            let glob = glob.glob().glob();
            if let NamedPath::Matching(other) = other {
                return other.glob().glob() == glob;
            }
            let written = glob.trim_start_matches('{');
            let plain = written.split(['*', '?', '{']).next().unwrap_or_default();
            plain
                .rsplit_once('/')
                .is_some_and(|(folder, _)| other.holds(&Touched::Inside(folder.to_owned())))
        }
    }
}

pub fn variables(span: &str) -> Vec<Variable<'_>> {
    let handles_them = span
        .split_whitespace()
        .next()
        .is_some_and(|first| HANDLES_VARIABLES.contains(&first));
    let is_part_of_a_name = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
    span.split(|letter| !is_part_of_a_name(letter))
        .filter(|name| {
            name.len() > 1
                && name.starts_with(|first: char| first.is_ascii_uppercase() || first == '_')
                && name.contains(|it: char| it.is_ascii_uppercase())
                && !name.contains(|it: char| it.is_ascii_lowercase())
        })
        .filter_map(|name| {
            let at = name.as_ptr().addr() - span.as_ptr().addr();
            let (before, after) = (&span[..at], &span[at + name.len()..]);
            let is_set = after.starts_with('=') && !after.starts_with("==");
            let is_read = before.ends_with(['$', '%'])
                || before.ends_with("${")
                || before
                    .trim_end_matches(['(', '[', '"', '\'', '.'])
                    .ends_with("env");
            let is_surely_one = is_set || is_read || handles_them;
            let is_alone = name.len() == span.len();
            (is_surely_one || is_alone).then_some(Variable {
                name,
                is_surely_one: is_surely_one || name.contains('_'),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::variables;

    #[test]
    fn a_variable_is_set_or_read_or_stands_alone_in_capitals() {
        for (span, sure, perhaps) in [
            ("API_URL", &["API_URL"][..], &[][..]),
            ("export API_URL=http://a PORT", &["API_URL", "PORT"], &[]),
            ("A=1 B2=x npm start", &["B2"], &[]),
            ("curl ${API_URL}/a $PORT", &["API_URL", "PORT"], &[]),
            ("process.env.API_URL", &["API_URL"], &[]),
            ("PORT", &[], &["PORT"]),
            ("just deploy SOME_PLACE", &[], &[]),
            ("ApiUrl", &[], &[]),
            ("AGENTS.md", &[], &[]),
        ] {
            let found = variables(span);
            let named = |is_surely_one| -> Vec<&str> {
                let some = found.iter().filter(|it| it.is_surely_one == is_surely_one);
                some.map(|it| it.name).collect()
            };
            assert_eq!(named(true), sure, "{span}");
            assert_eq!(named(false), perhaps, "{span}");
        }
    }
}
