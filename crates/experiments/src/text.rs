use crate::{Adoption, Arms, DefaultArm, EarlierClosing, Migration, Record, Retirement, Rewording};

pub const FINDING_MAX_WORDS: usize = 120;
pub const MAX_FINDINGS: usize = 7;
const NAME_MAX_WORDS: usize = 12;
const QUESTION_MAX_WORDS: usize = 60;
const BASELINE_MAX_WORDS: usize = 60;
const CHANGE_MAX_WORDS: usize = 60;
const FRICTION_MAX_WORDS: usize = 80;
const CASE_MAX_WORDS: usize = 40;
const STOP_RULE_MAX_WORDS: usize = 60;
const UNCERTAIN_MAX_WORDS: usize = 100;
const NEXT_MAX_WORDS: usize = 80;
const REOPENING_EVIDENCE_MAX_WORDS: usize = 120;
const ARM_MAX_WORDS: usize = 10;
const FINGERPRINT_MAX_WORDS: usize = 1;
const REPLACES_MAX_WORDS: usize = 60;
const REOPEN_WHEN_MAX_WORDS: usize = 80;
const OBSERVED_MAX_WORDS: usize = 120;
const RETURN_WHEN_MAX_WORDS: usize = 80;
const ADVANCE_WHEN_MAX_WORDS: usize = 80;
const RETURN_REASON_MAX_WORDS: usize = 120;
pub const SCOPE_TEXT_MAX_WORDS: usize = 120;

pub struct Text<'a> {
    pub field: String,
    pub max_words: usize,
    text: &'a str,
}

impl Text<'_> {
    pub fn words(&self) -> usize {
        self.text.split_whitespace().count()
    }

    pub fn paths_outside_the_repo(&self) -> Vec<String> {
        self.text
            .split_whitespace()
            .filter_map(path_outside_the_repo)
            .map(str::to_owned)
            .collect()
    }
}

pub fn texts(record: &Record) -> Vec<Text<'_>> {
    let Record {
        id: _,
        name,
        former_names,
        status: _,
        goal: _,
        question,
        baseline,
        change,
        friction,
        cases,
        sessions_used: _,
        usage: _,
        too_easy: _,
        session_budget: _,
        stop_rule,
        outcome: _,
        learned,
        uncertain,
        next,
        trial_counts,
        design_fingerprint,
        earlier_closings,
        parent: _,
        arms,
    } = record;
    let mut texts = vec![
        one("name", NAME_MAX_WORDS, name),
        one("question", QUESTION_MAX_WORDS, question),
    ];
    for (field, max_words, text) in [
        ("baseline", BASELINE_MAX_WORDS, baseline),
        ("change", CHANGE_MAX_WORDS, change),
        ("friction", FRICTION_MAX_WORDS, friction),
        ("stop_rule", STOP_RULE_MAX_WORDS, stop_rule),
        ("uncertain", UNCERTAIN_MAX_WORDS, uncertain),
        ("next", NEXT_MAX_WORDS, next),
        (
            "design_fingerprint",
            FINGERPRINT_MAX_WORDS,
            design_fingerprint,
        ),
    ] {
        texts.extend(text.iter().map(|text| one(field, max_words, text)));
    }
    for (field, max_words, items) in [
        ("former_names", NAME_MAX_WORDS, former_names),
        ("cases", CASE_MAX_WORDS, cases),
        ("learned", FINDING_MAX_WORDS, learned),
    ] {
        texts.extend(each(field, max_words, items));
    }
    for (earlier, item) in earlier_closings.iter().zip(1..) {
        texts.extend(of_earlier(earlier, item));
    }
    texts.extend(trial_counts.iter().zip(1..).map(|(counts, item)| Text {
        field: format!("trial_counts (item {item}).arm"),
        max_words: ARM_MAX_WORDS,
        text: &counts.arm,
    }));
    if let Some(Arms {
        baseline,
        changed,
        repeats: _,
        compare_whole_arms: _,
        compare_cost_and_time: _,
        max_cases_flipped_to_fail: _,
    }) = arms
    {
        texts.push(one("arms.baseline", ARM_MAX_WORDS, baseline));
        texts.push(one("arms.changed", ARM_MAX_WORDS, changed));
    }
    texts
}

