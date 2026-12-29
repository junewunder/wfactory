use std::collections::BTreeSet;

use crate::arguments::{self, Takes};
use crate::commands::{self, Ran, Reading};
use crate::files::Files;
use crate::judge::Index;
use crate::sources::{Entry, Runner};
use crate::{Kind, paths, shell, tools};

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash"];
const SHELL_ENDINGS: &[&str] = &[".sh", ".bash"];
const MOST_FOLLOWED: usize = 10_000;
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Followed {
    pub given: Vec<String>,
    pub given_in: Option<String>,
    pub words: Vec<String>,
    pub around: Vec<String>,
    pub directory: Option<String>,
    pub scripts: Vec<usize>,
    pub kinds: Vec<Kind>,
    pub only_sets_up: bool,
    pub asserts: bool,
    pub is_unknown: bool,
    pub was_not_followed: bool,
    pub fails_the_text: bool,
    pub within: Option<Vec<Followed>>,
    pub has_more: bool,
}

impl Followed {
    pub fn not_a_shells(command: &str) -> Followed {
        Followed {
            given: vec![command.to_owned()],
            words: vec![command.to_owned()],
            is_unknown: true,
            ..Followed::default()
        }
    }

    fn not_followed(words: Vec<String>, directory: &str, fails: bool) -> Followed {
        Followed {
            words,
            directory: Some(directory.to_owned()),
            is_unknown: true,
            was_not_followed: true,
            fails_the_text: fails,
            ..Followed::default()
        }
    }

    pub fn change_each_text(&mut self, change: &impl Fn(&mut String)) {
        let words = [&mut self.given, &mut self.words, &mut self.around];
        words.into_iter().flatten().for_each(change);
        let directories = [&mut self.given_in, &mut self.directory];
        directories.into_iter().flatten().for_each(change);
        for within in self.within.iter_mut().flatten() {
            within.change_each_text(change);
        }
    }

