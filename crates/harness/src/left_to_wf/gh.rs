use std::path::Path;

use wf::report::shell::{Ran, RanIn, everything_ran_from};

use super::{ShellCall, Write, asks_for_help, graphql, with_files_shown_by_cat};

pub const GH: &str = "gh";
const API: &str = "api";
const GRAPHQL: [&str; 3] = ["graphql", "/graphql", "https://api.github.com/graphql"];
const READING_METHODS: [&str; 3] = ["GET", "HEAD", "OPTIONS"];
const ENDS_THE_FLAGS: &str = "--";
const FROM_A_FILE: char = '@';
const STDIN: &str = "-";
const QUERY: &str = "query";

const READS_OF_PULL_REQUESTS: &[&str] = &[
    "checkout", "checks", "co", "diff", "list", "ls", "status", "view",
];
const READS_OF_ISSUES: &[&str] = &["list", "ls", "status", "view"];
const READS_OF_RELEASES: &[&str] = &["download", "list", "ls", "verify", "verify-asset", "view"];
const READS_OF_REPOSITORIES: &[&str] = &[
    "clone",
    "gitignore",
    "license",
    "list",
    "ls",
    "read-dir",
    "read-file",
    "set-default",
    "view",
];
const KEPT_IN_A_REPOSITORY: [&str; 2] = ["autolink", "deploy-key"];
const READS_OF_WHAT_IS_KEPT: [&str; 3] = ["list", "ls", "view"];
const RUN: &str = "run";

const API_FLAGS_WITH_A_VALUE: [(&str, char); 11] = [
    ("field", 'F'),
    ("header", 'H'),
    ("jq", 'q'),
    ("method", 'X'),
    ("preview", 'p'),
    ("raw-field", 'f'),
    ("template", 't'),
    ("cache", NO_LETTER),
    ("hostname", NO_LETTER),
    ("input", NO_LETTER),
    ("repo", 'R'),
];
const NO_LETTER: char = '\0';

pub struct GhCall<'a> {
    pub args: &'a [String],
    pub folder: Option<&'a Path>,
    pub within: &'a ShellCall,
}

impl GhCall<'_> {
    pub fn writes(&self) -> Option<Write> {
        let (group, after) = command_after_flags(self.args)?;
        if group == API {
            return self.api_writes(after);
        }
        if asks_for_help(after) {
            return None;
        }
        let (name, after) = command_after_flags(after)?;
        if asks_for_help(after) {
            return None;
        }
        let (reads, write) = match group {
            "pr" => (READS_OF_PULL_REQUESTS, Write::PullRequest),
            "issue" => (READS_OF_ISSUES, Write::Issue),
            "release" => (READS_OF_RELEASES, Write::Release),
            "repo" => (READS_OF_REPOSITORIES, Write::Repository),
            "workflow" => return (name == RUN).then_some(Write::Workflow),
            _ => return None,
        };
        let only_looks_at_what_is_kept = group == "repo"
            && KEPT_IN_A_REPOSITORY.contains(&name)
            && command_after_flags(after)
                .is_none_or(|(name, _)| READS_OF_WHAT_IS_KEPT.contains(&name));
        (!reads.contains(&name) && !only_looks_at_what_is_kept).then_some(write)
    }

    fn api_writes(&self, args: &[String]) -> Option<Write> {
        if asks_for_help(args) {
            return None;
        }
        let call = ApiCall::of(args);
        if call.only_reads_by_its_method() {
            return None;
        }
        if call
            .endpoint
            .is_some_and(|endpoint| GRAPHQL.contains(&endpoint))
        {
            return self.mutates(&call).then_some(Write::Mutation);
        }
        Some(Write::Api)
    }

    fn mutates(&self, call: &ApiCall<'_>) -> bool {
        let queries = call
            .fields
            .iter()
            .filter_map(|field| {
                let (name, value) = field.text.split_once('=')?;
                (name == QUERY).then_some((field, value))
            })
            .map(|(field, query)| match query.strip_prefix(FROM_A_FILE) {
                Some(file) if field.reads_files => Query::In(file),
                _ => Query::Written(query),
            });
        queries
            .chain(call.input.map(Query::In))
            .any(|query| match query {
                Query::Written(query) => {
                    let is_known = !is_filled_in_as_it_runs(query);
                    let is_written_here = if is_known {
                        graphql::is_a_mutation(query)
                    } else {
                        graphql::names_a_mutation(&self.within.text)
                    };
                    is_written_here || self.is_filled_in_from_a_mutation(query, is_known)
                }
                Query::In(file) => {
                    graphql::names_a_mutation(&self.within.text)
                        || if file == STDIN {
                            self.may_show_a_file().any(shows_a_mutation)
                        } else {
                            holds_a_mutation(self.folder, file)
                        }
                }
            })
    }

    fn is_filled_in_from_a_mutation(&self, query: &str, is_known: bool) -> bool {
        let filled_in_by = ran_by_the_substitutions_in(query);
        let may_come_from_any = filled_in_by.is_empty() && !is_known;
        self.may_show_a_file()
            .filter(|found| {
                may_come_from_any || filled_in_by.iter().any(|ran| may_be_the_same(ran, found))
            })
            .any(shows_a_mutation)
    }

    fn may_show_a_file(&self) -> impl Iterator<Item = &RanIn> {
        let ShellCall {
            ran,
            ran_with_files_shown_by_cat,
            ..
        } = self.within;
        ran.iter().chain(ran_with_files_shown_by_cat)
    }
}

