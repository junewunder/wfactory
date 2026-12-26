use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::{Goes, Held, Place};
use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::session_word::{Event as Change, State};
use serde::{Deserialize, Serialize};
use together::Session;

use super::sender::Sender;
use super::telling::{TELLING, Telling};
use crate::kept::{files_in, is_a, lock, made, read, write};
use crate::recap::minute;

const FOLDER: &str = "words";
const WORD: &str = "word";
const MOST_LETTERS_AT_ONCE: usize = 9000;
pub const KEPT_FOR: SignedDuration = SignedDuration::from_hours(7 * 24);

pub const WORDS: Place = Place {
    name: "words",
    path: FOLDER,
    holds: "what one session or a person at a terminal left for another session to read, until it is read or a week has passed, with the start of what the sending session was first asked; and which sessions are running a command that leaves some",
    typed_by_a_person: true,
    count,
    remove,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    pub from: Sender,
    pub to: Session,
    pub at: Timestamp,
    pub text: String,
}

impl Word {
    pub fn length(&self) -> usize {
        self.text.chars().count()
    }

    fn is_too_old(&self, now: Timestamp) -> bool {
        now.duration_since(self.at) >= KEPT_FOR
    }

    fn for_the_session(&self) -> String {
        let quoted: Vec<String> = self.text.lines().map(|line| format!("> {line}")).collect();
        format!(
            "{} It was left at {}, and wf brings it once.\n{}",
            self.from.introduces_it(),
            minute(self.at),
            quoted.join("\n")
        )
    }

    fn moves(&self, from: State, on: Change) -> anyhow::Result<()> {
        let to = machines::step(from, on)?;
        tracing::info!(
            name: "session_word.moved",
            machine = State::NAME,
            sender = self.from.to_log(),
            receiver = self.to.id,
            length = self.length(),
            from = %from,
            event = %on,
            to = %to,
            "session_word.moved"
        );
        Ok(())
    }

    fn is_taken_or_logged(&self, path: &Path, on: Change) -> bool {
        let removed =
            std::fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()));
        let is_taken = removed.is_ok();
        if let Err(error) = removed.and_then(|()| self.moves(State::Waiting, on)) {
            log_passed_over(&error);
        }
        is_taken
    }
}

fn log_passed_over(error: &anyhow::Error) {
    tracing::warn!(name: "session_word.file_passed_over", error = format!("{error:#}"), "session_word.file_passed_over");
}

fn or_logged<T>(read: anyhow::Result<Option<T>>) -> Option<T> {
    read.unwrap_or_else(|error| {
        log_passed_over(&error);
        None
    })
}

fn word_in(path: &Path) -> anyhow::Result<Option<Word>> {
    read(path).map_err(|error| match error.is::<serde_json::Error>() {
        true => anyhow::anyhow!(
            "{} is not in the form this build of wf writes: remove it, or run the build that wrote it",
            path.display()
        ),
        false => error,
    })
}

pub struct Words {
    state_dir: PathBuf,
    folder: PathBuf,
}

fn files_begin_with(session: &Session) -> String {
    let [app, id] = [&session.app, &session.id].map(|part| together::as_file_name(part));
    format!("{app}.{id}.")
}

impl Words {
    pub fn in_state(state_dir: &Path) -> Words {
        Words {
            state_dir: state_dir.to_path_buf(),
            folder: state_dir.join(FOLDER),
        }
    }

    fn files(&self, kind: &str) -> anyhow::Result<Vec<PathBuf>> {
        let mut files = files_in(&self.folder)?;
        files.retain(|path| is_a(kind, path));
        files.sort();
        Ok(files)
    }

