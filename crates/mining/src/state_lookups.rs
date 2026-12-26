use std::collections::{BTreeMap, BTreeSet};

use lane::GithubRead;
use serde::{Deserialize, Serialize};
use strum::{EnumIter, IntoEnumIterator};
use wf::report::BASH_TOOL;
use wf::report::shell::git::GitWords;
use wf::report::shell::{Ran, everything_ran};

use crate::calls::{Call, Calls, Session};
use crate::offered::counted;

pub const STATE_LOOKUP: &str = "state-lookup";

const GIT: &str = "git";
const GH: &str = "gh";
const ENDS_THE_FLAGS: &str = "--";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, EnumIter)]
#[serde(rename_all = "kebab-case")]
pub enum Subject {
    BranchAndRemote,
    WorkTrees,
    Tracker,
    Machine,
}

#[derive(Debug, Clone, Copy)]
enum When {
    Always,
    OnlyFlagsFollow,
    NoContentIsAsked,
    ChangesAreOnlyListed,
    BranchesAreOnlyListed,
    ARevisionIsNamed,
    OneNameIsRead,
    TheAddressIsOfIssues,
}

struct Command {
    program: &'static str,
    begins: &'static [&'static str],
    when: When,
}

struct Asks {
    subject: Subject,
    commands: &'static [Command],
    files_in: &'static [&'static str],
}

const fn git(begins: &'static [&'static str], when: When) -> Command {
    Command {
        program: GIT,
        begins,
        when,
    }
}

const fn gh(begins: &'static [&'static str], when: When) -> Command {
    Command {
        program: GH,
        begins,
        when,
    }
}

const fn alone(program: &'static str) -> Command {
    Command {
        program,
        begins: &[],
        when: When::Always,
    }
}

const TABLE: [Asks; 4] = [
    Asks {
        subject: Subject::BranchAndRemote,
        commands: &[
            git(&["fetch"], When::Always),
            git(&["ls-remote"], When::Always),
            git(&["status"], When::Always),
            git(&["cherry"], When::Always),
            git(&["describe"], When::Always),
            git(&["for-each-ref"], When::Always),
            git(&["merge-base"], When::Always),
            git(&["show-branch"], When::Always),
            git(&["show-ref"], When::Always),
            git(&["stash", "list"], When::Always),
            git(&["log"], When::NoContentIsAsked),
            git(&["rev-list"], When::NoContentIsAsked),
            git(&["shortlog"], When::NoContentIsAsked),
            git(&["diff"], When::ChangesAreOnlyListed),
            git(&["show"], When::ChangesAreOnlyListed),
            git(&["branch"], When::BranchesAreOnlyListed),
            git(&["tag"], When::BranchesAreOnlyListed),
            git(&["rev-parse"], When::ARevisionIsNamed),
            git(&["symbolic-ref"], When::OneNameIsRead),
            git(&["reflog"], When::OnlyFlagsFollow),
            git(&["reflog", "show"], When::Always),
            git(&["remote"], When::OnlyFlagsFollow),
            git(&["remote", "get-url"], When::Always),
            git(&["remote", "show"], When::Always),
            git(&["remote", "update"], When::Always),
        ],
        files_in: &[],
    },
    Asks {
        subject: Subject::WorkTrees,
        commands: &[git(&["worktree", "list"], When::Always)],
        files_in: &[],
    },
    Asks {
        subject: Subject::Tracker,
        commands: &[
            gh(&["issue", "list"], When::Always),
            gh(&["issue", "status"], When::Always),
            gh(&["issue", "view"], When::Always),
            gh(&["pr", "checks"], When::Always),
            gh(&["pr", "list"], When::Always),
            gh(&["pr", "status"], When::Always),
            gh(&["pr", "view"], When::Always),
            gh(&["run", "list"], When::Always),
            gh(&["search", "issues"], When::Always),
            gh(&["search", "prs"], When::Always),
            gh(&["status"], When::Always),
            gh(&["api"], When::TheAddressIsOfIssues),
        ],
        files_in: &[],
    },
    Asks {
        subject: Subject::Machine,
        commands: &[
            alone("df"),
            alone("free"),
            alone("top"),
            alone("uptime"),
            alone("vm_stat"),
            alone("vmstat"),
        ],
        files_in: &["/proc/loadavg", "/proc/meminfo", "/proc/pressure"],
    },
];

