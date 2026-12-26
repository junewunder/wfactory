use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::asked::first_asked;
use crate::cause::Cause;
use crate::note::Session;

const MOST_LINES: usize = 6;
const MOST_FILES_NAMED: usize = 8;
const LETTERS_OF_A_REQUEST: usize = 100;
const WHAT_TO_DO: &str = "Files this session read or edited have changed since. Read them again before relying on what they said.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub file: PathBuf,
    pub cause: Cause,
    pub is_also_its_own: bool,
    pub is_gone: bool,
}

pub fn message(own: &Session, folder: &Path, changed: Vec<ChangedFile>) -> Option<String> {
    let request = |session: &Session| {
        let asked = first_asked(session).unwrap_or_else(|error| {
            tracing::warn!(name: "together.request_unread", error = format!("{error:#}"), "together.request_unread");
            None
        });
        asked.map(|text| text.chars().take(LETTERS_OF_A_REQUEST).collect::<String>())
    };
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    message_with(own, &folder, changed, &request)
}

fn message_with(
    own: &Session,
    folder: &Path,
    changed: Vec<ChangedFile>,
    request: &dyn Fn(&Session) -> Option<String>,
) -> Option<String> {
    let mut by_cause: BTreeMap<Cause, Vec<ChangedFile>> = BTreeMap::new();
    for file in changed {
        by_cause.entry(file.cause.clone()).or_default().push(file);
    }
    let mut groups: Vec<(Cause, Vec<ChangedFile>)> = by_cause.into_iter().collect();
    for (_, files) in &mut groups {
        files.sort_by(|one, other| {
            (!one.is_also_its_own, &one.file).cmp(&(!other.is_also_its_own, &other.file))
        });
    }
    groups.sort_by_key(|(_, files)| {
        let has_its_own = files.iter().any(|file| file.is_also_its_own);
        (!has_its_own, std::cmp::Reverse(files.len()))
    });
    let rest = if groups.len() > MOST_LINES {
        groups.split_off(MOST_LINES - 1)
    } else {
        Vec::new()
    };
    let mut lines: Vec<String> = groups
        .iter()
        .map(|(cause, files)| {
            let by = by_whom(cause, own, request);
            format!("{by}: {}.", listed(files, folder))
        })
        .collect();
    if !rest.is_empty() {
        let causes = rest.len();
        let mut files: Vec<ChangedFile> = rest.into_iter().flat_map(|(_, files)| files).collect();
        files.sort_by_key(|file| !file.is_also_its_own);
        lines.push(format!(
            "In {causes} other ways: {}.",
            listed(&files, folder)
        ));
    }
    let first = lines.first_mut()?;
    *first = format!("{WHAT_TO_DO} {first}");
    Some(lines.join("\n"))
}

fn by_whom(cause: &Cause, own: &Session, request: &dyn Fn(&Session) -> Option<String>) -> String {
    let named = |session: &Session| {
        let asked = request(session)
            .map(|asked| asked.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|asked| !asked.is_empty());
        match asked {
            Some(asked) => format!("session {}, first asked {asked:?}", session.id),
            None => format!("session {}", session.id),
        }
    };
    match cause {
        Cause::Session(session) => format!("By {}", named(session)),
        Cause::PerhapsSession(session) => format!("Perhaps by {}", named(session)),
        Cause::OneOf(all) => {
            let itself = all.contains(own).then(|| String::from("this session"));
            let others = all.iter().filter(|session| *session != own).map(named);
            let could: Vec<String> = itself.into_iter().chain(others).collect();
            format!(
                "By {}, whose commands ran at the same time",
                could.join(" or by ")
            )
        }
        Cause::Git(brings) => format!("By git {brings}"),
        Cause::NoSession => String::from("By no session, so perhaps by a person"),
        Cause::NoSessionOrACommandLeftRunning => String::from(
            "By no other session, so by a person or a command this session left running",
        ),
        Cause::NoSessionOrTheCommandJustRun => {
            String::from("By no other session, so by a person or the command this session just ran")
        }
        Cause::CannotBeTold => {
            String::from("By whom cannot be told, since git does not list these")
        }
    }
}

