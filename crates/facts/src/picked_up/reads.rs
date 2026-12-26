use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use wf::report::shell::{
    Place, RanIn, SEARCHES, everything_ran_in_the_past_with_folders_as_named, read_command,
};
use wf::report::{BASH_TOOL, GREP_TOOL, READ_TOOL};

use super::MOST_READ_TO_PICK_UP;
use super::known::Known;
use super::named::{Named, is_a_pattern, is_left_open_below_its_top, named, words_of};
use crate::mentions::uuids_in;

const WRITE_TOOL: &str = "Write";
const SERVED: &str = "mcp__";
const READS_A_CHAT: &str = "__t3_thread_read";
const CHAT_PROGRAM: &str = "t3";
const SHOWS_A_CHAT: [&str; 2] = ["thread", "show"];
const SHOWS_A_SESSION: [&str; 2] = ["sessions", "show"];
const ASKS_FOR_HELP: [&str; 2] = ["--help", "-h"];
const TRANSCRIPT: &str = "jsonl";
const LISTS: [&str; 4] = ["ls", "find", "fd", "stat"];
const GOES_THROUGH: &str = "for";
const SUBSTITUTED: &str = "$(";
const PICKS_SOME: [&str; 2] = ["head", "tail"];
const PASSES_NAMES_ON: [&str; 7] = ["sort", "grep", "awk", "cut", "tac", "uniq", "sed"];
const MOST_WORDS_OF_A_LOOP: usize = 100;
const PICKED_UNLESS_SAID: usize = 10;
const SEARCHES_FOLDERS_BY_ITSELF: [&str; 2] = ["rg", "ag"];
const NARROWS_A_SEARCH: [&str; 4] = ["--include", "--glob", "--iglob", "-g"];
const DOES_NOT_READ: [&str; 41] = [
    "[",
    "[[",
    "basename",
    "cd",
    "chmod",
    "claude",
    "codex",
    "cp",
    "dirname",
    "do",
    "done",
    "du",
    "echo",
    "export",
    "file",
    GOES_THROUGH,
    "gh",
    "git",
    "kill",
    "ln",
    "mkdir",
    "mv",
    "popd",
    "printf",
    "pushd",
    "read",
    "readlink",
    "realpath",
    "rm",
    "rsync",
    "scp",
    "sleep",
    "ssh",
    "tee",
    "test",
    "touch",
    "trash",
    "true",
    "unlink",
    "wc",
    "xargs",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Way {
    RawTranscript,
    ChatInTheApp,
    SessionsShow,
    RecapFile,
    HandoverNote,
}

impl Way {
    pub(crate) const ALL: [Way; 5] = [
        Way::RawTranscript,
        Way::ChatInTheApp,
        Way::SessionsShow,
        Way::RecapFile,
        Way::HandoverNote,
    ];
}

pub(super) type ReadBy = BTreeMap<Way, BTreeSet<String>>;

pub(super) struct Call<'a> {
    pub tool: &'a str,
    pub input: &'a Value,
    pub folder: &'a Path,
    pub at: Timestamp,
}

pub(super) struct Reader<'k> {
    own: String,
    known: &'k Known,
    started_by_it: String,
    scripts: HashMap<PathBuf, String>,
}

fn has_in_a_row(args: &[String], two: [&str; 2]) -> Option<usize> {
    args.windows(2)
        .position(|pair| pair[0] == two[0] && pair[1] == two[1])
        .map(|at| at + 2)
}

fn is_left_open(word: &str) -> bool {
    let name = word
        .strip_prefix('$')
        .map(|name| name.trim_start_matches('{'));
    word == "{}"
        || name
            .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

fn searches_whole_folders(ran: &RanIn) -> bool {
    let args = &ran.ran.args;
    let mut narrowed_to = Vec::new();
    for (at, arg) in args.iter().enumerate() {
        if NARROWS_A_SEARCH.iter().any(|flag| arg.starts_with(flag)) {
            narrowed_to.push(arg);
            narrowed_to.extend(args.get(at + 1));
        }
    }
    let goes_down = SEARCHES_FOLDERS_BY_ITSELF.contains(&ran.ran.program.as_str())
        || args.iter().any(|arg| {
            arg == "--recursive"
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains(['r', 'R']))
        });
    goes_down
        && (narrowed_to.is_empty() || narrowed_to.iter().any(|only| only.contains(TRANSCRIPT)))
}