const ASKS_FOR_CONTENT: [&str; 7] = [
    "-p",
    "-u",
    "--patch",
    "--unified",
    "--cc",
    "--grep",
    "--follow",
];
const ASKS_FOR_CONTENT_WITH_ITS_VALUE_JOINED: [&str; 4] = ["-S", "-G", "-L", "-U"];
const ONLY_LISTS_CHANGES: [&str; 10] = [
    "-s",
    "--no-patch",
    "--quiet",
    "--name-only",
    "--name-status",
    "--stat",
    "--shortstat",
    "--numstat",
    "--dirstat",
    "--summary",
];
const LISTS_BRANCHES: [&str; 8] = [
    "-l",
    "--list",
    "--show-current",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--points-at",
];
const CHANGES_A_BRANCH_WITH_NO_NAME: [&str; 5] = [
    "-d",
    "--delete",
    "--edit-description",
    "--set-upstream-to",
    "--unset-upstream",
];
const GIT_FLAGS_WITH_A_VALUE: [&str; 13] = [
    "-n",
    "--max-count",
    "--skip",
    "--since",
    "--after",
    "--until",
    "--before",
    "--author",
    "--committer",
    "--date",
    "--format",
    "--sort",
    "--git-path",
];
const GH_FLAGS_WITH_A_VALUE: [&str; 9] = [
    "-H",
    "--header",
    "-q",
    "--jq",
    "-t",
    "--template",
    "--cache",
    "--hostname",
    "-p",
];
const GH_METHOD: [&str; 2] = ["-X", "--method"];
const GH_SENDS_A_FIELD: [&str; 5] = ["-f", "-F", "--field", "--raw-field", "--input"];
const ADDRESSES_OF_ISSUES: [&str; 2] = ["issues", "pulls"];
const ADDRESS_OF_CHANGED_FILES: &str = "files";

#[derive(Deserialize)]
struct GithubReadInput {
    kind: GithubRead,
}

fn flag_of(word: &str) -> &str {
    word.split('=').next().unwrap_or(word)
}

struct Given<'a> {
    flags: Vec<&'a str>,
    operands: Vec<&'a str>,
    after_the_flags: &'a [String],
}

impl<'a> Given<'a> {
    fn of(words: &'a [String], flags_with_a_value: &[&str]) -> Given<'a> {
        let end = words
            .iter()
            .position(|word| word == ENDS_THE_FLAGS)
            .unwrap_or(words.len());
        let mut given = Given {
            flags: Vec::new(),
            operands: Vec::new(),
            after_the_flags: words.get(end + 1..).unwrap_or_default(),
        };
        let mut before = words[..end].iter().map(String::as_str);
        while let Some(word) = before.next() {
            if !word.starts_with('-') {
                given.operands.push(word);
                continue;
            }
            given.flags.push(word);
            if flags_with_a_value.contains(&word) {
                before.next();
            }
        }
        given
    }

    fn has_any(&self, flags: &[&str]) -> bool {
        self.flags.iter().any(|flag| flags.contains(&flag_of(flag)))
    }

    fn asks_for_content(&self) -> bool {
        let is_joined = |flag: &&str| {
            ASKS_FOR_CONTENT_WITH_ITS_VALUE_JOINED
                .iter()
                .any(|content| flag.starts_with(content))
        };
        self.has_any(&ASKS_FOR_CONTENT) || self.flags.iter().any(is_joined) || self.names_a_file()
    }

    fn names_a_file(&self) -> bool {
        !self.after_the_flags.is_empty() || self.operands.iter().any(|word| is_a_file(word))
    }
}

fn is_a_file(operand: &str) -> bool {
    if operand.contains([':', '*']) || operand.ends_with('/') {
        return true;
    }
    if operand == "." || operand == ".." || operand.starts_with(['/', '~']) {
        return true;
    }
    if operand.starts_with("./") || operand.starts_with("../") {
        return true;
    }
    if operand.contains("..") || operand.contains(['{', '$', '`']) {
        return false;
    }
    let name = operand.rsplit('/').next().unwrap_or(operand);
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.starts_with(|c: char| c.is_ascii_alphabetic()))
}