    fn files_for(&self, session: &Session) -> anyhow::Result<Vec<PathBuf>> {
        let begin = files_begin_with(session);
        let mut files = self.files(WORD)?;
        files.retain(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&begin))
        });
        Ok(files)
    }

    pub fn has_any(&self) -> bool {
        self.files(WORD).is_ok_and(|files| !files.is_empty())
    }

    pub fn has_some_for(&self, session: &Session) -> bool {
        self.files_for(session).is_ok_and(|files| !files.is_empty())
    }

    pub fn leave(&self, word: &Word) -> anyhow::Result<()> {
        let folder = made(self.folder.clone())?;
        let _locked_folder = lock(&folder)?;
        if let Some(why) = lane::forgotten_on_request(&self.state_dir, &word.to.id) {
            anyhow::bail!("nothing is kept for session {}: {why}", word.to.id);
        }
        let name = format!(
            "{}{:020}-{}.{WORD}",
            files_begin_with(&word.to),
            word.at.as_microsecond(),
            std::process::id()
        );
        write(&folder, &folder.join(name), word)?;
        word.moves(State::INITIAL, Change::Leave)
    }

    pub fn bring(
        &self,
        session: &Session,
        now: Timestamp,
        has_time: impl Fn() -> bool,
    ) -> anyhow::Result<Vec<String>> {
        let _locked_folder = lock(&self.folder)?;
        let mut brought = Vec::new();
        let mut letters = 0;
        for path in self.files_for(session)? {
            let Some(word) = or_logged(word_in(&path)) else {
                continue;
            };
            if word.is_too_old(now) {
                word.is_taken_or_logged(&path, Change::Expire);
                continue;
            }
            let text = word.for_the_session();
            letters += text.chars().count();
            let is_too_much = !brought.is_empty() && letters > MOST_LETTERS_AT_ONCE;
            if is_too_much || !has_time() {
                break;
            }
            if word.is_taken_or_logged(&path, Change::Bring) {
                brought.push(text);
            }
        }
        Ok(brought)
    }

    pub fn drop_the_unread_or_log(&self, now: Timestamp) {
        if let Err(error) = self.drop_the_unread(now) {
            tracing::warn!(name: "session_word.old_not_dropped", error = format!("{error:#}"), "session_word.old_not_dropped");
        }
    }

    fn drop_the_unread(&self, now: Timestamp) -> anyhow::Result<()> {
        if self.files(WORD)?.is_empty() {
            return Ok(());
        }
        let _locked_folder = lock(&self.folder)?;
        for path in self.files(WORD)? {
            if let Some(word) = or_logged(word_in(&path)).filter(|word| word.is_too_old(now)) {
                word.is_taken_or_logged(&path, Change::Expire);
            }
        }
        Ok(())
    }

    pub fn telling(&self) -> anyhow::Result<Vec<(PathBuf, Telling)>> {
        let mut telling = Vec::new();
        for path in self.files(TELLING)? {
            telling.extend(or_logged(read(&path)).map(|told| (path, told)));
        }
        Ok(telling)
    }

    pub fn note_telling(&self, telling: &Telling, call: &str) -> anyhow::Result<()> {
        let folder = made(self.folder.clone())?;
        let _locked_folder = lock(&folder)?;
        if lane::forgotten_on_request(&self.state_dir, &telling.session.id).is_some() {
            return Ok(());
        }
        write(&folder, &self.telling_path(&telling.session, call), telling)
    }

    pub fn telling_path(&self, session: &Session, call: &str) -> PathBuf {
        let call = together::as_file_name(call);
        let name = format!("{}{call}.{TELLING}", files_begin_with(session));
        self.folder.join(name)
    }
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let words = Words::in_state(state_dir);
    let mut held = Vec::new();
    for path in words.files(WORD)? {
        if let Some(word) = word_in(&path)? {
            let sender = word.from.session_id().map(str::to_owned);
            let sessions = std::iter::once(word.to.id).chain(sender).collect();
            held.extend(Held::of_file(&path, sessions, None)?);
        }
    }
    for path in words.files(TELLING)? {
        if let Some(telling) = read::<Telling>(&path)? {
            held.extend(Held::of_file(&path, vec![telling.session.id], None)?);
        }
    }
    Ok(held)
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let folder = state_dir.join(FOLDER);
    if !folder.try_exists()? {
        return Ok(());
    }
    let _locked_folder = lock(&folder)?;
    let left_by_a_killed_writer = files_in(&folder)?
        .into_iter()
        .filter(|path| !is_a(WORD, path) && !is_a(TELLING, path));
    let going = count(state_dir)?.into_iter().filter(goes);
    for path in left_by_a_killed_writer.chain(going.filter_map(|held| held.whole_file)) {
        std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use jiff::Timestamp;
    use together::Session;
    use wf::hook::App;

    use super::{KEPT_FOR, MOST_LETTERS_AT_ONCE, Sender, WORD, WORDS, Word, Words, word_in};

    fn word(sender: &str, receiver: &str, at: i64, text: &str) -> Word {
        Word {
            from: Sender::Session {
                app: App::Codex.to_string(),
                session: sender.to_owned(),
                request: None,
            },
            to: Session::new(App::ClaudeCode, receiver),
            at: Timestamp::from_second(at).unwrap(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn what_no_time_is_left_for_or_is_too_much_at_once_waits_for_the_next_step() {
        let state = tempfile::tempdir().unwrap();
        let words = Words::in_state(state.path());
        let long = "a".repeat(MOST_LETTERS_AT_ONCE);
        for (at, text) in [(1, "first"), (2, &long), (3, "last")] {
            words.leave(&word("one", "two", at, text)).unwrap();
        }
        let two = Session::new(App::ClaudeCode, "two");
        let now = Timestamp::from_second(4).unwrap();
        let brings = |has_time: bool| words.bring(&two, now, || has_time).unwrap();
        assert!(brings(false).is_empty());
        for text in ["first", &long, "last"] {
            let brought = brings(true);
            assert_eq!(brought.len(), 1);
            assert!(brought[0].ends_with(&format!("> {text}")), "{brought:?}");
        }
        assert!(!words.has_any());
    }

    fn with_a_damaged_file_between_two_good_ones(state: &Path) -> (Words, PathBuf) {
        let words = Words::in_state(state);
        for (at, text) in [(1, "first"), (2, "damaged"), (3, "last")] {
            words.leave(&word("one", "two", at, text)).unwrap();
        }
        let damaged = words.files(WORD).unwrap().remove(1);
        std::fs::write(&damaged, r#""the zinnia parser""#).unwrap();
        (words, damaged)
    }

    #[test]
    fn a_damaged_file_is_named_and_what_it_holds_is_not_told() {
        let state = tempfile::tempdir().unwrap();
        let (_, damaged) = with_a_damaged_file_between_two_good_ones(state.path());
        let told = format!("{:?}", word_in(&damaged).unwrap_err());
        assert!(told.contains(&damaged.display().to_string()), "{told}");
        assert!(!told.contains("zinnia"), "{told}");
    }

    #[test]
    fn a_damaged_file_keeps_no_word_before_or_after_it_from_being_read() {
        let state = tempfile::tempdir().unwrap();
        let (words, damaged) = with_a_damaged_file_between_two_good_ones(state.path());
        let two = Session::new(App::ClaudeCode, "two");
        let now = Timestamp::from_second(4).unwrap();
        let brought = words.bring(&two, now, || true).unwrap();
        assert_eq!(brought.len(), 2, "{brought:?}");
        assert!(brought[0].ends_with("> first") && brought[1].ends_with("> last"));
        assert_eq!(words.files(WORD).unwrap(), [damaged]);
    }

    #[test]
    fn a_damaged_note_of_a_call_is_passed_over() {
        let state = tempfile::tempdir().unwrap();
        let words = Words::in_state(state.path());
        let one = Session::new(App::Codex, "one");
        std::fs::create_dir_all(&words.folder).unwrap();
        std::fs::write(words.telling_path(&one, "call"), "damaged").unwrap();
        assert!(words.telling().unwrap().is_empty());
    }

    #[test]
    fn a_damaged_file_keeps_no_word_before_or_after_it_from_being_dropped() {
        let state = tempfile::tempdir().unwrap();
        let (words, damaged) = with_a_damaged_file_between_two_good_ones(state.path());
        let after_a_week = Timestamp::from_second(4).unwrap() + KEPT_FOR;
        words.drop_the_unread(after_a_week).unwrap();
        assert_eq!(words.files(WORD).unwrap(), [damaged]);
    }

    #[test]
    fn what_waits_is_counted_for_both_sessions_and_goes_with_either() {
        let state = tempfile::tempdir().unwrap();
        let words = Words::in_state(state.path());
        for (sender, receiver) in [("one", "two"), ("two", "three"), ("four", "five")] {
            words.leave(&word(sender, receiver, 1, "text")).unwrap();
        }
        assert_eq!((WORDS.count)(state.path()).unwrap().len(), 3);
        let of_two = |held: &facts::Held| held.sessions.iter().any(|session| session == "two");
        (WORDS.remove)(state.path(), &of_two).unwrap();
        let left = (WORDS.count)(state.path()).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].sessions, ["five", "four"]);
    }
}