fn operands(ran: &RanIn) -> Vec<String> {
    if SEARCHES.contains(&ran.ran.program.as_str()) {
        return ran.ran.searches_in();
    }
    let found = [ran.ran.reads(), ran.ran.searches_in()].concat();
    match found.is_empty() {
        true => [ran.ran.args.as_slice(), &ran.ran.read_from].concat(),
        false => found,
    }
}

fn how_many(picks: &RanIn) -> usize {
    picks
        .ran
        .args
        .iter()
        .find_map(|arg| arg.trim_start_matches(['-', 'n']).parse().ok())
        .unwrap_or(PICKED_UNLESS_SAID)
}

fn picked_from_the_list(after: &[RanIn]) -> Option<usize> {
    after
        .iter()
        .take_while(|ran| ran.is_fed_by_a_pipe)
        .find(|ran| !PASSES_NAMES_ON.contains(&ran.ran.program.as_str()))
        .filter(|ran| PICKS_SOME.contains(&ran.ran.program.as_str()))
        .map(how_many)
}

fn lists_the_newest_first(ran: &RanIn) -> bool {
    ran.ran.program == "ls"
        && ran
            .ran
            .args
            .iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains('t'))
}

struct Loops<'r>(Vec<(&'r str, &'r [String])>);

impl<'r> Loops<'r> {
    fn among(all: &'r [RanIn]) -> Loops<'r> {
        let goes_through = |ran: &'r RanIn| match ran.ran.args.as_slice() {
            [name, word, each @ ..]
                if ran.ran.program == GOES_THROUGH
                    && word == "in"
                    && !each.iter().any(|one| one.contains(SUBSTITUTED)) =>
            {
                Some((name.as_str(), each))
            }
            _ => None,
        };
        Loops(all.iter().filter_map(goes_through).collect())
    }

    fn filled_in(&self, word: &str) -> Vec<String> {
        let mut filled = vec![word.to_owned()];
        for (name, each) in &self.0 {
            for written in [format!("${{{name}}}"), format!("${name}")] {
                filled = filled
                    .into_iter()
                    .flat_map(|word| match names_the_whole_variable(&word, &written) {
                        true => each.iter().map(|one| word.replace(&written, one)).collect(),
                        false => vec![word],
                    })
                    .take(MOST_WORDS_OF_A_LOOP)
                    .collect();
            }
        }
        filled
    }
}