pub fn texts_of_adoption(adoption: &Adoption) -> Vec<Text<'_>> {
    let Adoption {
        id: _,
        title,
        replaces,
        evidence: _,
        issue: _,
        reopen_when,
        scope: _,
        rewords,
        default_arm,
    } = adoption;
    let mut texts = vec![
        one("title", NAME_MAX_WORDS, title),
        one("replaces", REPLACES_MAX_WORDS, replaces),
        one("reopen_when", REOPEN_WHEN_MAX_WORDS, reopen_when),
    ];
    if let Some(DefaultArm {
        fingerprint_before,
        fingerprint_after,
    }) = default_arm
    {
        for (field, text) in [
            ("default_arm.fingerprint_before", fingerprint_before),
            ("default_arm.fingerprint_after", fingerprint_after),
        ] {
            texts.push(one(field, FINGERPRINT_MAX_WORDS, text));
        }
    }
    texts.extend(fingerprints(rewords));
    texts
}

fn fingerprints(rewords: &[Rewording]) -> impl Iterator<Item = Text<'_>> {
    rewords.iter().flat_map(|rewording| {
        [
            ("rewords.fingerprint_before", &rewording.fingerprint_before),
            ("rewords.fingerprint_after", &rewording.fingerprint_after),
        ]
        .map(|(field, text)| one(field, FINGERPRINT_MAX_WORDS, text))
    })
}

pub fn texts_of_retirement(retirement: &Retirement) -> Vec<Text<'_>> {
    let Retirement {
        id: _,
        title,
        evidence: _,
        observed,
        return_when,
        retires: _,
        rewords,
    } = retirement;
    let mut texts = vec![
        one("title", NAME_MAX_WORDS, title),
        one("return_when", RETURN_WHEN_MAX_WORDS, return_when),
    ];
    texts.extend(
        observed
            .iter()
            .map(|text| one("observed", OBSERVED_MAX_WORDS, text)),
    );
    texts.extend(fingerprints(rewords));
    texts
}

pub fn texts_of_migration(migration: &Migration) -> Vec<Text<'_>> {
    let Migration {
        slug: _,
        title,
        old,
        new,
        routes,
    } = migration;
    let mut texts = vec![
        one("title", NAME_MAX_WORDS, title),
        one("old.name", NAME_MAX_WORDS, &old.name),
        one("new.name", NAME_MAX_WORDS, &new.name),
    ];
    for route in routes {
        let name = route.name();
        texts.push(one(
            &format!("route ({name}) advance_when"),
            ADVANCE_WHEN_MAX_WORDS,
            route.advance_when(),
        ));
        texts.extend(route.returned().iter().zip(1..).map(|(returned, item)| {
            one(
                &format!("route ({name}) returned (item {item}) reason"),
                RETURN_REASON_MAX_WORDS,
                &returned.reason,
            )
        }));
    }
    texts
}

pub fn findings(record: &Record) -> Vec<(String, &[String])> {
    let mut findings = vec![(String::from("learned"), record.learned.as_slice())];
    for (earlier, item) in record.earlier_closings.iter().zip(1..) {
        findings.push((in_earlier(item, "learned"), &earlier.learned));
    }
    findings
}

fn of_earlier(earlier: &EarlierClosing, item: usize) -> Vec<Text<'_>> {
    let EarlierClosing {
        outcome: _,
        learned,
        uncertain,
        next,
        reopening_evidence,
        trial_counts,
        sessions_used: _,
        usage: _,
        too_easy: _,
    } = earlier;
    let mut texts = each(&in_earlier(item, "learned"), FINDING_MAX_WORDS, learned);
    for (field, max_words, text) in [
        ("uncertain", UNCERTAIN_MAX_WORDS, uncertain),
        ("next", NEXT_MAX_WORDS, next),
        (
            "reopening_evidence",
            REOPENING_EVIDENCE_MAX_WORDS,
            reopening_evidence,
        ),
    ] {
        texts.push(one(&in_earlier(item, field), max_words, text));
    }
    for (nth, counts) in (1..).zip(trial_counts) {
        texts.push(one(
            &in_earlier(item, &format!("trial_counts (item {nth}).arm")),
            ARM_MAX_WORDS,
            &counts.arm,
        ));
    }
    texts
}

fn in_earlier(item: usize, field: &str) -> String {
    format!("earlier_closings (item {item}) {field}")
}

fn each<'a>(field: &str, max_words: usize, items: &'a [String]) -> Vec<Text<'a>> {
    items
        .iter()
        .zip(1..)
        .map(|(text, item)| one(&format!("{field} (item {item})"), max_words, text))
        .collect()
}

fn one<'a>(field: &str, max_words: usize, text: &'a str) -> Text<'a> {
    Text {
        field: field.to_owned(),
        max_words,
        text,
    }
}