fn listed(files: &[ChangedFile], folder: &Path) -> String {
    let shown = &files[..files.len().min(MOST_FILES_NAMED)];
    let (its_own, others): (Vec<_>, Vec<_>) = shown.iter().partition(|file| file.is_also_its_own);
    let names = |files: &[&ChangedFile]| {
        let names: Vec<String> = files.iter().map(|file| name(file, folder)).collect();
        names.join(", ")
    };
    let mut parts = Vec::new();
    if !its_own.is_empty() {
        parts.push(format!("{} (changed by this session too)", names(&its_own)));
    }
    if !others.is_empty() {
        parts.push(names(&others));
    }
    let more = files.len() - shown.len();
    if more == 0 {
        return parts.join(", ");
    }
    format!(
        "{} files, among them {} and {more} more",
        files.len(),
        parts.join(", ")
    )
}

fn name(changed: &ChangedFile, folder: &Path) -> String {
    let path = changed
        .file
        .strip_prefix(folder)
        .unwrap_or(&changed.file)
        .to_string_lossy();
    let path = if path.chars().any(char::is_control) {
        format!("{path:?}")
    } else {
        path.into_owned()
    };
    if changed.is_gone {
        format!("{path} [deleted]")
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use wf::hook::App;

    use super::{ChangedFile, MOST_LINES, WHAT_TO_DO, message_with};
    use crate::cause::Cause;
    use crate::moves::Brings;
    use crate::note::Session;

    fn session(id: &str) -> Session {
        Session::new(App::ClaudeCode, id)
    }

    fn changed(file: &str, cause: Cause) -> ChangedFile {
        ChangedFile {
            file: PathBuf::from("/w").join(file),
            cause,
            is_also_its_own: file.starts_with("own"),
            is_gone: file.ends_with("gone"),
        }
    }

    fn said(changed: Vec<ChangedFile>) -> String {
        let request = |of: &Session| (of.id == "b").then(|| String::from("Fold\nthe \"paper\""));
        message_with(&session("a"), Path::new("/w"), changed, &request).unwrap()
    }

    #[test]
    fn many_files_of_one_cause_take_one_line_that_counts_them_with_its_own_first() {
        let mut files: Vec<ChangedFile> = (100..398)
            .map(|nth| changed(&format!("f{nth}"), Cause::Git(Brings::Pull)))
            .collect();
        files.push(changed("own/z", Cause::Git(Brings::Pull)));
        files.push(changed("own/gone", Cause::Git(Brings::Pull)));
        assert_eq!(
            said(files),
            format!(
                "{WHAT_TO_DO} By git pull: 300 files, among them own/gone [deleted], own/z (changed by this session too), f100, f101, f102, f103, f104, f105 and 292 more."
            )
        );
    }

    #[test]
    fn each_cause_has_a_line_and_those_with_files_of_the_session_come_first() {
        let told = said(vec![
            changed("a", Cause::Session(session("b"))),
            changed("b", Cause::Session(session("b"))),
            changed("own", Cause::OneOf(vec![session("a"), session("c")])),
            changed("/x/c\nd", Cause::NoSession),
        ]);
        assert_eq!(
            told.lines().collect::<Vec<_>>(),
            [
                &format!(
                    "{WHAT_TO_DO} By this session or by session c, whose commands ran at the same time: own (changed by this session too)."
                ),
                r#"By session b, first asked "Fold the \"paper\"": a, b."#,
                r#"By no session, so perhaps by a person: "/x/c\nd"."#,
            ]
        );
    }

    #[test]
    fn more_causes_than_lines_share_the_last_line_and_no_file_is_left_uncounted() {
        let by = |nth: usize| Cause::Session(session(&format!("s{nth}")));
        for causes in [MOST_LINES, MOST_LINES + 3] {
            let files = (0..causes).map(|nth| changed(&format!("f{nth}"), by(nth)));
            let told = said(files.collect());
            assert_eq!(told.lines().count(), MOST_LINES, "{told}");
            for nth in 0..causes {
                assert!(told.contains(&format!("f{nth}")), "{told}");
            }
        }
    }
}