    pub fn each<'a>(&'a self, is_altered: bool, all: &mut Vec<(&'a Followed, bool)>) {
        all.push((self, is_altered));
        for within in self.within.iter().flatten() {
            within.each(is_altered || self.has_more, all);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Seen {
    Script(usize),
    File(String, Option<String>),
}

pub struct Follower<'a> {
    scripts: &'a Index<'a>,
    files: &'a Files,
    seen: BTreeSet<Seen>,
    left: usize,
    passed_over: usize,
}

struct ShellFile {
    name: String,
    text: String,
    has_more: bool,
}

impl<'a> Follower<'a> {
    pub fn new(scripts: &'a Index<'a>, files: &'a Files) -> Follower<'a> {
        Follower {
            scripts,
            files,
            seen: BTreeSet::new(),
            left: MOST_FOLLOWED,
            passed_over: 0,
        }
    }

    pub fn run_by(&mut self, script: usize) -> Vec<Followed> {
        self.seen.insert(Seen::Script(script));
        self.script(script, true)
    }

    pub fn words(&mut self, words: &[String]) -> Vec<Followed> {
        let reading = commands::read_words(words, Some(paths::TOP), self.scripts);
        self.all(reading, true)
    }

    pub fn step(
        &mut self,
        settings: &[String],
        text: &str,
        directory: Option<&str>,
    ) -> Vec<Followed> {
        let reading = commands::read_with(settings, &[text.to_owned()], directory, self.scripts);
        self.all(reading, true)
    }

    fn text(&mut self, text: &str, directory: Option<&str>, fails: bool) -> Vec<Followed> {
        let reading = commands::read(&[text.to_owned()], directory, self.scripts);
        self.all(reading, fails)
    }

    fn all(&mut self, reading: Reading, fails: bool) -> Vec<Followed> {
        reading
            .ran
            .into_iter()
            .filter_map(|ran| self.one(ran, fails))
            .collect()
    }

    fn one(&mut self, ran: Ran, fails: bool) -> Option<Followed> {
        let program = paths::file_name(ran.words.first()?).to_owned();
        let fails_the_text = fails && ran.fails_the_text;
        let mut scripts: Vec<usize> = Vec::new();
        for script in ran.calls.iter().flat_map(|call| self.scripts.called(call)) {
            if !scripts.contains(&script) {
                scripts.push(script);
            }
        }
        let mut followed = Followed {
            only_sets_up: !ran.asserts && (ran.only_installs || tools::only_sets_up(&program)),
            asserts: ran.asserts,
            was_not_followed: false,
            is_unknown: ran.is_unknown,
            kinds: ran.kinds,
            has_more: ran.has_more || !ran.around.is_empty(),
            fails_the_text,
            given: ran.given,
            given_in: ran.given_in,
            words: ran.words,
            around: ran.around,
            directory: ran.directory,
            scripts,
            within: None,
        };
        if self.left == 0 {
            followed.is_unknown = true;
            return Some(followed);
        }
        self.left -= 1;
        let file = followed
            .scripts
            .is_empty()
            .then(|| self.shell_file(&followed))
            .flatten();
        if let Some(file) = &file {
            followed.has_more = file.has_more || !followed.around.is_empty();
        }
        let before = followed.has_more.then(|| self.seen.clone());
        let mut is_new = false;
        if let Some(file) = file {
            if self
                .seen
                .insert(Seen::File(file.name, followed.directory.clone()))
            {
                is_new = true;
                let passed_over = self.passed_over;
                let within = self.text(&file.text, followed.directory.as_deref(), fails_the_text);
                let came_to_nothing = within.is_empty() && self.passed_over == passed_over;
                followed.is_unknown = came_to_nothing;
                followed.was_not_followed = came_to_nothing;
                followed.within = (!came_to_nothing).then_some(within);
            }
        } else if followed.scripts.is_empty() {
            return Some(followed);
        } else {
            let mut within = Vec::new();
            for script in followed.scripts.clone() {
                if self.seen.insert(Seen::Script(script)) {
                    is_new = true;
                    within.extend(self.script(script, fails_the_text));
                }
            }
            followed.within = Some(within);
        }
        if let Some(before) = before {
            self.seen = before;
            return Some(followed);
        }
        self.passed_over += usize::from(!is_new);
        is_new.then_some(followed)
    }

    fn script(&mut self, at: usize, fails: bool) -> Vec<Followed> {
        let entry = self.scripts.entry(at);
        let declared = &entry.declared;
        let not_followed = |name: &str, fails| {
            Followed::not_followed(entry.runner.call_of(name), &entry.directory, fails)
        };
        let mut within = Vec::new();
        let passed_over = self.passed_over;
        for (name, found) in self.scripts.each_beside(entry) {
            let fails = fails && !declared.may_skip_calls.contains(name);
            if found.is_empty() && !self.is_a_file_to_make(entry, name) {
                within.push(not_followed(name, fails));
            }
            for beside in found {
                if self.seen.insert(Seen::Script(beside)) {
                    within.extend(self.script(beside, fails));
                } else {
                    self.passed_over += 1;
                }
            }
        }
        if declared.is_made_by_a_pattern {
            within.push(not_followed(&declared.name, fails));
        }
        for (at, text) in declared.runs.iter().enumerate() {
            let fails = fails && !declared.may_skip_runs.contains(&at);
            within.extend(self.text(text, Some(&entry.directory), fails));
        }
        if within.is_empty() && self.passed_over == passed_over {
            within.push(not_followed(&declared.name, fails));
        }
        within
    }

    fn is_a_file_to_make(&self, entry: &Entry, name: &str) -> bool {
        entry.runner == Runner::Make
            && paths::joined(&entry.directory, name).is_some_and(|path| self.files.is_there(&path))
    }

    fn shell_file(&self, ran: &Followed) -> Option<ShellFile> {
        let (first, rest) = ran.words.split_first()?;
        let (file, given, exits_on_error) = if SHELLS.contains(&paths::file_name(first)) {
            let (options, after) = arguments::leading(rest, Takes::by(paths::file_name(first)));
            if options.has(&["-c", "-n"]) {
                return None;
            }
            let (file, given) = after.split_first()?;
            (file, given, options.has(&["-e"]))
        } else if first.contains('/') || matches!(first.as_str(), "." | "source") {
            match first.as_str() {
                "." | "source" => (rest.first()?, &rest[1..], false),
                _ => (first, rest, false),
            }
        } else {
            return None;
        };
        let name = paths::joined(ran.directory.as_deref()?, file)?;
        if !self.files.has(&name) {
            return None;
        }
        let text = self.files.text(&name).ok()??;
        let shebang = text.lines().next().filter(|line| line.starts_with("#!"));
        let is_by_a_shell = match shebang {
            Some(line) => line
                .split(['/', ' '])
                .any(|word| SHELLS.contains(&word.trim())),
            None => SHELL_ENDINGS.iter().any(|ending| name.ends_with(ending)),
        };
        if !is_by_a_shell {
            return None;
        }
        let says_so = shebang.is_some_and(|line| {
            line.split_whitespace()
                .skip(1)
                .any(|word| word.starts_with('-') && word.contains('e'))
        });
        Some(ShellFile {
            text: shell::exiting_on_error(&text, exits_on_error || says_so),
            has_more: !given.is_empty(),
            name,
        })
    }
}
