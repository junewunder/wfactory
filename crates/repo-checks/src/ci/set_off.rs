use regex::Regex;

use super::Trigger;

const PUSH: &str = "push";
const PUT_UP_OR_CHANGED: &[&str] = &["opened", "synchronize", "reopened", "ready_for_review"];

struct Pattern {
    takes_out: bool,
    regex: Option<Regex>,
}

impl Pattern {
    fn of(written: &str) -> Pattern {
        let (takes_out, pattern) = match written.strip_prefix('!') {
            Some(pattern) => (true, pattern),
            None => (false, written),
        };
        Pattern {
            takes_out,
            regex: Regex::new(&as_a_regex(pattern)).ok(),
        }
    }

    fn matches(&self, name: &str) -> bool {
        match &self.regex {
            Some(regex) => regex.is_match(name),
            None => !self.takes_out,
        }
    }
}

fn picks(patterns: &[Pattern], name: &str) -> bool {
    patterns
        .iter()
        .rev()
        .find(|pattern| pattern.matches(name))
        .is_some_and(|pattern| !pattern.takes_out)
}

fn read(patterns: &[String]) -> Vec<Pattern> {
    patterns
        .iter()
        .map(|pattern| Pattern::of(pattern))
        .collect()
}

fn as_a_regex(pattern: &str) -> String {
    let mut out = String::from("^");
    let mut chars = pattern.chars().peekable();
    let mut starts_a_part = true;
    while let Some(c) = chars.next() {
        let is_at_the_start = std::mem::replace(&mut starts_a_part, c == '/');
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                if is_at_the_start && chars.next_if_eq(&'/').is_some() {
                    out.push_str("(?:.*/)?");
                    starts_a_part = true;
                } else {
                    out.push_str("(?:.*)");
                }
            }
            '*' => out.push_str("(?:[^/]*)"),
            '?' | '+' if out.len() > 1 => out.push(c),
            '[' => {
                out.push('[');
                for c in chars.by_ref().take_while(|c| *c != ']') {
                    if !(c.is_ascii_alphanumeric() || c == '-') {
                        out.push('\\');
                    }
                    out.push(c);
                }
                out.push(']');
            }
            '\\' => out.push_str(&regex::escape(&chars.next().unwrap_or(c).to_string())),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out.push('$');
    out
}

impl Trigger {
    pub fn is_set_off_by(&self, changed: &[String], base: &str) -> bool {
        let is_of_a_change = self.types.is_empty()
            || self
                .types
                .iter()
                .any(|of| PUT_UP_OR_CHANGED.contains(&of.as_str()));
        is_of_a_change && self.is_for_the_base(base) && self.has_a_path_in(changed)
    }

    fn is_for_the_base(&self, base: &str) -> bool {
        if self.event == PUSH {
            return true;
        }
        (self.branches.is_empty() || picks(&read(&self.branches), base))
            && !picks(&read(&self.branches_ignore), base)
    }

    fn has_a_path_in(&self, changed: &[String]) -> bool {
        let paths = read(&self.paths);
        let mut ignored = read(&self.paths_ignore);
        ignored.retain(|pattern| pattern.regex.is_some());
        changed
            .iter()
            .any(|path| (paths.is_empty() || picks(&paths, path)) && !picks(&ignored, path))
    }
}

#[cfg(test)]
mod tests {
    use super::{Pattern, Trigger};

    #[test]
    fn a_pattern_matches_as_githubs_filters_do() {
        for (pattern, name, matches) in [
            ("*", "README.md", true),
            ("*", "docs/a.md", false),
            ("**", "docs/a/b.md", true),
            ("**.js", "src/js/app.js", true),
            ("*.jsx?", "page.js", true),
            ("*.jsx?", "page.jsx", true),
            ("docs/*", "docs/a.md", true),
            ("docs/*", "docs/a/b.md", false),
            ("docs/**", "docs/a/b.md", true),
            ("docs/**/*.md", "docs/a.md", true),
            ("**/docs/**", "docs/a.md", true),
            ("**/docs/**", "web/docs/a/b.md", true),
            ("**/*src/**", "a/src/app.js", true),
            ("**/README.md", "README.md", true),
            ("**/*-post.md", "a/my-post.md", true),
            ("v[12].[0-9]+", "v1.10", true),
            ("v[12].[0-9]+", "v3.1", false),
            ("a.md", "a-md", false),
            ("docs", "docs/a.md", false),
        ] {
            let read = Pattern::of(pattern);
            assert_eq!(read.matches(name), matches, "{pattern} {name}");
        }
    }

    #[test]
    fn a_trigger_is_set_off_by_its_paths_its_base_and_its_types() {
        let of = |change: fn(&mut Trigger)| {
            let mut trigger = Trigger {
                event: String::from("pull_request"),
                paths: Vec::new(),
                paths_ignore: Vec::new(),
                branches: Vec::new(),
                branches_ignore: Vec::new(),
                types: Vec::new(),
            };
            change(&mut trigger);
            trigger
        };
        let some = |words: &[&str]| words.iter().map(ToString::to_string).collect::<Vec<_>>();
        type Case = (fn(&mut Trigger), &'static [&'static str], bool);
        let cases: [Case; 14] = [
            (|_| {}, &["a.md"], true),
            (|on| on.paths = vec!["web/**".into()], &["a.md"], false),
            (
                |on| on.paths = vec!["web/**".into()],
                &["a.md", "web/b"],
                true,
            ),
            (
                |on| on.paths = vec!["web/**".into(), "!web/docs/**".into()],
                &["web/docs/a"],
                false,
            ),
            (
                |on| {
                    on.paths = vec!["web/**".into(), "!web/docs/**".into(), "web/docs/a".into()];
                },
                &["web/docs/a"],
                true,
            ),
            (|on| on.paths = vec!["[".into()], &["a.md"], true),
            (|on| on.paths_ignore = vec!["[".into()], &["a.md"], true),
            (|on| on.paths_ignore = vec!["*.md".into()], &["a.md"], false),
            (
                |on| on.paths_ignore = vec!["*.md".into()],
                &["a.md", "web/b"],
                true,
            ),
            (|on| on.branches = vec!["main".into()], &["a.md"], true),
            (
                |on| on.branches = vec!["release/**".into()],
                &["a.md"],
                false,
            ),
            (
                |on| on.branches_ignore = vec!["ma*".into()],
                &["a.md"],
                false,
            ),
            (|on| on.types = vec!["closed".into()], &["a.md"], false),
            (
                |on| on.types = vec!["labeled".into(), "synchronize".into()],
                &["a.md"],
                true,
            ),
        ];
        for (change, changed, is_set_off) in cases {
            let trigger = of(change);
            let set_off = trigger.is_set_off_by(&some(changed), "main");
            assert_eq!(set_off, is_set_off, "{trigger:?} {changed:?}");
        }
    }
}