fn names_the_whole_variable(word: &str, written: &str) -> bool {
    word.split_once(written).is_some_and(|(_, after)| {
        written.ends_with('}')
            || !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn is_given_a_picked_transcript(ran: &RanIn) -> bool {
    ran.substitutes
        .iter()
        .any(|command| command.contains(TRANSCRIPT))
}

fn add(read: &mut ReadBy, way: Way, sessions: BTreeSet<String>) {
    if !sessions.is_empty() {
        read.entry(way).or_default().extend(sessions);
    }
}

impl<'k> Reader<'k> {
    pub(super) fn of(own: &str, known: &'k Known) -> Reader<'k> {
        Reader {
            own: own.to_owned(),
            known,
            started_by_it: String::new(),
            scripts: HashMap::new(),
        }
    }

    pub(super) fn started_another(&mut self, said: &str) {
        self.started_by_it.push_str(said);
        self.started_by_it.push('\n');
    }

    fn is_its_own(&self, session: &str) -> bool {
        session == self.own || self.started_by_it.contains(session)
    }

    fn but_its_own(&self, session: String) -> BTreeSet<String> {
        match self.is_its_own(&session) {
            true => BTreeSet::new(),
            false => BTreeSet::from([session]),
        }
    }

    fn named_in(&self, word: &str, folder: &Path) -> Option<Named> {
        named(word, folder, self.known.projects.as_deref())
    }

    fn sessions_matching(&self, named: &Named, at: Timestamp) -> (BTreeSet<String>, bool) {
        let (app, pattern) = match named {
            Named::Transcripts { app, below } => (*app, below.clone()),
            Named::FolderOfTranscripts { app, below } if below.is_empty() => {
                (*app, String::from("**/*.jsonl"))
            }
            Named::FolderOfTranscripts { app, below } => (*app, format!("{below}/**/*.jsonl")),
            _ => return (BTreeSet::new(), false),
        };
        if !is_a_pattern(&pattern) {
            let session = self
                .known
                .session_kept_at(app, &pattern)
                .or_else(|| app.session_of(&pattern));
            let others = session.map(|session| self.but_its_own(session));
            return (others.unwrap_or_default(), false);
        }
        let most = MOST_READ_TO_PICK_UP + 1;
        let found = self.known.matching(app, &pattern, &self.own, at, most);
        let mut others = found.others;
        others.retain(|session| !self.is_its_own(session));
        if others.is_empty() && !found.has_own && !self.may_be_its_own(&pattern) {
            others.insert(pattern);
        }
        (others, found.has_own)
    }

    fn may_be_its_own(&self, pattern: &str) -> bool {
        let name = pattern.rsplit('/').next().unwrap_or(pattern);
        globset::Glob::new(name).is_ok_and(|glob| {
            glob.compile_matcher()
                .is_match(format!("{}.{TRANSCRIPT}", self.own))
        })
    }

    fn add_named(&self, read: &mut ReadBy, named: &Named, at: Timestamp) {
        match named {
            Named::Transcripts { .. } | Named::FolderOfTranscripts { .. } => {
                add(
                    read,
                    Way::RawTranscript,
                    self.sessions_matching(named, at).0,
                );
            }
            Named::TranscriptOf(session) => {
                add(read, Way::RawTranscript, self.but_its_own(session.clone()));
            }
            Named::RecapOf(session) => {
                add(read, Way::RecapFile, self.but_its_own(session.clone()));
            }
            Named::HandoverNote => {
                read.entry(Way::HandoverNote).or_default();
            }
        }
    }

    fn add_chat(&self, read: &mut ReadBy, chat: &str) {
        let sessions = self.known.sessions_in_chat(chat);
        if sessions.contains(&self.own) || self.started_by_it.contains(chat) {
            return;
        }
        let session = sessions.last().map_or(chat, String::as_str);
        add(
            read,
            Way::ChatInTheApp,
            self.but_its_own(session.to_owned()),
        );
    }

    pub(super) fn read_by(&mut self, call: &Call<'_>) -> ReadBy {
        let mut read = ReadBy::new();
        let text = |field: &str| call.input[field].as_str();
        match call.tool {
            READ_TOOL => {
                let named = text("file_path").and_then(|path| self.named_in(path, call.folder));
                if let Some(named) = named {
                    self.add_named(&mut read, &named, call.at);
                }
            }
            GREP_TOOL => {
                let path = text("path").unwrap_or(".");
                let narrowed = text("glob").is_some_and(|only| !only.contains(TRANSCRIPT));
                match self.named_in(path, call.folder) {
                    Some(Named::FolderOfTranscripts { .. }) if narrowed => {}
                    Some(named) => self.add_named(&mut read, &named, call.at),
                    None => {}
                }
            }
            WRITE_TOOL => {
                if let Some((path, content)) = text("file_path").zip(text("content")) {
                    self.keep_script(call.folder.join(path), content);
                }
            }
            BASH_TOOL => {
                if let Some(command) = text("command") {
                    self.read_in_shell(&mut read, command, call);
                }
            }
            tool if tool.starts_with(SERVED) && tool.ends_with(READS_A_CHAT) => {
                if let Some(chat) = text("threadId") {
                    self.add_chat(&mut read, chat);
                }
            }
            _ => {}
        }
        read
    }

    fn keep_script(&mut self, path: PathBuf, content: &str) {
        if content.contains(TRANSCRIPT) {
            self.scripts.insert(path, content.to_owned());
        }
    }

    fn read_in_shell(&mut self, read: &mut ReadBy, command: &str, call: &Call<'_>) {
        let here = everything_ran_in_the_past_with_folders_as_named(command, call.folder);
        let loops = Loops::among(&here);
        let mut leaves_a_name_open = false;
        for ran in &here {
            if let Some(content) = &ran.given_on_its_input {
                let folder = ran.folder.as_deref().unwrap_or(call.folder);
                for path in &ran.redirected_into {
                    self.keep_script(folder.join(path), content);
                }
            }
            leaves_a_name_open |= self.read_by_program(read, ran, &loops, call);
        }
        if leaves_a_name_open {
            self.read_from_a_list(read, &here, call);
        }
        let elsewhere = read_command(command, call.folder).ran;
        let loops = Loops::among(&elsewhere);
        for ran in elsewhere
            .iter()
            .filter(|ran| ran.place != Place::ThisMachine)
        {
            self.read_by_program(read, ran, &loops, call);
        }
    }

    fn read_by_program(
        &self,
        read: &mut ReadBy,
        ran: &RanIn,
        loops: &Loops<'_>,
        call: &Call<'_>,
    ) -> bool {
        let program = ran.ran.program.as_str();
        if DOES_NOT_READ.contains(&program) || LISTS.contains(&program) {
            return false;
        }
        let args = &ran.ran.args;
        let asked_for = |two| {
            let after = &args[has_in_a_row(args, two)?..];
            let asks_for_help = after
                .iter()
                .any(|arg| ASKS_FOR_HELP.contains(&arg.as_str()));
            after
                .iter()
                .find(|arg| !arg.starts_with('-') && !asks_for_help)
        };
        if let Some(session) = asked_for(SHOWS_A_SESSION) {
            add(read, Way::SessionsShow, self.but_its_own(session.clone()));
            return false;
        }
        if program == CHAT_PROGRAM
            && let Some(chat) = asked_for(SHOWS_A_CHAT)
        {
            self.add_chat(read, chat);
            return false;
        }
        let folder = ran.folder.as_deref().unwrap_or(call.folder);
        let script_in_a_file = args
            .iter()
            .find_map(|arg| self.scripts.get(&folder.join(arg)));
        let code = ran.ran.code.as_ref().map(|script| &script.code);
        let is_given_a_picked_one = is_given_a_picked_transcript(ran);
        if let Some(code) = code.or(script_in_a_file) {
            if is_given_a_picked_one {
                return true;
            }
            self.read_by_script(read, code, args, folder, call.at);
            return false;
        }
        if is_given_a_picked_one {
            return true;
        }
        let operands: Vec<String> = operands(ran)
            .iter()
            .flat_map(|word| loops.filled_in(word))
            .collect();
        let mut names_one = false;
        for word in operands.iter().flat_map(|operand| words_of(operand)) {
            let Some(named) = self.named_in(word, folder) else {
                continue;
            };
            match named {
                Named::FolderOfTranscripts { .. } if !searches_whole_folders(ran) => continue,
                Named::Transcripts { .. } if is_left_open_below_its_top(word) => {
                    add(read, Way::RawTranscript, BTreeSet::from([word.to_owned()]));
                }
                named => self.add_named(read, &named, call.at),
            }
            names_one = true;
        }
        !names_one && operands.iter().any(|word| is_left_open(word))
    }

    fn read_by_script(
        &self,
        read: &mut ReadBy,
        code: &str,
        args: &[String],
        folder: &Path,
        at: Timestamp,
    ) {
        let texts = || std::iter::once(code).chain(args.iter().map(String::as_str));
        let found: Vec<Named> = texts()
            .flat_map(words_of)
            .filter_map(|word| self.named_in(word, folder))
            .collect();
        let (folders, files): (Vec<Named>, Vec<Named>) =
            found.into_iter().partition(|named| match named {
                Named::FolderOfTranscripts { .. } => true,
                Named::Transcripts { below, .. } => is_a_pattern(below),
                _ => false,
            });
        for named in &files {
            self.add_named(read, named, at);
        }
        if !files.is_empty() || folders.is_empty() || !code.contains(TRANSCRIPT) {
            return;
        }
        let picked: BTreeSet<String> = texts()
            .flat_map(uuids_in)
            .filter(|id| !self.is_its_own(id))
            .map(str::to_owned)
            .collect();
        if picked.is_empty() {
            for named in &folders {
                self.add_named(read, named, at);
            }
        }
        add(read, Way::RawTranscript, picked);
    }

    fn read_from_a_list(&self, read: &mut ReadBy, here: &[RanIn], call: &Call<'_>) {
        for (nth, ran) in here.iter().enumerate() {
            if !LISTS.contains(&ran.ran.program.as_str()) {
                continue;
            }
            let folder = ran.folder.as_deref().unwrap_or(call.folder);
            let picked = picked_from_the_list(&here[nth + 1..]);
            let of_transcripts = ran.ran.args.iter().any(|arg| arg.contains(TRANSCRIPT));
            for named in ran
                .ran
                .args
                .iter()
                .filter_map(|word| self.named_in(word, folder))
            {
                if matches!(named, Named::FolderOfTranscripts { .. }) && !of_transcripts {
                    continue;
                }
                let Some(most) = picked else {
                    self.add_named(read, &named, call.at);
                    continue;
                };
                let (others, has_own) = self.sessions_matching(&named, call.at);
                let its_own = usize::from(has_own && lists_the_newest_first(ran));
                let others = others.into_iter().take(most.saturating_sub(its_own));
                add(read, Way::RawTranscript, others.collect());
            }
        }
    }
}