fn path_outside_the_repo(word: &str) -> Option<&str> {
    word.char_indices()
        .map(|(at, _)| word.split_at(at))
        .find(|(before, rest)| starts_outside_the_repo(before, rest))
        .map(|(_, path)| path.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '/'))
}

fn starts_outside_the_repo(before: &str, rest: &str) -> bool {
    if continues_a_path(before) || opens_a_glob(before, rest) {
        return false;
    }
    if let Some(home) = rest.strip_prefix('~') {
        return home.split_once('/').is_some_and(|(user, _)| {
            !user.starts_with(|c: char| c.is_ascii_digit())
                && user
                    .chars()
                    .all(|c| c.is_alphanumeric() || "._-".contains(c))
        });
    }
    let path = rest.trim_start_matches('/');
    let slashes = rest.len() - path.len();
    let is_web_address =
        slashes == 2 && before.ends_with(':') && !before.to_lowercase().ends_with("file:");
    slashes > 0
        && !is_web_address
        && path.starts_with(|c: char| c.is_alphanumeric() || "._$<{*".contains(c))
}

fn continues_a_path(before: &str) -> bool {
    let stem = before.trim_end_matches(|c: char| "_-~+*".contains(c));
    stem.ends_with(|c: char| c.is_alphanumeric() || "./)]}%$?#…".contains(c))
        || closes_a_placeholder(stem)
}

fn closes_a_placeholder(stem: &str) -> bool {
    stem.strip_suffix('>')
        .and_then(|inside| inside.rfind(['<', '>']).map(|at| &inside[at..]))
        .is_some_and(|bracket| bracket.starts_with('<'))
}

fn opens_a_glob(before: &str, rest: &str) -> bool {
    let opening = trailing_stars(before);
    let word = rest.trim_end_matches(|c: char| !c.is_alphanumeric() && !"*/".contains(c));
    let is_emphasis = trailing_stars(word) == opening && !word.trim_end_matches('*').ends_with('/');
    opening > 0 && !is_emphasis
}

fn trailing_stars(text: &str) -> usize {
    text.len() - text.trim_end_matches('*').len()
}

#[cfg(test)]
mod tests {
    use super::path_outside_the_repo;

    #[test]
    fn a_path_from_the_root_or_a_home_is_found_wherever_it_stands_in_a_word() {
        for (word, path) in [
            ("/made/up.log", "/made/up.log"),
            ("/tmp", "/tmp"),
            ("(`/made/up`),", "/made/up"),
            ("\"~/notes.md\".", "~/notes.md"),
            ("~/", "~/"),
            ("~someone/notes", "~someone/notes"),
            ("DIR=/made/up", "/made/up"),
            ("host:/made/up", "/made/up"),
            ("[log](/made/up.log)", "/made/up.log"),
            ("//made/up", "//made/up"),
            ("file:///made/up", "///made/up"),
            ("FILE://host/made/up", "//host/made/up"),
            ("2>/made/up.log", "/made/up.log"),
            (">/made/up.log", "/made/up.log"),
            ("2>>/made/up.log", "/made/up.log"),
            (">~/up.log", "~/up.log"),
            ("<name>>/made/up.log", "/made/up.log"),
            ("@/made/up.log", "/made/up.log"),
            ("@~/notes.md", "~/notes.md"),
            ("body=@/made/up.json", "/made/up.json"),
            ("**/made/up.log**", "/made/up.log"),
            ("(**/made/up.log**),", "/made/up.log"),
            ("*/made/up.log.*", "/made/up.log"),
            ("*~/up.log*", "~/up.log"),
            ("_/made/up.log_", "/made/up.log"),
            ("${DIR:-/made/up}", "/made/up"),
        ] {
            assert_eq!(path_outside_the_repo(word), Some(path), "{word}");
        }
    }

    #[test]
    fn a_path_in_the_repo_a_reference_and_an_ordinary_word_pass() {
        for word in [
            "crates/harness/src/main.rs",
            "`crates/harness/src/main.rs:12`",
            "./docs",
            "crates/*/src",
            "crates/<name>/src",
            "crates/<name>-*/src",
            "<name>/src",
            "**/main.rs",
            "`**/main.rs`,",
            "**/tests/**",
            "**/test_*",
            "*/src",
            "made_/up",
            "c++/rust",
            "+/-",
            "#494",
            "made/up#12",
            "https://github.com/made/up/issues/12",
            "(https://made.up/~someone/page)",
            "and/or",
            "`one`/`two`",
            "/",
            "//",
            "~",
            "~5",
            "~3/4",
            "~half",
        ] {
            assert_eq!(path_outside_the_repo(word), None, "{word}");
        }
    }
}
