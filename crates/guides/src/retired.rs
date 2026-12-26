mod gone;

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::json;
use wf::Hand;
use wf::first_look::WorkTree;

use self::gone::{Compared, OnTheDefaultBranch};
use crate::checkout::{FOLDER, files_in, is_a_guides_file, tree_around};
use crate::correction::{is_seen_by_git, make_the_folder};
use crate::quotes::on_one_line;
use crate::used::since::{Log, Uses};

const FILE: &str = "retired.toml";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entries {
    #[serde(default)]
    retired: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    on: Date,
    because: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced_by: Option<String>,
    given_to_sessions: Sessions,
    last_given: LastGiven,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_began: Option<Date>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Sessions {
    Counted(usize),
    NotCounted(NotCounted),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum NotCounted {
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum LastGiven {
    On(Date),
    OnNoDay(NoDay),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum NoDay {
    Never,
    Unknown,
}

#[derive(Debug, Default)]
pub struct RetiredHere {
    pub faults: Vec<String>,
    pub not_compared: Option<String>,
}

pub fn file() -> PathBuf {
    Path::new(FOLDER).join(FILE)
}

pub fn day_of(at: Timestamp) -> Date {
    TimeZone::UTC.to_datetime(at).date()
}

pub fn judge(tree: &WorkTree, files: &[PathBuf], repo: &lane::Repo) -> anyhow::Result<RetiredHere> {
    let mut judged = RetiredHere::default();
    let entries = match Entries::read(tree) {
        Ok(entries) => entries,
        Err(error) => {
            judged.faults.push(format!("{error:#}"));
            return Ok(judged);
        }
    };
    judged.faults.extend(entries.faults());
    for file in files.iter().filter(|file| is_a_guides_file(file)) {
        if let Some(entry) = entries.of(&name_of(file)) {
            judged.faults.push(entry.refuses(file));
        }
    }
    match OnTheDefaultBranch::seen_from(tree, repo)? {
        Compared::NothingIsCommitted => {}
        Compared::CannotTell(why) => judged.not_compared = Some(why),
        Compared::With(there) => {
            for file in there.gone_from(files)? {
                let name = name_of(&file);
                if entries.of(&name).is_none() {
                    judged.faults.push(format!(
                        "{}: it is on {} and gone here, with no entry in {}: run guides retire {name} --because TEXT, and add --replaced-by TEXT where something took over, or put the file back. Renamed, it passes while its text is unchanged",
                        file.display(),
                        repo.branch,
                        self::file().display()
                    ));
                }
            }
        }
    }
    Ok(judged)
}

pub fn retire(
    name: &str,
    because: &str,
    replaced_by: Option<&str>,
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let because = on_one_line(because);
    if because.is_empty() {
        bail!("--because is empty: say why nobody needs the guide any more");
    }
    let replaced_by = replaced_by.map(on_one_line);
    if replaced_by.as_deref() == Some("") {
        bail!("--replaced-by is empty: name what took over, or leave it out");
    }
    let tree = tree_around(hand.root()?)?;
    let entries = Entries::read(&tree)?;
    let guide = the_file_of(name, &tree, &hand.default_branch()?)?;
    if let Some(entry) = entries.of(name) {
        bail!("{}", entry.refuses(&guide));
    }
    let log = Log::of_sessions(hand)?;
    let uses = log.as_ref().map(|log| log.uses_of(name)).transpose()?;
    let entry = Entry {
        name: name.to_owned(),
        on: day_of(hand.now()),
        because,
        replaced_by,
        given_to_sessions: uses
            .as_ref()
            .map_or(Sessions::NotCounted(NotCounted::Unknown), |uses| {
                Sessions::Counted(uses.sessions)
            }),
        last_given: match uses {
            None => LastGiven::OnNoDay(NoDay::Unknown),
            Some(Uses { last: None, .. }) => LastGiven::OnNoDay(NoDay::Never),
            Some(Uses { last: Some(at), .. }) => LastGiven::On(day_of(at)),
        },
        log_began: log.map(|log| day_of(log.began)),
    };
    let before = add(&tree, &entry)?;
    let path = tree.folder().join(&guide);
    if let Err(error) = std::fs::remove_file(&path)
        && error.kind() != ErrorKind::NotFound
    {
        put_back(&tree, before.as_deref())?;
        return Err(error).with_context(|| format!("cannot delete {}", path.display()));
    }
    hand.show(
        &format!(
            "Took {} away and added why to {}, both uncommitted: commit them together.\n{}",
            guide.display(),
            file().display(),
            entry.use_in_words()
        ),
        &json!({ "file": guide, "entry": entry }),
    )
}

fn name_of(file: &Path) -> String {
    file.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn the_file_of(name: &str, tree: &WorkTree, repo: &lane::Repo) -> anyhow::Result<PathBuf> {
    let files = files_in(tree)?;
    let here: Vec<&PathBuf> = files.iter().filter(|file| is_a_guides_file(file)).collect();
    let called: Vec<&PathBuf> = here
        .iter()
        .copied()
        .filter(|file| name_of(file) == name)
        .collect();
    match called.as_slice() {
        [file] => return Ok((*file).clone()),
        [] => {}
        [one, other, ..] => bail!(
            "{} and {} have the same name: rename one first",
            one.display(),
            other.display()
        ),
    }
    if let Compared::With(there) = OnTheDefaultBranch::seen_from(tree, repo)?
        && let Some(gone) = there
            .gone_from(&files)?
            .into_iter()
            .find(|file| name_of(file) == name)
    {
        return Ok(gone);
    }
    let names: Vec<String> = here.iter().map(|file| name_of(file)).collect();
    bail!(
        "this checkout has no guide {name:?}, and none of that name is gone: it has {}",
        if names.is_empty() {
            String::from("none")
        } else {
            names.join(", ")
        }
    )
}

fn add(tree: &WorkTree, entry: &Entry) -> anyhow::Result<Option<String>> {
    make_the_folder(tree.folder())?;
    let before = text_in(tree)?;
    let added = toml::to_string(&Entries {
        retired: vec![entry.clone()],
    })?;
    let text = match before.as_deref().map(str::trim_end) {
        None | Some("") => added,
        Some(before) => format!("{before}\n\n{added}"),
    };
    let path = tree.folder().join(file());
    let added = std::fs::write(&path, text)
        .with_context(|| format!("cannot write {}", path.display()))
        .and_then(|()| is_seen_by_git(tree.folder(), &file()));
    if let Err(error) = added {
        put_back(tree, before.as_deref())?;
        return Err(error);
    }
    Ok(before)
}

fn put_back(tree: &WorkTree, before: Option<&str>) -> anyhow::Result<()> {
    let path = tree.folder().join(file());
    match before {
        Some(text) => std::fs::write(&path, text),
        None => std::fs::remove_file(&path),
    }
    .with_context(|| format!("cannot put {} back as it was", path.display()))
}

fn text_in(tree: &WorkTree) -> anyhow::Result<Option<String>> {
    match std::fs::read_to_string(tree.folder().join(file())) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        read => read
            .map(Some)
            .with_context(|| format!("cannot read {}", file().display())),
    }
}

impl Entries {
    fn read(tree: &WorkTree) -> anyhow::Result<Entries> {
        let text = text_in(tree)?.unwrap_or_default();
        toml::from_str(&text).map_err(|error| {
            anyhow::anyhow!(
                "{}: it cannot be read: {}. guides retire writes its entries: put it back as that left it",
                file().display(),
                error.message()
            )
        })
    }

    fn of(&self, name: &str) -> Option<&Entry> {
        self.retired.iter().find(|entry| entry.name == name)
    }

    fn faults(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        let mut faults = Vec::new();
        for Entry { name, because, .. } in &self.retired {
            if because.trim().is_empty() {
                faults.push(format!(
                    "{}: its entry for {name} gives no reason: say in because why nobody needs the guide",
                    file().display()
                ));
            }
            if !names.insert(name) {
                faults.push(format!(
                    "{}: it has {name} twice: keep one entry",
                    file().display()
                ));
            }
        }
        faults
    }
}

impl Entry {
    fn refuses(&self, guide: &Path) -> String {
        let replaced_by = self
            .replaced_by
            .as_ref()
            .map_or_else(String::new, |by| format!(" (replaced by: {by})"));
        format!(
            "{}: a guide called {} was retired on {}: {}{replaced_by}. Delete the file, give a guide about something else another name, or, if this one is needed again, take its entry out of {}",
            guide.display(),
            self.name,
            self.on,
            self.because.trim().trim_end_matches('.'),
            file().display()
        )
    }

    fn use_in_words(&self) -> String {
        let since = self.log_began.map_or_else(String::new, |day| {
            format!(" since the log here began on {day}")
        });
        match (self.given_to_sessions, self.last_given) {
            (Sessions::NotCounted(NotCounted::Unknown), _) => {
                String::from("No log here tells of any session, so how many got it is unknown.")
            }
            (Sessions::Counted(sessions), LastGiven::On(day)) => {
                let sessions = match sessions {
                    1 => String::from("1 session"),
                    sessions => format!("{sessions} sessions"),
                };
                format!("It was given to {sessions}{since}, last on {day}.")
            }
            (Sessions::Counted(_), LastGiven::OnNoDay(_)) => {
                format!("It was given to no session{since}.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_reads_back_as_written_with_its_counts_or_without_them() {
        let day = Date::constant(2026, 12, 25);
        let counted = Entry {
            name: String::from("greet"),
            on: day,
            because: String::from("The \"lint\" greets."),
            replaced_by: Some(String::from("the lint greeting")),
            given_to_sessions: Sessions::Counted(2),
            last_given: LastGiven::On(day),
            log_began: Some(day),
        };
        let unknown = Entry {
            replaced_by: None,
            given_to_sessions: Sessions::NotCounted(NotCounted::Unknown),
            last_given: LastGiven::OnNoDay(NoDay::Unknown),
            log_began: None,
            ..counted.clone()
        };
        for entry in [counted, unknown] {
            let text = toml::to_string(&Entries {
                retired: vec![entry.clone()],
            })
            .unwrap();
            let read: Entries = toml::from_str(&text).unwrap();
            assert_eq!(read.retired, [entry], "{text}");
        }
    }
}
