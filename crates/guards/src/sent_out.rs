mod added_lines;
mod after;
mod at_git;
mod before;
mod commit;
mod flags;
mod github;
mod ignored;
mod push;
mod tree;

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use wf::guard::{Asked, where_it_is_or_would_be};
use wf::report::shell::git::with_home;
use wf::report::shell::{Ran, RanIn, WrittenAround};

pub use self::at_git::each_text_git_sends;
use self::before::CHANGES_WHAT_IS_SENT;
use self::tree::Tree;
use crate::git_words::subcommand;
use crate::in_time::in_time;

pub use self::flags::Flags;
pub use self::github::{Repository, repository_of};
pub use self::ignored::text_it_writes;

const LETTERS_OF_A_COMMIT_SHOWN: usize = 10;
const LARGEST_FILE_READ: u64 = 20_000_000;
const BYTES_THAT_TELL_A_BINARY: usize = 8000;
const LINES_AT_ONCE: usize = 1000;
pub const LINKS: &str = "ln";
pub const SHOWS_A_FILE: [&str; 7] = ["cat", "less", "bat", "nl", "head", "tail", "sed"];
const SUBSTITUTES: [&str; 2] = ["$(", "`"];
const READS_A_FILE: &str = "$(<";
const STANDARD_INPUT: &str = "-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    File {
        path: PathBuf,
        commit: Option<String>,
    },
    GivenFile(PathBuf),
    BranchName,
    TagName,
    MessageOfACommit(Option<String>),
    Flag(String),
    Input,
    TheCall,
    ItsScripts,
    WrittenByTheCall(Option<PathBuf>),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let short = |commit: &str| {
            commit
                .get(..LETTERS_OF_A_COMMIT_SHOWN)
                .unwrap_or(commit)
                .to_owned()
        };
        match self {
            Place::File { path, commit: None } | Place::GivenFile(path) => {
                write!(f, "{}", path.display())
            }
            Place::BranchName => f.write_str("the branch name"),
            Place::TagName => f.write_str("the tag name"),
            Place::File {
                path,
                commit: Some(commit),
            } => write!(f, "{} in commit {}", path.display(), short(commit)),
            Place::MessageOfACommit(None) => f.write_str("the commit message"),
            Place::MessageOfACommit(Some(commit)) => {
                write!(f, "the message of commit {}", short(commit))
            }
            Place::Flag(flag) => write!(f, "the text of {flag}"),
            Place::Input => f.write_str("the text on standard input"),
            Place::TheCall => f.write_str("this call itself"),
            Place::ItsScripts => f.write_str("the scripts of this call"),
            Place::WrittenByTheCall(_) => f.write_str("what this call writes"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub place: Place,
    pub first_line: usize,
    pub text: String,
    pub is_only_its_path: bool,
}

impl Text {
    pub fn only_the_path(path: PathBuf, commit: Option<String>) -> Text {
        Text {
            place: Place::File { path, commit },
            first_line: 1,
            text: String::new(),
            is_only_its_path: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    BeforeItRuns,
    AfterItCommitted,
    AfterItSent,
}

pub struct Call {
    pub moment: Moment,
    pub command: String,
    pub its_scripts: String,
    pub ran: Vec<RanIn>,
    pub written: Vec<PathBuf>,
    pub something_not_named: bool,
    pub index: Option<PathBuf>,
    pub stops_by: Option<Instant>,
}

impl Call {
    fn before_it_runs(
        command: String,
        its_scripts: String,
        ran: Vec<RanIn>,
        writes: WrittenAround,
    ) -> Call {
        let named = writes
            .before
            .named
            .into_iter()
            .chain(writes.by_what_it_printed.named)
            .chain(writes.after.named);
        Call {
            moment: Moment::BeforeItRuns,
            command,
            its_scripts,
            ran,
            written: named.map(|file| where_it_is_or_would_be(&file)).collect(),
            something_not_named: writes.before.something_not_named
                || writes.unnamed_in_an_earlier_pipeline,
            index: None,
            stops_by: None,
        }
    }

    #[cfg(test)]
    pub fn in_folder(command: &str, folder: &Path) -> Call {
        use wf::report::shell::{everything_ran_from, files_written_around};

        Self::before_it_runs(
            command.to_owned(),
            String::new(),
            everything_ran_from(command, folder),
            files_written_around(command, folder, sends_out),
        )
    }

    pub fn writes(&self, file: &Path) -> bool {
        self.written_and_linked()
            .iter()
            .any(|written| written == file)
    }

    pub fn written_and_linked(&self) -> Vec<PathBuf> {
        let links = self.ran.iter().filter(|found| found.ran.program == LINKS);
        let linked = links.filter_map(|found| {
            let folder = found.folder.as_ref()?;
            let mut operands = found.ran.args.iter().filter(|arg| !arg.starts_with('-'));
            let target = Path::new(operands.next()?);
            let name = target.file_name()?;
            let link = operands.next_back().map_or(folder.join(name), |link| {
                let link = folder.join(link);
                if link.is_dir() { link.join(name) } else { link }
            });
            Some(wf::guard::where_it_is_or_would_be(&link))
        });
        self.written.iter().cloned().chain(linked).collect()
    }

    pub fn sends(&self) -> impl Iterator<Item = &RanIn> {
        self.ran.iter().filter(|found| sends_out(&found.ran))
    }
}

fn sends_out(ran: &Ran) -> bool {
    may_send_out(&ran.program, &ran.args)
}

pub fn may_send_out(program: &str, args: &[String]) -> bool {
    match program {
        "git" => subcommand(args).is_some_and(|(name, _)| matches!(name, "commit" | "push")),
        "gh" => github::sends(args),
        _ => false,
    }
}

pub fn within_the_time<T: Send + 'static>(
    asked: &Asked<'_>,
    look: impl FnOnce(&mut Call) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let command = asked.command().unwrap_or_default().to_owned();
    let with_scripts = asked.command_and_scripts().unwrap_or_default();
    let its_scripts = with_scripts.strip_prefix(&command).unwrap_or_default();
    let mut call = Call::before_it_runs(
        command,
        its_scripts.trim_start_matches('\n').to_owned(),
        asked.ran_in_folders(),
        asked.files_written_around(sends_out),
    );
    match asked.time_left() {
        Some(left) => in_time(left, move |stops_by| {
            call.stops_by = Some(stops_by);
            look(&mut call)
        }),
        None => look(&mut call),
    }
}

pub fn each_text_sent_out<'c>(
    call: &'c Call,
    take: &mut dyn FnMut(&'c RanIn, Text),
) -> anyhow::Result<Vec<String>> {
    let mut not_read = Vec::new();
    let mut trees: BTreeMap<PathBuf, Tree> = BTreeMap::new();
    for (nth, found) in call.ran.iter().enumerate() {
        let sends = |found: &RanIn| sends_out(&found.ran);
        let is_before_one_that_sends = || call.ran[nth + 1..].iter().any(sends);
        let changes = call.moment == Moment::BeforeItRuns
            && found.ran.program == "git"
            && subcommand(&found.ran.args)
                .is_some_and(|(name, _)| CHANGES_WHAT_IS_SENT.contains(&name));
        if !sends(found) && !(changes && is_before_one_that_sends()) {
            continue;
        }
        let subcommand_now = subcommand(&found.ran.args).map(|(name, _)| name);
        let is_read_now = if found.ran.program == "gh" {
            call.moment != Moment::AfterItCommitted
        } else {
            subcommand_now.is_some_and(|name| call.moment.reads(name))
        };
        if !is_read_now {
            continue;
        }
        let mut sending = Sending {
            call,
            take: &mut |text| take(found, text),
            not_read: &mut not_read,
            has_told_the_call: false,
        };
        if call.moment == Moment::BeforeItRuns && sends(found) && call.something_not_named {
            sending.leaves_out("which files this call writes is known only when it runs");
        }
        let Some(folder) = &found.folder else {
            sending.leaves_out("the folder it runs in is known only to the shell");
            continue;
        };
        if found.ran.program == "gh" {
            sending.github(found, folder);
        } else {
            sending.git(nth, folder, &mut trees)?;
        }
    }
    Ok(not_read)
}

struct Sending<'a> {
    call: &'a Call,
    take: &'a mut dyn FnMut(Text),
    not_read: &'a mut Vec<String>,
    has_told_the_call: bool,
}

impl Sending<'_> {
    fn leaves_out(&mut self, why: &str) {
        if !self.not_read.iter().any(|told| told == why) {
            self.not_read.push(why.to_owned());
        }
    }

    fn time_is_up(&self) -> bool {
        self.call
            .stops_by
            .is_some_and(|stops_by| os::call_began() >= stops_by)
    }

    fn tells(&mut self, place: &Place, text: &str) {
        let mut first_line = 1;
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        for some in lines.chunks(LINES_AT_ONCE) {
            if self.time_is_up() {
                self.leaves_out(&format!("the time was up before the end of {place}"));
                return;
            }
            (self.take)(Text {
                place: place.clone(),
                first_line,
                text: some.concat(),
                is_only_its_path: false,
            });
            first_line += some.len();
        }
    }

    fn tells_the_call(&mut self, sent: Option<&Path>) {
        (self.take)(Text {
            place: Place::WrittenByTheCall(sent.map(Path::to_path_buf)),
            first_line: 1,
            text: String::new(),
            is_only_its_path: false,
        });
        if !std::mem::replace(&mut self.has_told_the_call, true) {
            let command = self.call.command.clone();
            self.tells(&Place::TheCall, &command);
            let its_scripts = self.call.its_scripts.clone();
            self.tells(&Place::ItsScripts, &its_scripts);
        }
    }

    fn tells_a_file(&mut self, file: &Path, place: Place) {
        if !file.is_file() {
            return;
        }
        let mut bytes = Vec::new();
        let is_whole = std::fs::File::open(file)
            .and_then(|file| file.take(LARGEST_FILE_READ).read_to_end(&mut bytes))
            .is_ok_and(|read| u64::try_from(read).is_ok_and(|read| read < LARGEST_FILE_READ));
        if !is_whole {
            self.leaves_out(&format!("{place} is too large or cannot be read"));
        }
        if let (true, Place::File { path, commit }) = (is_whole && bytes.is_empty(), &place) {
            (self.take)(Text::only_the_path(path.clone(), commit.clone()));
            return;
        }
        let start = &bytes[..bytes.len().min(BYTES_THAT_TELL_A_BINARY)];
        if start.contains(&0) {
            (self.take)(Text {
                place,
                first_line: 1,
                text: String::new(),
                is_only_its_path: false,
            });
        } else {
            self.tells(&place, &String::from_utf8_lossy(&bytes));
        }
    }

    fn tells_a_file_named(&mut self, named: &str, folder: &Path, definite: bool) {
        let home = std::env::home_dir();
        let expanded = ["$HOME", "${HOME}"]
            .into_iter()
            .find_map(|prefix| named.strip_prefix(prefix))
            .filter(|rest| rest.starts_with('/'))
            .zip(home.as_deref())
            .map_or_else(
                || with_home(&[named.to_owned()], home.as_deref()).concat(),
                |(rest, home)| format!("{}{rest}", home.display()),
            );
        let file = folder.join(expanded);
        if definite && !file.is_file() && named.contains('$') && !named.starts_with("$(") {
            self.leaves_out("a file to send could not be found by its name with a shell variable");
        }
        let there = file.canonicalize().unwrap_or_else(|_| file.clone());
        let there = wf::guard::where_it_is_or_would_be(&there);
        if self.call.writes(&there) {
            self.tells_the_call(Some(&there));
        }
        self.tells_a_file(&file, Place::GivenFile(PathBuf::from(named)));
    }

    fn tells_a_file_or_the_input(&mut self, named: &str, found: &RanIn, folder: &Path) {
        if named != STANDARD_INPUT {
            self.tells_a_file_named(named, folder, true);
            return;
        }
        if let Some(given) = &found.given_on_its_input {
            self.tells_a_word(&Place::Input, given, folder);
            return;
        }
        for file in &found.ran.read_from {
            self.tells_a_file_named(file, folder, true);
        }
        if found.ran.read_from.is_empty() {
            self.tells_the_call(None);
            self.tells_files_shown(|_| true);
        }
    }

    fn tells_a_word(&mut self, place: &Place, word: &str, folder: &Path) {
        self.tells(place, word);
        if !SUBSTITUTES.iter().any(|opens| word.contains(opens)) {
            return;
        }
        for (at, opens) in word.match_indices(READS_A_FILE) {
            let named = word[at + opens.len()..].split(')').next();
            let named = named.unwrap_or_default().trim().trim_matches(['"', '\'']);
            if !named.starts_with('<') {
                self.tells_a_file_named(named, folder, true);
            }
        }
        let holds_a_variable = word.replace("$(", "").contains('$');
        self.tells_files_shown(|named| holds_a_variable || word.contains(named));
    }

    fn tells_files_shown(&mut self, is_meant: impl Fn(&str) -> bool) {
        let call = self.call;
        for shown in &call.ran {
            let Some(folder) = &shown.folder else {
                continue;
            };
            if !SHOWS_A_FILE.contains(&shown.ran.program.as_str()) {
                continue;
            }
            for named in shown.ran.paths_named.iter().chain(&shown.ran.read_from) {
                if is_meant(named) {
                    self.tells_a_file_named(named, folder, shown.ran.program != "sed");
                }
            }
        }
    }
}