impl When {
    fn holds(self, words: &[String]) -> bool {
        let given = Given::of(words, &GIT_FLAGS_WITH_A_VALUE);
        match self {
            When::Always => true,
            When::OnlyFlagsFollow => given.operands.is_empty(),
            When::NoContentIsAsked => !given.asks_for_content(),
            When::ChangesAreOnlyListed => {
                given.has_any(&ONLY_LISTS_CHANGES) && !given.asks_for_content()
            }
            When::BranchesAreOnlyListed => {
                !given.has_any(&CHANGES_A_BRANCH_WITH_NO_NAME)
                    && (given.operands.is_empty() || given.has_any(&LISTS_BRANCHES))
            }
            When::ARevisionIsNamed => !given.operands.is_empty() && !given.names_a_file(),
            When::OneNameIsRead => {
                given.operands.len() == 1 && !given.has_any(&CHANGES_A_BRANCH_WITH_NO_NAME)
            }
            When::TheAddressIsOfIssues => reads_issues_by_address(words),
        }
    }
}

fn reads_issues_by_address(words: &[String]) -> bool {
    let is_sent_with = |word: &str| {
        GH_SENDS_A_FIELD.contains(&flag_of(word))
            || (!word.starts_with("--") && (word.starts_with("-f") || word.starts_with("-F")))
    };
    let valued = [
        &GH_FLAGS_WITH_A_VALUE[..],
        &GH_METHOD[..],
        &GH_SENDS_A_FIELD[..],
    ]
    .concat();
    let given = Given::of(words, &valued);
    let method = words.iter().enumerate().find_map(|(at, word)| {
        if GH_METHOD.contains(&word.as_str()) {
            return words.get(at + 1).map(String::as_str);
        }
        word.strip_prefix("--method=")
            .or_else(|| word.strip_prefix("-X"))
    });
    let only_reads = match method {
        Some(method) => method.eq_ignore_ascii_case("get"),
        None => !given.flags.iter().any(|flag| is_sent_with(flag)),
    };
    only_reads
        && given.operands.first().is_some_and(|address| {
            let path = address.split('?').next().unwrap_or(address);
            let parts: Vec<&str> = path.split('/').collect();
            parts.iter().any(|part| ADDRESSES_OF_ISSUES.contains(part))
                && parts.last() != Some(&ADDRESS_OF_CHANGED_FILES)
        })
}

fn words_after_the_program(ran: &Ran) -> Vec<String> {
    let words = &ran.args_as_sh_splits_them;
    match ran.program.as_str() {
        GIT => {
            let said = GitWords::of(words);
            std::iter::once(said.name.to_owned())
                .chain(said.args.iter().cloned())
                .collect()
        }
        GH => {
            let mut kept = Vec::new();
            let mut words = words.iter();
            while let Some(word) = words.next() {
                if word == "-R" || word == "--repo" {
                    words.next();
                } else if !word.starts_with("-R") && !word.starts_with("--repo=") {
                    kept.push(word.clone());
                }
            }
            kept
        }
        _ => words.clone(),
    }
}

impl Command {
    fn is(&self, program: &str, words: &[String]) -> bool {
        self.program == program
            && words.len() >= self.begins.len()
            && self.begins.iter().zip(words).all(|(one, word)| one == word)
            && self.when.holds(&words[self.begins.len()..])
    }
}

fn subject_of(ran: &Ran) -> Option<Subject> {
    let words = words_after_the_program(ran);
    let opened: Vec<String> = ran.reads().into_iter().chain(ran.searches_in()).collect();
    TABLE
        .iter()
        .find(|asks| {
            asks.commands
                .iter()
                .any(|command| command.is(&ran.program, &words))
                || asks
                    .files_in
                    .iter()
                    .any(|file| opened.iter().any(|path| path.starts_with(file)))
        })
        .map(|asks| asks.subject)
}

