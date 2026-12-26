use std::collections::BTreeSet;

use wf::report::shell::everything_ran;
use wf::report::{BASH_TOOL, one_line};

use crate::calls::{Call, Calls};
use crate::cost::Pattern;
use crate::detectors::requested;
use crate::friction::Kind;
use crate::sample::{paths_given, public_call_by_itself, words};

const JOIN_NAMES: [char; 7] = ['/', '=', ':', '@', ',', '\'', '"'];
const IN_NAMES: [char; 4] = ['-', '_', '.', '/'];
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
    let mut parts = vec![whole.as_str()];
    if !given.contains(char::is_whitespace) {
        parts.extend(given.split(JOIN_NAMES));
    }
    parts
        .into_iter()
        .chain(names_in_text(given))
        .filter(|name| is_a_name(name) && !public.contains(name))
        .map(String::from)
        .collect()
}

fn names_in_text(text: &str) -> impl Iterator<Item = &str> {
    let separator = |c: char| !c.is_alphanumeric() && !IN_NAMES.contains(&c);
    let after_escapes = text.split('\\').skip(1).filter_map(move |rest| {
        rest.strip_prefix(char::is_alphabetic)?
            .split(separator)
            .next()
    });
    text.split(separator)
        .chain(after_escapes)
        .map(|word| word.trim_end_matches('.'))
        .flat_map(|word| with_parts(word, "--"))
        .flat_map(|word| {
            word.split('/')
                .flat_map(|part| with_parts(part, "."))
                .chain(word.contains('/').then_some(word))
        })
        .flat_map(|word| {
            let bare = word.trim_matches(['-', '_']);
            std::iter::once(word).chain((bare != word).then_some(bare))
        })
        .filter(|word| {
            word.contains(char::is_uppercase)
                || word.contains(char::is_numeric)
                || word.contains(IN_NAMES)
        })
}

fn with_parts<'a>(word: &'a str, separator: &'static str) -> impl Iterator<Item = &'a str> {
    std::iter::once(word).chain(word.split(separator).filter(move |&part| part != word))
}

fn is_a_name(word: &str) -> bool {
    word.chars().count() > 1
        && word.contains(char::is_alphabetic)
        && !SAY_NOTHING_OF_A_SESSION.contains(&word.to_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::names_in;

    #[test]
    fn names_stand_out_in_searches_messages_and_scripts() {
        let public = BTreeSet::from(["public-tool"]);
        for (given, names) in [
            ("Brightwell ledger", &["Brightwell"][..]),
            ("find (northGate|quill7)", &["northGate", "quill7"]),
            ("Brightwell|Quillon", &["Brightwell", "Quillon"]),
            ("print(Brightwell)", &["Brightwell"]),
            (r"\bBrightwell\b ledger", &["bBrightwell", "Brightwell"]),
            (
                r"print('\nBrightwell is up')",
                &["nBrightwell", "Brightwell"],
            ),
            (r"see dir\Name", &["Name"]),
            ("fix notes/ledger.md now", &["notes/ledger.md", "ledger.md"]),
            (
                "see https://quillon.example/x now",
                &["//quillon.example/x", "quillon.example"],
            ),
            (
                "rename _Brightwell_ ledger",
                &["_Brightwell_", "Brightwell"],
            ),
            ("ledger -Brightwell", &["-Brightwell", "Brightwell"]),
            ("Brightwell--the ledger", &["Brightwell--the", "Brightwell"]),
            ("use --word here", &["--word"]),
            (
                "fix ink-pot, pen_tip and notes.md.",
                &["ink-pot", "pen_tip", "notes.md"],
            ),
            (
                "The public-tool reads notes/plan with care.",
                &["notes/plan"],
            ),
            (
                r#"print("using Brightwell"); Quillon.run()"#,
                &["Brightwell", "Quillon", "Quillon.run"],
            ),
        ] {
            let found: BTreeSet<_> = names_in(given, &public).into_iter().collect();
            let expected = names
                .iter()
                .copied()
                .chain([given])
                .map(String::from)
                .collect();
            assert_eq!(found, expected, "{given}");
        }
    }

    #[test]
    fn a_name_beyond_the_displayed_part_of_a_script_is_still_private() {
        let script = format!("{}\nprint(Brightwell)", "run(); ".repeat(20));
        assert!(
            names_in(&script, &BTreeSet::new())
                .iter()
                .any(|name| name == "Brightwell")
        );
    }
}
