use std::collections::{BTreeMap, BTreeSet};

use facts::line::{INTERRUPTED, REFUSED};
use failures::Verdict;
use regex::Regex;
use serde::Serialize;
use wf::report::BASH_TOOL;
use wf::report::shell::git::GitWords;
use wf::report::shell::{
    Pipeline, Ran, SEARCHES, Scope, Simple, Variables, everything_ran, may_have_given_the_failure,
    pipelines,
};

use crate::calls::{Call, Calls, Session};
use crate::detectors::{commands_shaped, inline_scripts};
use crate::everyday::is_everyday_command;
use crate::opened::CallResult;
use crate::sample::{are_shown_in, public_call, public_tool};
use crate::telling::Rules;

const MOST_CHARS: usize = 200;
const SHORT_OUTPUT_LINES: usize = 5;
const NOTHING_FOUND: i32 = 1;
const TELL_THAT_TWO_DIFFER: [&str; 2] = ["diff", "cmp"];
const ONLY_SHOWS_WHAT_DIFFERS: &str = "comm";
const ALSO_ANSWER_BY_EXIT: [&str; 5] = ["test", "[", "[[", "pgrep", "which"];
const GIT: &str = "git";
const GIT_COMPARES: [&str; 4] = ["diff", "diff-files", "diff-index", "diff-tree"];
const MAKE_GIT_TELL_THAT_TWO_DIFFER: [&str; 3] = ["--exit-code", "--quiet", "--no-index"];
const ENDS_THE_FLAGS: &str = "--";
const GIT_SEARCHES: [&str; 1] = ["grep"];
const GIVE_NO_FAILURE_OF_THEIR_OWN: [&str; 9] = [
    "echo", "printf", "true", ":", "exit", "return", "set", "done", "fi",
];
const MARKS_A_COMPARED_LINE: [char; 6] = ['<', '>', '+', '-', ' ', '\t'];
const ENDED_WITH_ANOTHER_CALL: [&str; 2] =
    ["Cancelled: parallel tool call", "Sibling tool call errored"];
const TAGS: [&str; 2] = ["<tool_use_error>", "</tool_use_error>"];
const LISTS_WHAT_IS_WRONG: [&str; 2] = ["following issue:", "following issues:"];
const TRACEBACK: &str = "Traceback (most recent call last):";
const DO_NO_WORK: [&str; 6] = ["cd", "done", "fi", "esac", "}", ")"];

const STATES_AN_ERROR: &str = r"(?x)
    ^\W*(?:[\w.+/-]+:\s)?(?i:fatal|error|panic)(?:\[\w+\])?:
  | ^[\w.]*(?:Error|Exception)(?:\s\[\w+\])?(?::|$)
  | ^thread\s.+\spanicked\sat\s
  | ^Command\stimed\sout\safter\s
  | ^(?:(?:/\S*/)?(?:ba|z|da|fi|k)?sh:(?:\sline)?\s?\d+:|[\w.+/-]+:)\s(?i:.*\b(?:
      no\ssuch|not\sfound|not\sa|is\snot|permission\sdenied|no\smatches|cannot|can't|could\snot
      |unable\sto|invalid|illegal|unknown|unrecognized|unexpected|missing|refused|denied
      |failed|timed\sout|is\sa\sdirectory
    )\b)
";
const SHOWS_ITS_USAGE: &str = r"(?im)^(?:error: )?usage: ";
const PATH_FROM_A_ROOT: &str =
    r#"(^|[\s('"`\[=:,<>])(?:~|\.{1,2}|\$\{?\w+\}?)?(?:/[^\s'"`,;:()\[\]<>|/]+)+/?"#;
