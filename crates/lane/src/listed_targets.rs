use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use os::{EndWithInput, How, RunsWithInput, WithInput};

use crate::check::Globs;
use crate::git::Git;
use crate::session::shell_join;
use crate::{DEFAULT_GIT_LIMIT, Error};

pub const TARGET_PLACE: &str = "{target}";
const READS_AS_AN_OPTION: char = '-';
const NAMED_AT_MOST: usize = 3;
const PRINTS_WITHIN: Duration = Duration::from_secs(60);
const PRINTS_EXAMPLES_WITHIN: Duration = Duration::from_secs(5);
const PRINTS_AT_MOST: usize = 4 * 1024 * 1024;
const ERROR_KEPT: usize = 2 * 1024;
const SHELL: &str = "sh";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetsOf {
    Check(String),
    Job(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    Matching(String),
    PrintedBy(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct ListedTargets {
    of: TargetsOf,
    rule: Rule,
    runs: RunsWithInput,
    examples: Arc<OnceLock<Vec<String>>>,
}

impl PartialEq for ListedTargets {
    fn eq(&self, other: &ListedTargets) -> bool {
        self.of == other.of && self.rule == other.rule
    }
}

impl Eq for ListedTargets {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoTarget {
    Refused(String),
    Unread(String),
}

impl ListedTargets {
    pub fn matching(of: TargetsOf, pattern: impl Into<String>) -> ListedTargets {
        ListedTargets {
            of,
            rule: Rule::Matching(pattern.into()),
            runs: RunsWithInput::default(),
            examples: Arc::default(),
        }
    }

    pub fn printed_by(
        of: TargetsOf,
        command: Vec<String>,
        ended_with_the_session: &RunsWithInput,
    ) -> ListedTargets {
        ListedTargets {
            of,
            rule: Rule::PrintedBy(command),
            runs: ended_with_the_session.clone(),
            examples: Arc::default(),
        }
    }

    pub fn rule(&self) -> &Rule {
        &self.rule
    }

    pub fn rule_in_words(&self) -> String {
        match &self.rule {
            Rule::Matching(pattern) => format!(
                "a folder or file that `{pattern}` matches, as its path from the top of the checkout"
            ),
            Rule::PrintedBy(command) => {
                format!("a line that `{}` prints", shell_join(command))
            }
        }
    }

    pub fn in_words(&self, checkout: &Path) -> String {
        let examples = self.examples.get_or_init(|| {
            let listed = self.list(checkout, PRINTS_EXAMPLES_WITHIN);
            let mut examples = listed.unwrap_or_else(|why| {
                let (check, job_name) = self.of.names();
                tracing::warn!(
                    name: "targets.examples_left_out",
                    check,
                    job_name,
                    why,
                    "targets.examples_left_out"
                );
                Vec::new()
            });
            examples.truncate(NAMED_AT_MOST);
            examples
        });
        let rule = self.rule_in_words();
        if examples.is_empty() {
            rule
        } else {
            format!("{rule}, such as {}", in_quotes(examples))
        }
    }

    pub fn pick(&self, checkout: &Path, asked: &str) -> Result<String, NoTarget> {
        if asked.starts_with(READS_AS_AN_OPTION) {
            return Err(NoTarget::Refused(format!(
                "{asked:?} starts with {READS_AS_AN_OPTION}, which a command reads as an option: name {}",
                self.rule_in_words()
            )));
        }
        let targets = self.list(checkout, PRINTS_WITHIN).map_err(|why| {
            NoTarget::Unread(format!("which targets there are is unknown: {why}"))
        })?;
        if targets.iter().any(|target| target == asked) {
            return Ok(asked.to_owned());
        }
        let rule = self.rule_in_words();
        Err(NoTarget::Refused(if targets.is_empty() {
            format!("{asked:?} is not {rule}, and there is none here")
        } else {
            let closest = in_quotes(&closest(asked, targets));
            format!("{asked:?} is not {rule}: the closest are {closest}")
        }))
    }

    fn list(&self, checkout: &Path, limit: Duration) -> Result<Vec<String>, String> {
        let (check, job_name) = self.of.names();
        let (pattern, command) = match &self.rule {
            Rule::Matching(pattern) => (Some(pattern.as_str()), None),
            Rule::PrintedBy(command) => (None, Some(shell_join(command))),
        };
        let span = tracing::info_span!("list_targets", check, job_name, pattern, command);
        let _entered = span.enter();
        let listed = match &self.rule {
            Rule::Matching(pattern) => {
                matched(pattern, checkout).map_err(|error| error.to_string())
            }
            Rule::PrintedBy(command) => printed(&self.runs, command, checkout, limit),
        };
        let mut targets = listed.inspect_err(|why| {
            tracing::warn!(name: "targets.not_listed", why, "targets.not_listed");
        })?;
        targets.retain(|target| !target.is_empty() && !target.starts_with(READS_AS_AN_OPTION));
        tracing::info!(name: "targets.listed", count = targets.len(), "targets.listed");
        Ok(targets.into_iter().collect())
    }
}

impl TargetsOf {
    fn names(&self) -> (Option<&str>, Option<&str>) {
        match self {
            TargetsOf::Check(check) => (Some(check), None),
            TargetsOf::Job(job) => (None, Some(job)),
        }
    }
}

fn matched(pattern: &str, checkout: &Path) -> Result<BTreeSet<String>, Error> {
    let globs = Globs::new([pattern], |pattern, why| Error::BadTargetPattern {
        pattern,
        why,
    })?;
    let listed = Git::limited_to(DEFAULT_GIT_LIMIT).bytes(
        checkout,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        None,
    )?;
    let files = listed
        .split(|byte| *byte == 0)
        .filter_map(|file| std::str::from_utf8(file).ok());
    let mut seen = BTreeSet::new();
    for file in files {
        for path in Path::new(file).ancestors().filter_map(Path::to_str) {
            if path.is_empty() || !seen.insert(path) {
                break;
            }
        }
    }
    let is_there = |path: &str| checkout.join(path).symlink_metadata().is_ok();
    Ok(seen
        .into_iter()
        .filter(|path| globs.matches(path) && is_there(path))
        .map(String::from)
        .collect())
}

fn printed(
    runs: &RunsWithInput,
    command: &[String],
    checkout: &Path,
    limit: Duration,
) -> Result<BTreeSet<String>, String> {
    let shown = shell_join(command);
    let ran = runs
        .run(&WithInput {
            program: &PathBuf::from(SHELL),
            args: &[],
            dir: checkout,
            env: &BTreeMap::new(),
            input: format!("exec {shown} </dev/null\n").as_bytes(),
            limit,
            stdout_kept_from_its_start: PRINTS_AT_MOST,
            stderr_kept_from_its_end: ERROR_KEPT,
        })
        .map_err(|error| format!("`{shown}` did not run: {}", error.why()))?;
    let how = match ran.end {
        EndWithInput::ByItself(How::Exited { code: 0 }) => {
            if ran.stdout.left_out > 0 {
                return Err(format!(
                    "`{shown}` printed more than {PRINTS_AT_MOST} bytes"
                ));
            }
            let lines = String::from_utf8_lossy(&ran.stdout.bytes);
            return Ok(lines.lines().map(String::from).collect());
        }
        EndWithInput::ByItself(How::Exited { code }) => format!("failed (exit {code})"),
        EndWithInput::ByItself(How::Signaled { signal }) => format!("ended by signal {signal}"),
        EndWithInput::ByItself(How::OutOfMemory) => String::from("ran out of memory"),
        EndWithInput::AtItsLimit => format!("was stopped at its limit of {limit:?}"),
    };
    let error = String::from_utf8_lossy(&ran.stderr.bytes);
    Err(match error.trim() {
        "" => format!("`{shown}` {how} and printed no error"),
        error => format!("`{shown}` {how}: {error}"),
    })
}

fn in_quotes(targets: &[String]) -> String {
    let quoted: Vec<String> = targets.iter().map(|target| format!("{target:?}")).collect();
    quoted.join(", ")
}

fn closest(asked: &str, mut targets: Vec<String>) -> Vec<String> {
    let last = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    let name = asked.trim_end_matches('/');
    targets.sort_by_cached_key(|target| {
        (
            strsim::damerau_levenshtein(&last(target), &last(name)),
            strsim::damerau_levenshtein(target, name),
        )
    });
    targets.truncate(NAMED_AT_MOST);
    targets
}

pub fn has_a_place_for_a_target(command: &[String]) -> bool {
    command.iter().any(|word| word.contains(TARGET_PLACE))
}

pub(crate) fn with_more(command: &[String], more: &[String]) -> Vec<String> {
    match more {
        [target] if has_a_place_for_a_target(command) => command
            .iter()
            .map(|word| word.replace(TARGET_PLACE, target))
            .collect(),
        _ => [command, more].concat(),
    }
}

pub(crate) fn more_in(command: &[String], started: &[String]) -> Option<Vec<String>> {
    started
        .strip_prefix(command)
        .map(<[String]>::to_vec)
        .or_else(|| Some(vec![target_in(command, started)?]))
}

fn target_in(command: &[String], started: &[String]) -> Option<String> {
    let at = command
        .iter()
        .position(|word| word.contains(TARGET_PLACE))?;
    let (word, filled) = (&command[at], started.get(at)?);
    let places = word.matches(TARGET_PLACE).count();
    let around = word.len() - places * TARGET_PLACE.len();
    let from = word.find(TARGET_PLACE)?;
    let length = filled.len().checked_sub(around)? / places;
    let target = filled.get(from..from + length)?.to_owned();
    (with_more(command, std::slice::from_ref(&target)) == started).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    fn matching(pattern: &str) -> ListedTargets {
        ListedTargets::matching(TargetsOf::Check(String::from("unit")), pattern)
    }

    fn printed_by(script: &str) -> ListedTargets {
        let of = TargetsOf::Job(String::from("sweep"));
        let command = words(&["sh", "-c", script]);
        ListedTargets::printed_by(of, command, &RunsWithInput::default())
    }

    fn checkout() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        git.run(dir.path(), &["init", "-q"]).unwrap();
        for file in [
            "packages/api/a.ts",
            "packages/web/src/b.ts",
            "packages/two words/c.ts",
            "packages/built/out.js",
            "outside/d.ts",
            "-rf/e.ts",
        ] {
            let file = dir.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        std::fs::write(dir.path().join(".gitignore"), "built\n").unwrap();
        dir
    }

    fn list(targets: &ListedTargets, checkout: &Path) -> Vec<String> {
        targets.list(checkout, PRINTS_WITHIN).unwrap()
    }

    #[test]
    fn a_glob_lists_the_folders_and_files_that_git_does_not_ignore() {
        let dir = checkout();
        let listed = |pattern| list(&matching(pattern), dir.path());
        assert_eq!(
            listed("packages/*"),
            ["packages/api", "packages/two words", "packages/web"]
        );
        assert_eq!(listed("packages/**/*.ts").len(), 3);
        assert!(!listed("*").contains(&String::from("-rf")));
    }

    #[test]
    fn a_command_lists_one_target_a_line_as_it_stands() {
        let dir = checkout();
        assert_eq!(
            list(
                &printed_by("printf 'b c\\n\\n$(touch x)\\r\\n-q\\n'"),
                dir.path()
            ),
            ["$(touch x)", "b c"]
        );
        assert_eq!(
            list(&printed_by("cat; ls packages/api"), dir.path()),
            ["a.ts"]
        );
    }

    #[test]
    fn a_command_that_fails_leaves_the_targets_unknown_with_its_error() {
        let dir = checkout();
        for (script, said) in [
            (
                "echo api; echo no network >&2; exit 3",
                "failed (exit 3): no network",
            ),
            ("exit 1", "failed (exit 1) and printed no error"),
            ("kill -9 $$", "ended by signal 9"),
        ] {
            let targets = printed_by(script);
            let Err(NoTarget::Unread(why)) = targets.pick(dir.path(), "api") else {
                panic!("{script} gave targets");
            };
            assert!(why.contains(said), "{why}");
            assert_eq!(targets.in_words(dir.path()), targets.rule_in_words());
        }
        let slow = printed(
            &RunsWithInput::default(),
            &words(&["sleep", "30"]),
            dir.path(),
            Duration::from_millis(50),
        );
        assert!(slow.unwrap_err().contains("stopped at its limit"));
    }

    #[test]
    fn an_unknown_target_is_refused_with_the_closest_few() {
        let dir = checkout();
        let targets = matching("packages/*");
        let refused = |asked| match targets.pick(dir.path(), asked) {
            Err(NoTarget::Refused(why)) => why,
            other => panic!("{asked} gave {other:?}"),
        };
        for (asked, first) in [
            ("packages/wbe", "packages/web"),
            ("api", "packages/api"),
            ("packages/api/", "packages/api"),
            ("../outside", "packages/"),
        ] {
            let why = refused(asked);
            assert!(why.contains(&format!("the closest are \"{first}")), "{why}");
        }
        assert!(refused("-rf").contains("reads as an option"));
        assert_eq!(
            targets.pick(dir.path(), "packages/two words"),
            Ok(String::from("packages/two words"))
        );
        let none = matching("apps/*").pick(dir.path(), "apps/a");
        assert!(matches!(none, Err(NoTarget::Refused(why)) if why.contains("there is none here")));
    }

    #[test]
    fn of_300_targets_three_are_named() {
        let dir = checkout();
        for n in 0..300 {
            std::fs::write(dir.path().join(format!("packages/p{n:03}")), "").unwrap();
        }
        let said = matching("packages/*").in_words(dir.path());
        assert!(said.contains("`packages/*`"), "{said}");
        assert_eq!(said.matches("\"packages/").count(), 3, "{said}");
    }

    #[test]
    fn a_target_is_one_argument_and_is_read_back_from_the_command_it_was_put_in() {
        let odd = "a b'; $(touch x) {target}\n\"";
        for command in [
            words(&["make", "{target}", "-v"]),
            words(&["make", "--only={target}/x", "{target}"]),
            words(&["make", "{target}:{target}é"]),
        ] {
            for target in [odd, "é", "a"] {
                let started = with_more(&command, &words(&[target]));
                assert_eq!(started.len(), command.len());
                assert_eq!(target_in(&command, &started).as_deref(), Some(target));
            }
            assert_eq!(target_in(&command, &words(&["make"])), None);
            assert_eq!(target_in(&command, &words(&["make", "é", "b", "c"])), None);
        }
        assert_eq!(
            with_more(&words(&["make", "{target}", "-v"]), &words(&[odd]))[1],
            odd
        );
    }
}
