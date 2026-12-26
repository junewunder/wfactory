use std::collections::BTreeSet;

use wf::report::shell::everything_ran;
use wf::report::{BASH_TOOL, one_line};

use crate::calls::{Call, Calls};
use crate::cost::Pattern;
use crate::detectors::requested;
use crate::friction::Kind;
use crate::sample::{paths_given, public_call_by_itself, words};

const JOIN_NAMES: [char; 7] = ['/', '=', ':', '@', ',', '\'', '"'];
const SAY_NOTHING_OF_A_SESSION: [&str; 34] = [
    "all", "an", "and", "as", "at", "be", "bin", "by", "dev", "docs", "etc", "for", "home", "if",
    "in", "is", "it", "no", "not", "null", "of", "on", "or", "own", "so", "src", "test", "tests",
    "the", "tmp", "to", "usr", "we", "yes",
];

impl Pattern<'_> {
    pub fn phrases_of_sessions(&self, calls: &Calls) -> BTreeSet<String> {
        let mut phrases = BTreeSet::new();
        if matches!(self.kind, Kind::Command | Kind::Read | Kind::EmptyInput) {
            phrases.insert(self.title.clone());
        }
        if self.kind == Kind::Read {
            phrases.extend(names_in(&self.title, &BTreeSet::new()));
        }
        let mut seen = BTreeSet::new();
        for call in &self.behind {
            if seen.insert((&call.logged.tool, &call.logged.input)) {
                phrases.extend(phrases_of(calls, call));
            }
        }
        phrases.retain(|phrase| !phrase.trim().is_empty());
        phrases
    }
}

fn phrases_of(calls: &Calls, call: &Call) -> BTreeSet<String> {
    let shown = public_call_by_itself(calls, call).text;
    let public: BTreeSet<&str> = words(&shown)
        .flat_map(|word| word.split(JOIN_NAMES).chain([word]))
        .collect();
    let mut phrases = BTreeSet::new();
    let mut given: Vec<String> = Vec::new();
    if call.logged.tool == BASH_TOOL {
        phrases.insert(one_line(&call.logged.input));
        for ran in everything_ran(
            &call.pipelines_besides_submit,
            calls.variables_given_to_the_shell(),
        ) {
            if let Some(first) = ran.args.first() {
                phrases.insert(format!("{} {first}", ran.program));
            }
            if !public.contains(ran.program.as_str()) {
                phrases.insert(ran.program);
            }
            given.extend(ran.args);
            given.extend(ran.args_as_sh_splits_them);
            given.extend(ran.paths_named);
            given.extend(ran.read_from);
        }
        given.extend(
            call.pipelines_besides_submit
                .iter()
                .flat_map(|pipeline| pipeline.text.split_whitespace())
                .filter_map(|word| word.split_once(['<', '>']))
                .map(|(_, file)| file.trim_start_matches(['<', '>', '&', '|']).to_owned()),
        );
    } else {
        given.extend(
            paths_given(&call.logged.tool, &call.logged.input)
                .into_iter()
                .flatten()
                .flatten(),
        );
        let target = requested(call).and_then(|asked| asked.target);
        given.extend(
            target
                .iter()
                .flat_map(|target| target.split_whitespace())
                .map(String::from),
        );
    }
    phrases.extend(given.iter().flat_map(|word| names_in(word, &public)));
    phrases
}

fn names_in(given: &str, public: &BTreeSet<&str>) -> Vec<String> {
    let whole = one_line(given);
    let parts: Vec<&str> = if whole.contains(char::is_whitespace) {
        Vec::new()
    } else {
        whole.split(JOIN_NAMES).collect()
    };
    parts
        .into_iter()
        .chain([whole.as_str()])
        .filter(|name| is_a_name(name) && !public.contains(name))
        .map(String::from)
        .collect()
}

fn is_a_name(word: &str) -> bool {
    word.chars().count() > 1
        && word.contains(char::is_alphabetic)
        && !SAY_NOTHING_OF_A_SESSION.contains(&word.to_lowercase().as_str())
}
