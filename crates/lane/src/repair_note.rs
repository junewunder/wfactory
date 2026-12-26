use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tracker::{Acting, RepairNoted, log_repair_noted};

use crate::hand_over::{is_a_units, view};
use crate::pull_request::{PrSaid, Viewed, comment_of_link, may_be_read_later, said_of_open};
use crate::remarks_heard::without_wfs_mark;
use crate::stack_lander::{comment_on, fail_on_head, failed_on_the_branch};
use crate::{Cx, Error, Gh, Merges, Repo, Stop};

pub const REPAIR_NOTES_STEP: &str = "pull_request_repair_notes";
const TO_THE_REPAIR: &str =
    "To the session that repairs this pull request, from whoever oversees its run";
const ABOUT: &str = ", about ";
const SENDS_BACK: &str = ", who sends back ";
const SAYS_WHO_SENT_IT_BACK: &str = "Whoever oversees the run sent this back";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairDue {
    Already,
    SentBackNow,
    OnceItIsSentBack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotedForRepair {
    pub pull_request: u64,
    pub url: String,
    pub head: String,
    pub comment: String,
    pub repair: RepairDue,
    pub sent_back_before: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RepairNote {
    link: String,
    text: String,
}

#[derive(Serialize)]
struct NotesInput<'a> {
    number: u64,
    head: &'a str,
}

#[derive(Deserialize)]
struct Comment {
    id: String,
    text: String,
    link: String,
}

struct Read<'c> {
    sends_back: Option<&'c str>,
    text: &'c str,
}

fn read(comment: &str) -> Option<Read<'_>> {
    let (first, text) = comment
        .strip_prefix(TO_THE_REPAIR)?
        .split_once(":\n\n")
        .filter(|(first, _)| !first.contains('\n'))?;
    Some(Read {
        sends_back: first.strip_prefix(SENDS_BACK),
        text: text.trim_end(),
    })
}

pub(crate) fn is_a_repair_note(comment: &str) -> bool {
    read(comment).is_some()
}

fn comments(gh: &Gh, dir: &Path, number: u64) -> Result<Vec<Comment>, Error> {
    let path = format!("repos/{{owner}}/{{repo}}/issues/{number}/comments");
    let filter = ".[] | {id: .node_id, text: .body, link: .html_url}";
    let shown = gh.run(dir, &["api", &path, "--paginate", "--jq", filter])?;
    let mut comments: Vec<Comment> = serde_json::Deserializer::from_str(&shown)
        .into_iter()
        .collect::<Result<_, _>>()?;
    for comment in &mut comments {
        comment.text = without_wfs_mark(&comment.text).to_owned();
    }
    comments.retain(|comment| {
        is_a_repair_note(&comment.text) || failed_on_the_branch(&comment.text).is_some()
    });
    let ids: Vec<&str> = comments.iter().map(|comment| comment.id.as_str()).collect();
    let trusted = gh.asking_about("pr", [number]).trusted(dir, &ids)?;
    comments.retain(|comment| trusted.text(&comment.id));
    Ok(comments)
}

fn heads_sent_back(comments: &[Comment]) -> BTreeSet<&str> {
    comments
        .iter()
        .filter_map(|comment| {
            failed_on_the_branch(&comment.text)
                .or_else(|| read(&comment.text).and_then(|note| note.sends_back))
        })
        .collect()
}

pub fn check_repair_note(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err(String::from(
            "the note is empty. Say what the repair is to do",
        ));
    }
    Ok(())
}

fn refusal(gh: &Gh, repo: &Repo, viewed: &Viewed, text: &str) -> Result<Option<String>, Error> {
    let branch = &viewed.head_ref_name;
    if let Err(empty) = check_repair_note(text) {
        return Ok(Some(empty));
    }
    if !viewed.state.eq_ignore_ascii_case("OPEN") {
        return Ok(Some(format!(
            "it is {}, so no lane repairs it",
            viewed.state.to_ascii_lowercase()
        )));
    }
    Ok((!is_a_units(gh, repo, branch)?).then(|| {
        format!(
            "its branch {branch} is no unit's, so no lane repairs it. Comment on it for whoever opened it"
        )
    }))
}