const FILE_OF_ANY_NAME: &str = r"(: (?:[a-z' ]+ )?)[^\s:]+: (No such file or directory|Is a directory|Not a directory|Permission denied)";
const GLOB_WITH_NO_MATCH: &str = r"no matches found: .*";
const COMMAND_TO_APPROVE: &str = r"(requires? approval): .*";
const DATE: &str = r"\b(?:(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun)[a-z]*,? )?(?:(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]* \d{1,2}|\d{1,2} (?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*)\b(?:,? \d{4})?";
const TIME: &str = r"(?:\b\d{4}-\d\d-\d\d[T ]|\b)\d{1,2}:\d\d(?::\d\d(?:\.\d+)?)?(?: ?(?:Z|UTC|[AP]M)\b|[+-]\d\d:?\d\d)?";
const DAY: &str = r"\b\d{4}-\d\d-\d\d\b";
const UUID: &str = r"(?i)\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b";
const LETTERS_AMONG_DIGITS: &str = r"\b(?:[A-Za-z_]*\d+[A-Za-z_]+\d\w*)\b";
const NUMBERED: &str = r"\b([A-Za-z]+_)\d+\b";
const AS_ONE: [(&str, &str); 4] = [
    (
        r"<time>(?:,? <time>)*(?: (?:UTC|GMT|[ECMP][SD]T|CES?T|BST)\b(?: <n>)?)?",
        "<time>",
    ),
    (r"<n>(?:[ ,:.]+<n>)+", "<n>"),
    (r"<path>(?: <path>)+", "<path>"),
    (r"<text>(?: <text>)+", "<text>"),
];
const SAYS_NOTHING_BY_ITSELF: &str =
    r"(?i)<\w+>|\(hidden\)|\b(?:error|fatal|[\w.]*error|[\w.]*exception)\b";
const FEWEST_ID_CHARS: usize = 8;

