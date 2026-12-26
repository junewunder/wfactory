#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};
use std::rc::Rc;
use std::time::SystemTime;

use super::{Git, HowFar};

const NAMED_BY_WHAT_THEY_HOLD: &str = "objects";
const READ_WHOLE_UP_TO: u64 = 1 << 20;

type Given = Rc<RefCell<HashMap<Question, Output>>>;

thread_local! {
    static HANDED_IN: RefCell<Option<Given>> = const { RefCell::new(None) };
}

#[derive(PartialEq, Eq, Hash)]
struct Question {
    folder: Option<PathBuf>,
    args: Vec<OsString>,
    env: Vec<(OsString, Option<OsString>)>,
}

impl Question {
    fn of(command: &Command) -> Question {
        Question {
            folder: command.get_current_dir().map(Path::to_owned),
            args: command.get_args().map(OsString::from).collect(),
            env: command
                .get_envs()
                .map(|(name, value)| (name.to_owned(), value.map(OsString::from)))
                .collect(),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Seen {
    mode: u32,
    length: u64,
    changed_at: Option<SystemTime>,
    holds: Vec<u8>,
}

#[derive(Default)]
pub struct Answers {
    given: Given,
    given_about: RefCell<BTreeMap<PathBuf, Seen>>,
}

impl Answers {
    pub fn handed_in_while_nothing_changes_in<T>(
        &self,
        world: &Path,
        judges: impl FnOnce() -> T,
    ) -> T {
        let now = everything_in(world);
        if *self.given_about.borrow() != now {
            self.given.borrow_mut().clear();
            self.given_about.replace(now);
        }
        HANDED_IN.set(Some(Rc::clone(&self.given)));
        let _ends = Ends;
        judges()
    }
}

struct Ends;

impl Drop for Ends {
    fn drop(&mut self) {
        HANDED_IN.set(None);
    }
}

fn everything_in(world: &Path) -> BTreeMap<PathBuf, Seen> {
    let mut found = BTreeMap::new();
    let mut left = vec![world.to_owned()];
    while let Some(path) = left.pop() {
        let metadata = path.symlink_metadata().unwrap();
        let is_long = metadata.is_file() && metadata.len() > READ_WHOLE_UP_TO;
        let holds = if metadata.is_dir() {
            left.extend(path.read_dir().unwrap().map(|entry| entry.unwrap().path()));
            Vec::new()
        } else if metadata.is_symlink() {
            path.read_link().unwrap().into_os_string().into_vec()
        } else if is_long || path.iter().any(|part| part == NAMED_BY_WHAT_THEY_HOLD) {
            Vec::new()
        } else {
            std::fs::read(&path).unwrap()
        };
        let seen = Seen {
            mode: metadata.permissions().mode(),
            length: if metadata.is_file() {
                metadata.len()
            } else {
                0
            },
            changed_at: is_long.then(|| metadata.modified().unwrap()),
            holds,
        };
        found.insert(path, seen);
    }
    found
}

fn known(command: &Command) -> Option<Output> {
    HANDED_IN.with_borrow(|given| {
        given
            .as_ref()?
            .borrow()
            .get(&Question::of(command))
            .cloned()
    })
}

fn keeps(question: Question, answer: &Output) {
    HANDED_IN.with_borrow(|given| {
        if let Some(given) = given {
            given.borrow_mut().insert(question, answer.clone());
        }
    });
}

pub fn asks_git(command: &mut Command) -> std::io::Result<Output> {
    if let Some(known) = known(command) {
        return Ok(known);
    }
    let question = Question::of(command);
    let answer = command.output()?;
    keeps(question, &answer);
    Ok(answer)
}

pub fn each_line(git: Git<'_>, take: &mut impl FnMut(&[u8])) -> anyhow::Result<HowFar> {
    if let Some(known) = known(&git.command) {
        for line in known.stdout.split_inclusive(|byte| *byte == b'\n') {
            take(line.strip_suffix(b"\n").unwrap_or(line));
        }
        return Ok(HowFar::ToTheEnd);
    }
    let question = Question::of(&git.command);
    let mut stdout = Vec::new();
    let how_far = git.each_line_as_git_says_it(None, &mut |line| {
        stdout.extend_from_slice(line);
        stdout.push(b'\n');
        take(line);
    })?;
    keeps(
        question,
        &Output {
            status: ExitStatus::default(),
            stdout,
            stderr: Vec::new(),
        },
    );
    Ok(how_far)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use super::{Answers, Git, READ_WHOLE_UP_TO};

    type Changes = fn(&Path);

    struct Fixture {
        dir: tempfile::TempDir,
        outside: PathBuf,
        answers: Answers,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let fixture = Fixture {
                outside: dir.path().join("outside"),
                dir,
                answers: Answers::default(),
            };
            for folder in ["world/objects", "outside"] {
                fs::create_dir_all(fixture.at(folder)).unwrap();
            }
            fs::write(fixture.at("world/file"), "one").unwrap();
            symlink("file", fixture.at("world/link")).unwrap();
            let long = fs::File::create(fixture.at("world/long")).unwrap();
            long.set_len(READ_WHOLE_UP_TO + 1).unwrap();
            fixture.git(&["init", "-q"]).bytes().unwrap();
            fixture
        }

        fn at(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn git(&self, args: &[&str]) -> Git<'_> {
            Git::new(&self.outside, args)
        }

        fn while_nothing_changes<T>(&self, judges: impl FnOnce() -> T) -> T {
            let world = self.at("world");
            self.answers
                .handed_in_while_nothing_changes_in(&world, judges)
        }

        fn files_outside(&self) -> usize {
            let listed = self.git(&["ls-files", "--others"]);
            let listed = self.while_nothing_changes(|| listed.bytes().unwrap());
            listed.iter().filter(|byte| **byte == b'\n').count()
        }
    }

    #[test]
    fn git_is_asked_again_only_once_the_folder_differs_in_anything() {
        let changes: [(&str, Changes); 7] = [
            ("what a file holds, at the same length", |world| {
                fs::write(world.join("file"), "two").unwrap();
            }),
            ("who may write a file", |world| {
                let read_only = fs::Permissions::from_mode(0o444);
                fs::set_permissions(world.join("file"), read_only).unwrap();
            }),
            ("a new file", |world| {
                fs::write(world.join("new"), "").unwrap();
            }),
            ("a file gone", |world| {
                fs::remove_file(world.join("new")).unwrap();
            }),
            ("where a link points", |world| {
                fs::remove_file(world.join("link")).unwrap();
                symlink("long", world.join("link")).unwrap();
            }),
            ("a new object", |world| {
                fs::write(world.join("objects/ab"), "").unwrap();
            }),
            ("the length of a long file", |world| {
                let long = fs::File::options().write(true).open(world.join("long"));
                long.unwrap().set_len(READ_WHOLE_UP_TO + 2).unwrap();
            }),
        ];
        let fixture = Fixture::new();
        assert_eq!(fixture.files_outside(), 0);
        for (before, (what, change)) in changes.into_iter().enumerate() {
            fs::write(fixture.outside.join(before.to_string()), "").unwrap();
            assert_eq!(fixture.files_outside(), before, "asked before {what}");
            change(&fixture.at("world"));
            assert_eq!(fixture.files_outside(), before + 1, "{what}");
        }
    }

    #[test]
    fn an_answer_is_given_to_its_own_question_only_and_to_nobody_after_the_judging() {
        let fixture = Fixture::new();
        assert_eq!(fixture.files_outside(), 0);
        fs::write(fixture.outside.join("new"), "").unwrap();
        let all = ["ls-files", "--others", "--exclude=none"];
        let other = fixture.while_nothing_changes(|| fixture.git(&all).bytes().unwrap());
        assert_eq!(other, b"new\n");
        let after = fixture.git(&["ls-files", "--others"]).bytes().unwrap();
        assert_eq!(after, b"new\n");
    }

    #[test]
    fn lines_read_one_by_one_are_the_same_from_git_and_from_the_answer_kept() {
        let fixture = Fixture::new();
        for name in ["one", "two"] {
            fs::write(fixture.outside.join(name), "").unwrap();
        }
        let read = || {
            let mut lines = Vec::new();
            let listed = fixture.git(&["ls-files", "--others"]);
            fixture.while_nothing_changes(|| {
                super::each_line(listed, &mut |line| lines.push(line.to_owned())).unwrap();
            });
            lines
        };
        let from_git = read();
        fs::write(fixture.outside.join("three"), "").unwrap();
        assert_eq!(from_git, [b"one", b"two"]);
        assert_eq!(read(), from_git);
    }
}