pub fn note_for_repair(
    gh: &Gh,
    repo: &Repo,
    number: u64,
    text: &str,
    send_back: bool,
    acting: &Acting,
) -> Result<Result<NotedForRepair, String>, Error> {
    let viewed = view(gh, repo, number)?.viewed;
    if let Some(why) = refusal(gh, repo, &viewed, text)? {
        return Ok(Err(format!("#{number} got no note: {why}")));
    }
    let head = &viewed.head_ref_oid;
    let already = matches!(
        said_of_open(&viewed, head, Merges::StackLander),
        Some(
            PrSaid::ChecksFailed { .. }
                | PrSaid::ChangesRequested { .. }
                | PrSaid::Conflicts { .. }
        )
    );
    let repair = match (already, send_back) {
        (true, _) => RepairDue::Already,
        (false, true) => RepairDue::SentBackNow,
        (false, false) => RepairDue::OnceItIsSentBack,
    };
    let dir = &repo.root;
    let earlier = comments(gh, dir, number)?;
    let sent_back_before = heads_sent_back(&earlier)
        .into_iter()
        .filter(|sent_back| sent_back != head)
        .count();
    let text = match std::env::home_dir().filter(|home| home.parent().is_some()) {
        Some(home) => text.replace(&*home.to_string_lossy(), "~"),
        None => text.to_owned(),
    };
    let how = match repair {
        RepairDue::SentBackNow => SENDS_BACK,
        RepairDue::Already | RepairDue::OnceItIsSentBack => ABOUT,
    };
    let body = format!("{TO_THE_REPAIR}{how}{head}:\n\n{}", text.trim());
    let comment = comment_on(gh, dir, number, &body)?;
    if repair == RepairDue::SentBackNow {
        fail_on_head(gh, dir, head, SAYS_WHO_SENT_IT_BACK, &comment)?;
    }
    log_repair_noted(
        acting,
        &RepairNoted {
            pull_request: number,
            head: head.clone(),
            comment: comment.clone(),
            text: text.trim().to_owned(),
            sent_back: repair == RepairDue::SentBackNow,
        },
    );
    Ok(Ok(NotedForRepair {
        pull_request: number,
        head: head.clone(),
        url: viewed.url,
        comment,
        repair,
        sent_back_before,
    }))
}

pub(crate) fn shown_to_the_repair(notes: &[RepairNote]) -> String {
    notes
        .iter()
        .map(|note| {
            format!(
                "### Whoever oversees the run says ({})\n\n{}",
                note.link, note.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl Cx<'_> {
    pub(crate) fn repair_notes(
        &mut self,
        number: u64,
        head: &str,
    ) -> Result<Vec<RepairNote>, Stop> {
        let went_on_without = self
            .next_step_kind()?
            .is_some_and(|kind| kind != REPAIR_NOTES_STEP);
        if went_on_without {
            return Ok(Vec::new());
        }
        let given = self.repair_notes_given()?;
        self.step(REPAIR_NOTES_STEP, &NotesInput { number, head }, |cx, _| {
            let read = comments(&cx.settings.gh, &cx.repo.root, number);
            let comments = match read {
                Ok(comments) => comments,
                Err(error) if may_be_read_later(&error) => return Err(error.into()),
                Err(error) => {
                    tracing::warn!(
                        name: "pull_request.repair_notes_unread",
                        unit = cx.unit.id.0,
                        attempt = cx.attempt,
                        number,
                        error = %error,
                        "pull_request.repair_notes_unread"
                    );
                    Vec::new()
                }
            };
            Ok(comments
                .into_iter()
                .filter(|comment| comment_of_link(&comment.link).is_some())
                .filter(|comment| !given.contains(&comment.link))
                .filter_map(|comment| {
                    let text = read_text(&comment)?;
                    Some(RepairNote {
                        link: comment.link,
                        text,
                    })
                })
                .collect())
        })
    }

    fn repair_notes_given(&self) -> Result<BTreeSet<String>, Error> {
        let results: Vec<(i64, String)> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, result FROM effect
                 WHERE unit = ?1 AND kind = ?2 AND result IS NOT NULL",
            )?
            .query_map(
                rusqlite::params![self.unit.id.0, REPAIR_NOTES_STEP],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        let mut links = BTreeSet::new();
        for (effect, result) in results {
            let notes: Vec<RepairNote> =
                serde_json::from_str(&result).map_err(|_| Error::Corrupt {
                    effect,
                    column: "result",
                    value: result.clone(),
                })?;
            links.extend(notes.into_iter().map(|note| note.link));
        }
        Ok(links)
    }
}

fn read_text(comment: &Comment) -> Option<String> {
    read(&comment.text).map(|note| note.text.to_owned())
}