fn may_be_the_same(as_written: &Ran, found: &RanIn) -> bool {
    let names_a_variable = as_written
        .args
        .iter()
        .chain(&as_written.read_from)
        .any(|word| word.contains(['$', '`']));
    as_written.program == found.ran.program
        && (names_a_variable
            || (as_written.args == found.ran.args && as_written.read_from == found.ran.read_from))
}

fn shows_a_mutation(found: &RanIn) -> bool {
    let shown = found.ran.reads();
    shown
        .iter()
        .chain(&found.ran.paths_named)
        .chain(&found.ran.read_from)
        .any(|file| holds_a_mutation(found.folder.as_deref(), file))
}

fn holds_a_mutation(folder: Option<&Path>, file: &str) -> bool {
    let path = folder.map_or_else(|| Path::new(file).to_owned(), |folder| folder.join(file));
    (folder.is_some() || path.is_absolute())
        && path.is_file()
        && std::fs::read_to_string(path).is_ok_and(|text| graphql::is_a_mutation(&query_in(text)))
}

fn ran_by_the_substitutions_in(query: &str) -> Vec<Ran> {
    [query, &with_files_shown_by_cat(query)]
        .into_iter()
        .flat_map(ran_by_the_substitutions_as_written_in)
        .collect()
}

fn ran_by_the_substitutions_as_written_in(query: &str) -> Vec<Ran> {
    let in_parens = query.match_indices("$(").filter_map(|(at, begins)| {
        let inside = &query[at + begins.len()..];
        let mut open = 1_usize;
        let end = inside.find(|c| {
            match c {
                '(' => open += 1,
                ')' => open -= 1,
                _ => {}
            }
            open == 0
        })?;
        Some(&inside[..end])
    });
    in_parens
        .chain(query.split('`').skip(1).step_by(2))
        .flat_map(|inside| everything_ran_from(inside, Path::new("/")))
        .map(|found| found.ran)
        .collect()
}

enum Query<'a> {
    Written(&'a str),
    In(&'a str),
}

fn is_filled_in_as_it_runs(query: &str) -> bool {
    query.trim_start().starts_with(['$', '`'])
}

fn query_in(text: String) -> String {
    serde_json::from_str::<wf::Value>(&text)
        .ok()
        .and_then(|body| body[QUERY].as_str().map(str::to_owned))
        .unwrap_or(text)
}

fn command_after_flags(args: &[String]) -> Option<(&str, &[String])> {
    let mut rest = args;
    loop {
        let (word, after) = rest.split_first()?;
        let takes_the_next = !word.contains('=') && (word.starts_with("--") || word.len() == 2);
        rest = if !word.starts_with('-') {
            return Some((word, after));
        } else if asks_for_help(rest) {
            return None;
        } else if takes_the_next {
            after.get(1..)?
        } else {
            after
        };
    }
}

struct Field<'a> {
    text: &'a str,
    reads_files: bool,
}

#[derive(Default)]
struct ApiCall<'a> {
    endpoint: Option<&'a str>,
    method: Option<&'a str>,
    fields: Vec<Field<'a>>,
    input: Option<&'a str>,
}

impl<'a> ApiCall<'a> {
    fn of(args: &'a [String]) -> ApiCall<'a> {
        let mut call = ApiCall::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            if arg == ENDS_THE_FLAGS {
                call.endpoint = call.endpoint.or(args.next());
                break;
            }
            if let Some(long) = arg.strip_prefix("--") {
                let (name, attached) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (long, None),
                };
                let is_known = API_FLAGS_WITH_A_VALUE
                    .iter()
                    .any(|(known, _)| *known == name);
                if is_known && let Some(value) = attached.or_else(|| args.next()) {
                    call.is_given(name, value);
                }
            } else if let Some(letters) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                let taking = letters.char_indices().find_map(|(at, letter)| {
                    let (name, _) = API_FLAGS_WITH_A_VALUE
                        .iter()
                        .find(|(_, known)| *known == letter)?;
                    Some((*name, &letters[at + letter.len_utf8()..]))
                });
                if let Some((name, attached)) = taking {
                    let value = if attached.is_empty() {
                        args.next()
                    } else {
                        Some(attached.strip_prefix('=').unwrap_or(attached))
                    };
                    if let Some(value) = value {
                        call.is_given(name, value);
                    }
                }
            } else {
                call.endpoint.get_or_insert(arg);
            }
        }
        call
    }

    fn is_given(&mut self, flag: &str, value: &'a str) {
        match flag {
            "method" => self.method = Some(value),
            "input" => self.input = Some(value),
            "field" | "raw-field" => self.fields.push(Field {
                text: value,
                reads_files: flag == "field",
            }),
            _ => {}
        }
    }

    fn only_reads_by_its_method(&self) -> bool {
        match self.method {
            Some(method) => READING_METHODS
                .iter()
                .any(|reads| method.eq_ignore_ascii_case(reads)),
            None => self.fields.is_empty() && self.input.is_none(),
        }
    }
}