pub(crate) fn reads_tool(tool: &str) -> bool {
    tool == BASH_TOOL || tool == lane::served_name(lane::GITHUB_READ_TOOL)
}

fn lookups(calls: &Calls, call: &Call) -> Vec<Subject> {
    if call.logged.tool == lane::served_name(lane::GITHUB_READ_TOOL) {
        return serde_json::from_str(&call.logged.input)
            .ok()
            .filter(|asked: &GithubReadInput| {
                matches!(asked.kind, GithubRead::Issue | GithubRead::Pr)
            })
            .map(|_| Subject::Tracker)
            .into_iter()
            .collect();
    }
    everything_ran(
        &call.pipelines_besides_submit,
        calls.variables_given_to_the_shell(),
    )
    .iter()
    .filter_map(subject_of)
    .collect()
}

pub(crate) fn asks_the_tracker_in_the_shell(calls: &Calls, call: &Call) -> bool {
    call.logged.tool == BASH_TOOL && lookups(calls, call).contains(&Subject::Tracker)
}

pub(crate) fn calls_that_look<'a>(calls: &Calls, before_first_edit: &[&'a Call]) -> Vec<&'a Call> {
    before_first_edit
        .iter()
        .copied()
        .filter(|call| !lookups(calls, call).is_empty())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OnSubject {
    pub subject: Subject,
    pub lookups: usize,
    pub calls: usize,
    pub sessions: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NeverEdited {
    pub sessions_judged: usize,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateLookups {
    pub by_subject: Vec<OnSubject>,
    pub never_edited: NeverEdited,
}

#[derive(Default)]
struct Tally {
    lookups: usize,
    calls: usize,
    sessions: BTreeSet<Session>,
}

impl StateLookups {
    pub(crate) fn of(
        calls: &Calls,
        behind: &[&Call],
        is_judged: impl Fn(Session) -> bool,
    ) -> StateLookups {
        let mut tallies: BTreeMap<Subject, Tally> = Subject::iter()
            .map(|subject| (subject, Tally::default()))
            .collect();
        for call in behind {
            let looked = lookups(calls, call);
            for subject in &looked {
                tallies.entry(*subject).or_default().lookups += 1;
            }
            for subject in looked.into_iter().collect::<BTreeSet<Subject>>() {
                let tally = tallies.entry(subject).or_default();
                tally.calls += 1;
                tally.sessions.insert(call.session);
            }
        }
        let looked_in: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        let never_edited: Vec<Session> = calls
            .sessions
            .iter()
            .filter(|session| is_judged(session.session) && calls.never_edits(session))
            .map(|session| session.session)
            .collect();
        StateLookups {
            by_subject: tallies
                .into_iter()
                .map(|(subject, tally)| OnSubject {
                    subject,
                    lookups: tally.lookups,
                    calls: tally.calls,
                    sessions: tally.sessions.len(),
                })
                .collect(),
            never_edited: NeverEdited {
                sessions_judged: never_edited.len(),
                sessions: never_edited
                    .iter()
                    .filter(|session| looked_in.contains(session))
                    .count(),
            },
        }
    }

    pub(crate) fn human(&self) -> String {
        let mut lines = vec![String::from("lookups by subject:")];
        lines.extend(self.by_subject.iter().map(OnSubject::human));
        lines.push(format!(
            "judged sessions that never edited, counted by every call they made: {}, {} of them with a lookup",
            self.never_edited.sessions_judged, self.never_edited.sessions
        ));
        lines.join("\n")
    }
}

impl OnSubject {
    fn human(&self) -> String {
        format!(
            "  {}: {} in {} of {}",
            self.subject.human(),
            counted(self.lookups, "lookup"),
            counted(self.calls, "call"),
            counted(self.sessions, "session")
        )
    }
}

impl Subject {
    fn human(self) -> &'static str {
        match self {
            Subject::BranchAndRemote => "what the branch and its remote hold",
            Subject::WorkTrees => "which work trees exist",
            Subject::Tracker => "what the tracker says",
            Subject::Machine => "what the machine has free",
        }
    }
}

#[cfg(test)]
mod tests {
    use wf::report::shell::{Variables, everything_ran, pipelines};

    use super::{Subject, subject_of};

    fn subjects(command: &str) -> Vec<Subject> {
        everything_ran(&pipelines(command), Variables::new())
            .iter()
            .filter_map(subject_of)
            .collect()
    }

    #[test]
    fn each_command_that_asks_for_state_is_on_its_subject() {
        for (subject, commands) in [
            (
                Subject::BranchAndRemote,
                &[
                    "git fetch -q origin",
                    "git -C /w -c color.ui=never log --oneline -20",
                    "git log -n 5 origin/main..HEAD",
                    "git log --since 2.days main",
                    "git log 'HEAD@{1.day.ago}' --stat",
                    "git log v1.2 | head -3",
                    "git status --short --branch",
                    "git show --stat HEAD",
                    "git show -s --format=%H v1.2",
                    "git diff --name-only origin/main...HEAD",
                    "git branch",
                    "git branch -vv --all",
                    "git branch --contains abc123",
                    "git rev-parse --abbrev-ref HEAD",
                    "git rev-list --count main..HEAD",
                    "git symbolic-ref refs/remotes/origin/HEAD",
                    "git remote -v",
                    "git stash list",
                    "test \"$(git rev-parse HEAD)\" = abc123",
                ][..],
            ),
            (
                Subject::WorkTrees,
                &["git worktree list --porcelain", "git -C /w worktree list"],
            ),
            (
                Subject::Tracker,
                &[
                    "gh issue view 7 --json body",
                    "gh -R o/r issue list --state open",
                    "gh pr --repo=o/r checks 7",
                    "gh search issues 'is:open flaky'",
                    "gh api 'repos/o/r/issues?state=open' --jq '.[].title'",
                    "gh api -X GET repos/o/r/pulls -f state=all",
                ],
            ),
            (
                Subject::Machine,
                &[
                    "free -g",
                    "df -h /",
                    "uptime",
                    "cat /proc/loadavg",
                    "grep MemAvailable /proc/meminfo",
                ],
            ),
        ] {
            for command in commands {
                assert_eq!(subjects(command), [subject], "{command}");
            }
        }
    }

    #[test]
    fn reading_code_or_changing_something_is_no_state_lookup() {
        for command in [
            "git log -S name -- file",
            "git log -Sname",
            "git log -G 'fn name'",
            "git log -L 1,20:src/a.rs",
            "git log --oneline -5 -- src",
            "git log --oneline src/a.rs",
            "git log --follow Cargo.toml",
            "git log -p -1",
            "git log --grep=flaky",
            "git show HEAD:src/a.rs",
            "git show \"$REV:src/a.rs\"",
            "git show origin/main:Makefile --stat",
            "git show abc123",
            "git show --stat -p HEAD",
            "git diff",
            "git diff main...HEAD",
            "git diff --stat main -- src/a.rs",
            "git grep name",
            "git blame src/a.rs",
            "git ls-files",
            "git cat-file -p HEAD:src/a.rs",
            "git rev-parse --show-toplevel",
            "git rev-parse --git-path hooks",
            "git rev-parse HEAD:src/a.rs",
            "git branch new-one",
            "git branch -D old-one",
            "git branch --unset-upstream",
            "git tag v1",
            "git symbolic-ref HEAD refs/heads/main",
            "git remote add fork ../fork",
            "git stash",
            "git worktree add ../other",
            "git push",
            "gh pr diff 7",
            "gh issue create --title x --body y",
            "gh api repos/o/r/issues -f title=x",
            "gh api repos/o/r/issues -ftitle=x",
            "gh api -X POST repos/o/r/issues",
            "gh api --method=PATCH repos/o/r/issues/7",
            "gh api repos/o/r/contents/src",
            "gh api repos/o/r/pulls/7/files",
            "ssh host free -g",
            "echo git status",
            "grep -rn 'git fetch' src",
            "cat src/free.rs",
        ] {
            assert_eq!(subjects(command), [], "{command}");
        }
    }
}
