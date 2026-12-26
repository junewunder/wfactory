use guides::{Change, Covering};
use wf::{Candidate, Cx, Stop, Workspace};

pub const OBSERVED: &str = "guides-the-review-is-told-of";

pub fn told_to_the_reviewer(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    candidate: &Candidate,
) -> Result<Option<String>, Stop> {
    let repo = cx.repo().clone();
    let commit = candidate.commit();
    cx.observe_unless_begun_without(workspace, OBSERVED, None, |tree| {
        let since = repo
            .own_changes_start(&tree.base, commit)
            .map_err(|error| error.to_string())?;
        let found =
            guides::for_commit(&tree.path, &since, commit).map_err(|error| format!("{error:#}"))?;
        Ok::<_, String>(in_one_line(&found.guides, &since, commit))
    })
}

fn in_one_line(guides: &[Covering], since: &str, commit: &str) -> Option<String> {
    if guides.is_empty() {
        return None;
    }
    let named: Vec<String> = guides.iter().map(named).collect();
    let was_there_before = guides
        .iter()
        .flat_map(|guide| guide.own_text_changed.values())
        .any(|change| *change != Change::Added);
    let as_it_was = if was_there_before {
        format!(
            " Where the change edited or removed one, hold it to the text from before, which git show {since}:PATH prints."
        )
    } else {
        String::new()
    };
    Some(format!(
        "These guides of the repository are about files that commit {commit} changed: {}. Read those that matter here and hold the change to them.{as_it_was} This covers no later commit.",
        named.join("; ")
    ))
}

fn named(guide: &Covering) -> String {
    let changed: Vec<String> = guide
        .own_text_changed
        .iter()
        .map(|(text, change)| {
            let change = change.in_words();
            if *text == guide.file {
                format!("{change} by this change")
            } else {
                format!("its text in `{text}` {change} by this change")
            }
        })
        .collect();
    if changed.is_empty() {
        format!("`{}`", guide.file)
    } else {
        format!("`{}` ({})", guide.file, changed.join(", "))
    }
}