pub(crate) struct FailureRules {
    varies: Rules,
    states_an_error: Regex,
    shows_its_usage: Regex,
    replaced: Vec<(Regex, &'static str)>,
    letters_among_digits: Regex,
    as_one: Vec<(Regex, &'static str)>,
    says_nothing_by_itself: Regex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkedNext {
    pub call: String,
    pub sessions: usize,
}

impl FailureRules {
    pub(crate) fn new() -> Result<FailureRules, regex::Error> {
        let each = |rules: &[(&str, &'static str)]| {
            rules
                .iter()
                .map(|(rule, with)| Ok((Regex::new(rule)?, *with)))
                .collect::<Result<Vec<_>, regex::Error>>()
        };
        Ok(FailureRules {
            varies: Rules::new()?,
            states_an_error: Regex::new(STATES_AN_ERROR)?,
            shows_its_usage: Regex::new(SHOWS_ITS_USAGE)?,
            replaced: each(&[
                (COMMAND_TO_APPROVE, "$1"),
                (GLOB_WITH_NO_MATCH, "no matches found: <path>"),
                (PATH_FROM_A_ROOT, "$1<path>"),
                (FILE_OF_ANY_NAME, "$1<path>: $2"),
                (UUID, "<id>"),
                (DATE, "<time>"),
                (TIME, "<time>"),
                (DAY, "<time>"),
                (NUMBERED, "$1<n>"),
            ])?,
            letters_among_digits: Regex::new(LETTERS_AMONG_DIGITS)?,
            as_one: each(&AS_ONE)?,
            says_nothing_by_itself: Regex::new(SAYS_NOTHING_BY_ITSELF)?,
        })
    }

    pub(crate) fn shape(&self, call: &Call, result: &CallResult) -> Option<String> {
        if !result.failed || is_a_persons_word(&result.said) {
            return None;
        }
        let line = match result.exit {
            Some(exit) => self.told_by_a_command(call, exit, &result.said)?,
            None => told_by_a_tool(&result.said)?,
        };
        let message = self.without_what_varies(&line);
        let message: String = message.chars().take(MOST_CHARS).collect();
        Some(format!("{}: {message}", call.logged.tool))
    }

    fn told_by_a_command(&self, call: &Call, exit: i32, said: &str) -> Option<String> {
        let (_, output) = said.split_once('\n')?;
        if self.is_of_a_failed_check(call, exit, output) {
            return None;
        }
        let lines: Vec<String> = output
            .split('\n')
            .flat_map(|line| failures::lines_in(line.as_bytes()))
            .filter(|line| !line.trim().is_empty())
            .collect();
        let answered = if exit == NOTHING_FOUND {
            answered_by_exit(&call.logged.input)
        } else {
            Answered::NoQuestion
        };
        if answered == Answered::ThatTwoDiffer {
            return None;
        }
        let ran = &call.pipelines_besides_submit;
        let compares = ran
            .iter()
            .any(|ran| ran.commands.iter().any(shows_a_comparison));
        let not_compared: Vec<String> = lines
            .iter()
            .filter(|line| !compares || !line.starts_with(MARKS_A_COMPARED_LINE))
            .cloned()
            .collect();
        if let Some(stated) = self.error_stated_last(&not_compared) {
            return Some(stated);
        }
        if answered == Answered::MaybeOne {
            return None;
        }
        let is_all_it_says = ran.len() == 1 && lines.len() <= SHORT_OUTPUT_LINES;
        let line = if is_all_it_says {
            lines.first()
        } else {
            lines.last()
        }?;
        let line = line.trim();
        self.says_something(&self.without_what_varies(line), 2)
            .then(|| line.to_owned())
    }

    fn is_of_a_failed_check(&self, call: &Call, exit: i32, output: &str) -> bool {
        if matches!(
            failures::verdict(output.as_bytes()),
            Ok(Some(Verdict::Failed { .. }))
        ) {
            return true;
        }
        runs_a_check(call)
            && !lane::COULD_NOT_RUN.contains(&exit)
            && !self.shows_its_usage.is_match(output)
    }

    fn error_stated_last(&self, lines: &[String]) -> Option<String> {
        let mut in_a_traceback = false;
        let mut stated = None;
        for (at, line) in lines.iter().enumerate() {
            if line.trim() == TRACEBACK {
                in_a_traceback = true;
                continue;
            }
            let ends_the_traceback = in_a_traceback && !line.starts_with(char::is_whitespace);
            in_a_traceback &= !ends_the_traceback;
            if ends_the_traceback || (!in_a_traceback && self.states_an_error.is_match(line)) {
                stated = Some(at);
            }
        }
        let line = lines.get(stated?)?.trim();
        let is_only_a_heading = line.ends_with(':') && !line.contains(char::is_whitespace);
        let next = lines.get(stated? + 1).filter(|_| is_only_a_heading);
        Some(next.map_or_else(|| line.to_owned(), |next| format!("{line} {}", next.trim())))
    }

    fn without_what_varies(&self, line: &str) -> String {
        let placed = self.placed(line);
        if self.says_something(&placed, 1) {
            return placed;
        }
        self.placed(&line.replace(['"', '\'', '`', '“', '”'], " "))
    }

    fn placed(&self, line: &str) -> String {
        let replaced = |text: String, rules: &[(Regex, &'static str)]| {
            rules.iter().fold(text, |text, (rule, with)| {
                rule.replace_all(&text, *with).into_owned()
            })
        };
        let text = replaced(line.to_owned(), &self.replaced);
        let text = self
            .letters_among_digits
            .replace_all(&text, |found: &regex::Captures<'_>| {
                if found[0].len() < FEWEST_ID_CHARS {
                    found[0].to_owned()
                } else {
                    String::from("<id>")
                }
            });
        let text = replaced(self.varies.without_what_varies(&text), &self.as_one);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn says_something(&self, message: &str, words: usize) -> bool {
        self.says_nothing_by_itself
            .replace_all(message, " ")
            .split(|letter: char| !letter.is_alphabetic())
            .filter(|word| word.chars().count() > 1)
            .count()
            >= words
    }
}

fn is_a_persons_word(said: &str) -> bool {
    let said = said.trim_start();
    said.starts_with(REFUSED) || INTERRUPTED.iter().any(|stopped| said.starts_with(stopped))
}

fn told_by_a_tool(said: &str) -> Option<String> {
    let said = TAGS
        .iter()
        .fold(said.to_owned(), |said, tag| said.replace(tag, ""));
    let mut lines = said.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next()?;
    if ENDED_WITH_ANOTHER_CALL
        .iter()
        .any(|ended| first.starts_with(ended))
    {
        return None;
    }
    let what_is_wrong = LISTS_WHAT_IS_WRONG
        .iter()
        .any(|lists| first.ends_with(lists))
        .then(|| lines.next())
        .flatten();
    Some(what_is_wrong.map_or_else(|| first.to_owned(), |wrong| format!("{first} {wrong}")))
}

fn runs_a_check(call: &Call) -> bool {
    everything_ran(&call.pipelines_besides_submit, Variables::new())
        .into_iter()
        .any(|ran| {
            let words: Vec<String> = std::iter::once(ran.program).chain(ran.args).collect();
            repo_checks::kind_of_check_run_by(&words).is_some()
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answered {
    NoQuestion,
    MaybeOne,
    ThatTwoDiffer,
}

fn answered_by_exit(command: &str) -> Answered {
    let gave_it = may_have_given_the_failure(command);
    let only_compared = gave_it.iter().any(compares)
        && gave_it
            .iter()
            .all(|command| compares(command) || gives_no_failure(command));
    if only_compared {
        Answered::ThatTwoDiffer
    } else if gave_it.iter().any(answers_by_its_exit) {
        Answered::MaybeOne
    } else {
        Answered::NoQuestion
    }
}

fn program_run_by(command: &Simple) -> Option<(String, Vec<String>)> {
    let written = command.program_and_arguments_after_keywords_and_assignments();
    let (program, args) = written.split_first()?;
    let as_written = || {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        ((*program).to_owned(), args)
    };
    let ran = Scope::default().ran(command);
    Some(ran.map_or_else(as_written, |ran| (ran.program, ran.args)))
}

pub(crate) fn commands_that_failed(command: &str) -> Vec<Ran> {
    let mut ran = ran_among(
        &may_have_given_the_failure(command),
        &pipelines(command),
        Scope::default(),
    );
    ran.retain(|ran| !GIVE_NO_FAILURE_OF_THEIR_OWN.contains(&ran.program.as_str()));
    ran
}

fn ran_among(sought: &[Simple], pipelines: &[Pipeline], mut scope: Scope) -> Vec<Ran> {
    let mut found = Vec::new();
    for command in pipelines.iter().flat_map(|pipeline| &pipeline.commands) {
        scope.enter(command);
        found.extend(ran_among(sought, &command.substitutions(), scope.inside()));
        if sought.contains(command) {
            found.extend(scope.ran(command));
        }
        scope.follow(command);
    }
    found
}

fn gives_no_failure(command: &Simple) -> bool {
    program_run_by(command)
        .is_none_or(|(program, _)| GIVE_NO_FAILURE_OF_THEIR_OWN.contains(&program.as_str()))
}

fn compares(command: &Simple) -> bool {
    program_run_by(command).is_some_and(|(program, args)| {
        TELL_THAT_TWO_DIFFER.contains(&program.as_str()) || runs_git(&program, &args, &GIT_COMPARES)
    })
}

fn shows_a_comparison(command: &Simple) -> bool {
    compares(command)
        || program_run_by(command).is_some_and(|(program, _)| program == ONLY_SHOWS_WHAT_DIFFERS)
}

fn runs_git(program: &str, args: &[String], subcommands: &[&str]) -> bool {
    program == GIT && subcommands.contains(&GitWords::of(args).name)
}

fn answers_by_its_exit(command: &Simple) -> bool {
    program_run_by(command).is_some_and(|(program, args)| {
        let git_tells_that_two_differ = || {
            runs_git(&program, &args, &GIT_COMPARES)
                && GitWords::of(&args)
                    .args
                    .iter()
                    .take_while(|arg| *arg != ENDS_THE_FLAGS)
                    .any(|arg| MAKE_GIT_TELL_THAT_TWO_DIFFER.contains(&arg.as_str()))
        };
        SEARCHES.contains(&program.as_str())
            || ALSO_ANSWER_BY_EXIT.contains(&program.as_str())
            || TELL_THAT_TWO_DIFFER.contains(&program.as_str())
            || runs_git(&program, &args, &GIT_SEARCHES)
            || git_tells_that_two_differ()
    })
}

pub(crate) fn shapes(_: &Calls, call: &Call) -> Vec<String> {
    let result = call.result.as_ref();
    result
        .and_then(|result| result.fails_with.clone())
        .into_iter()
        .collect()
}

fn calls_that_worked_next<'a>(
    calls: &'a Calls,
    behind: &[&Call],
) -> BTreeMap<Session, Vec<&'a Call>> {
    let mut failed_at: BTreeMap<Session, BTreeSet<i64>> = BTreeMap::new();
    for call in behind {
        failed_at
            .entry(call.session)
            .or_default()
            .insert(call.logged.n);
    }
    let mut worked: BTreeMap<Session, Vec<&Call>> = BTreeMap::new();
    for logged in &calls.sessions {
        let Some(failed) = failed_at.get(&logged.session) else {
            continue;
        };
        let next = logged
            .calls
            .iter()
            .enumerate()
            .filter(|(_, call)| failed.contains(&call.logged.n))
            .filter_map(|(at, failed)| {
                logged.calls[at + 1..].iter().find(|next| {
                    next.agent == failed.agent
                        && next.result.as_ref().is_some_and(|result| !result.failed)
                })
            });
        worked.entry(logged.session).or_default().extend(next);
    }
    worked
}

pub(crate) fn worked_next(calls: &Calls, behind: &[&Call]) -> Option<WorkedNext> {
    let failed_in: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
    let mut sessions: BTreeMap<String, usize> = BTreeMap::new();
    for next in calls_that_worked_next(calls, behind).into_values() {
        let next: BTreeSet<String> = next
            .into_iter()
            .flat_map(|next| called(calls, next))
            .collect();
        for call in next {
            *sessions.entry(call).or_default() += 1;
        }
    }
    sessions
        .into_iter()
        .filter(|(_, sessions)| *sessions > 1 && 2 * sessions > failed_in.len())
        .max_by_key(|(call, sessions)| (*sessions, !is_everyday(call), call.len()))
        .map(|(call, sessions)| WorkedNext { call, sessions })
}

pub(crate) fn may_show_what_worked_next(
    calls: &Calls,
    behind: &[&Call],
    next: &WorkedNext,
) -> bool {
    let Some(command) = next
        .call
        .strip_prefix(BASH_TOOL)
        .and_then(|call| call.strip_prefix(": "))
    else {
        let tool = next.call.split(' ').next().unwrap_or_default();
        return public_tool(tool) == tool;
    };
    let shown: Vec<String> = calls_that_worked_next(calls, behind)
        .into_iter()
        .filter_map(|(session, worked)| {
            let session = calls.sessions.iter().find(|one| one.session == session)?;
            Some((session, worked))
        })
        .flat_map(|(session, worked)| {
            worked
                .into_iter()
                .filter(|call| called(calls, call).contains(&next.call))
                .map(|call| public_call(calls, session, call).text)
        })
        .collect();
    are_shown_in(command, &shown)
}

fn is_everyday(call: &str) -> bool {
    call.strip_prefix(BASH_TOOL)
        .and_then(|command| command.strip_prefix(": "))
        .is_some_and(|command| command.split(" | ").all(is_everyday_command))
}

fn called(calls: &Calls, call: &Call) -> Vec<String> {
    let tool = &call.logged.tool;
    if tool == BASH_TOOL {
        let does_no_work = |command: &String| {
            command
                .split(' ')
                .next()
                .is_none_or(|program| DO_NO_WORK.contains(&program))
        };
        return commands_shaped(call, Simple::shape_without_paths)
            .into_iter()
            .filter(|command| !does_no_work(command))
            .chain(inline_scripts(calls, call))
            .map(|command| format!("{tool}: {command}"))
            .collect();
    }
    let fields: Vec<&str> = call.fields_given.iter().map(String::as_str).collect();
    if fields.is_empty() {
        return vec![tool.clone()];
    }
    vec![format!("{tool} with {}", fields.join(", "))]
}

impl WorkedNext {
    pub(crate) fn human(&self, sessions: usize) -> String {
        format!(
            "the next call that worked, in {} of {sessions} sessions: {}",
            self.sessions, self.call
        )
    }
}
