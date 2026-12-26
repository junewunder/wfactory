use std::collections::BTreeSet;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracker::UnitId;

use crate::git::{Git, ToolError};
use crate::pull_request::RED_AT_BASE_COMMENT;
use crate::remarks::{Remark, remarks};
use crate::repair_note::is_a_repair_note;
use crate::stack_lander::failed_on_the_branch;
use crate::{Cx, Error, Gh, Repo, Stop};

pub const REMARKS_STEP: &str = "pull_request_remarks";
pub const REMARKS_HEARD_STEP: &str = "pull_request_remarks_heard";
pub const REMARKS_HEARD_REFS: &str = "refs/wf/remarks-heard/";
pub const REMARKS_QUIET_FOR: SignedDuration = SignedDuration::from_mins(3);
pub const WFS_COMMENT_OPENS: &str = "<!-- wf ";
const WF_WROTE_THIS: &str = "<!-- wf wrote this -->";
const LISTENS: &str = "listens";
const HEARS: &str = "hears";
const MARK_CHARS: usize = 12;

pub(crate) fn written_by_wf(body: &str) -> String {
    format!("{}\n\n{WF_WROTE_THIS}", body.trim_end())
}

pub(crate) fn without_wfs_mark(comment: &str) -> &str {
    let comment = comment.trim_end();
    comment
        .strip_suffix(WF_WROTE_THIS)
        .filter(|before| before.ends_with('\n'))
        .map_or(comment, str::trim_end)
}

pub(crate) fn is_written_by_wf(comment: &str) -> bool {
    without_wfs_mark(comment) != comment.trim_end()
        || comment.starts_with(WFS_COMMENT_OPENS)
        || comment.starts_with(RED_AT_BASE_COMMENT)
        || is_a_repair_note(comment)
        || failed_on_the_branch(comment).is_some()
}

fn mark_of(remark: &Remark) -> String {
    let edited = remark.edited_at.map(|at| at.to_string());
    let version = format!("{} {}", remark.id, edited.unwrap_or_default());
    let mut mark = format!("{:x}", Sha256::digest(version.as_bytes()));
    mark.truncate(MARK_CHARS);
    mark
}

pub(crate) fn unheard(
    gh: &Gh,
    dir: &Path,
    number: u64,
    heard: &BTreeSet<String>,
) -> Result<Vec<Remark>, Error> {
    let mut unheard = remarks(gh, dir, number)?.heard;
    unheard.retain(|remark| {
        let is_resolved = remark
            .place
            .thread()
            .is_some_and(|thread| thread.is_resolved);
        !is_resolved
            && !remark.text.trim().is_empty()
            && !is_written_by_wf(&remark.text)
            && !heard.contains(&mark_of(remark))
    });
    unheard.sort_by_key(|remark| remark.at);
    Ok(unheard)
}

pub(crate) fn more_may_follow(unheard: &[Remark], now: Timestamp) -> bool {
    unheard
        .iter()
        .map(|remark| remark.edited_at.unwrap_or(remark.at))
        .max()
        .is_some_and(|last| now.duration_since(last) < REMARKS_QUIET_FOR)
}

pub(crate) fn heard_in_arg(arg: &str) -> Option<BTreeSet<String>> {
    let (_, asker) = arg.rsplit_once('/')?;
    let hears = asker.split('.').find_map(|part| part.strip_prefix(HEARS))?;
    Some(marks_in(hears.split('-')))
}

fn marks_in<'m>(marks: impl Iterator<Item = &'m str>) -> BTreeSet<String> {
    marks
        .filter(|mark| !mark.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ToldRemark {
    mark: String,
    pub(crate) link: String,
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line: Option<u64>,
    text: String,
}

impl From<Remark> for ToldRemark {
    fn from(remark: Remark) -> ToldRemark {
        let mark = mark_of(&remark);
        let thread = remark.place.thread();
        ToldRemark {
            mark,
            path: thread.and_then(|thread| thread.path_if_its_names_are_read.clone()),
            line: thread.and_then(|thread| thread.line),
            link: remark.url,
            by: remark.author.map(|author| author.login),
            text: remark.text,
        }
    }
}

impl ToldRemark {
    fn shown(&self) -> String {
        let by = self.by.as_deref().unwrap_or("someone");
        let at = match (&self.path, self.line) {
            (Some(path), Some(line)) => format!(" about {path}:{line}"),
            (Some(path), None) => format!(" about {path}"),
            (None, _) => String::new(),
        };
        format!(
            "### {by} says{at} ({})\n\n{}",
            self.link,
            self.text.trim_end()
        )
    }
}

pub(crate) fn remarks_shown(remarks: &[ToldRemark]) -> String {
    let shown: Vec<String> = remarks.iter().map(ToldRemark::shown).collect();
    shown.join("\n\n")
}

pub(crate) fn remarks_told(pull_request: &str, remarks: &[ToldRemark]) -> String {
    format!(
        "Remarks were made on this pull request ({pull_request}). Do what each asks. One that asks for no change needs none.\n\n{}",
        remarks_shown(remarks)
    )
}

pub(crate) struct Hearing {
    branch: String,
    pub(crate) heard: BTreeSet<String>,
    pub(crate) to_settle: Vec<ToldRemark>,
    tells_the_stack_lander: bool,
}

impl Hearing {
    pub(crate) fn in_arg(&self) -> String {
        let marks: String = self.heard.iter().map(|mark| format!("-{mark}")).collect();
        format!(".{HEARS}{marks}")
    }
}

#[derive(Serialize)]
struct RemarksInput<'a> {
    number: u64,
    head: &'a str,
}

#[derive(Serialize, Deserialize)]
struct HeardInput {
    branch: String,
    heard: BTreeSet<String>,
}

fn refs_of(branch: &str) -> String {
    format!("{REMARKS_HEARD_REFS}{branch}/")
}

fn say_heard(git: &Git, repo: &Repo, said: &HeardInput) -> Result<(), ToolError> {
    let tip = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
    let tip = git.run(&repo.root, &["rev-parse", "--verify", &tip])?;
    let refs = refs_of(&said.branch);
    let names = said.heard.iter().map(String::as_str).chain([LISTENS]);
    let refspecs: Vec<String> = names.map(|name| format!("+{tip}:{refs}{name}")).collect();
    let mut args = vec!["push", "-q", &repo.remote];
    args.extend(refspecs.iter().map(String::as_str));
    git.run(&repo.root, &args).map(|_| ())
}

fn refs_on_the_remote(git: &Git, repo: &Repo, under: &str) -> Result<Vec<String>, ToolError> {
    let pattern = format!("{under}*");
    let listed = git.run(&repo.root, &["ls-remote", &repo.remote, &pattern])?;
    Ok(listed
        .lines()
        .filter_map(|line| Some(line.split_once('\t')?.1))
        .filter(|name| name.starts_with(under))
        .map(str::to_owned)
        .collect())
}

pub(crate) fn refspecs_to_forget_remarks(
    git: &Git,
    repo: &Repo,
    branch: &str,
) -> Result<Vec<String>, ToolError> {
    if repo.fork.is_some() {
        return Ok(Vec::new());
    }
    let names = refs_on_the_remote(git, repo, &refs_of(branch))?;
    Ok(names.iter().map(|name| format!(":{name}")).collect())
}

pub(crate) fn forget_remarks_heard(git: &Git, repo: &Repo, branch: &str) -> Result<(), ToolError> {
    let refspecs = refspecs_to_forget_remarks(git, repo, branch)?;
    if refspecs.is_empty() {
        return Ok(());
    }
    let mut args = vec!["push", "-q", &repo.remote];
    args.extend(refspecs.iter().map(String::as_str));
    git.run(&repo.root, &args).map(|_| ())
}

pub(crate) fn forget_remarks_heard_or_warn(git: &Git, repo: &Repo, unit: UnitId, branch: &str) {
    if let Err(error) = forget_remarks_heard(git, repo, branch) {
        tracing::warn!(
            name: "pull_request.remarks_heard_refs_left",
            unit = unit.0,
            branch,
            error = %error,
            "pull_request.remarks_heard_refs_left"
        );
    }
}

pub(crate) struct HeardOnBranches(Vec<String>);

impl HeardOnBranches {
    pub(crate) fn read(git: &Git, repo: &Repo) -> Result<HeardOnBranches, ToolError> {
        refs_on_the_remote(git, repo, REMARKS_HEARD_REFS).map(HeardOnBranches)
    }

    pub(crate) fn if_it_listens(&self, branch: &str) -> Option<BTreeSet<String>> {
        let refs = refs_of(branch);
        let mut heard = marks_in(self.0.iter().filter_map(|name| name.strip_prefix(&refs)));
        heard.remove(LISTENS).then_some(heard)
    }
}

impl Cx<'_> {
    pub(crate) fn hears_remarks(
        &mut self,
        branch: &str,
        asked_to: bool,
        tells_the_stack_lander: bool,
    ) -> Result<Option<Hearing>, Stop> {
        let hears = match self.next_step_kind()? {
            Some(recorded) => recorded == REMARKS_HEARD_STEP,
            None => asked_to,
        };
        if !hears {
            return Ok(None);
        }
        let hearing = Hearing {
            branch: branch.to_owned(),
            heard: self.heard_in_earlier_attempts()?,
            to_settle: Vec::new(),
            tells_the_stack_lander,
        };
        self.says_heard(&hearing)?;
        Ok(Some(hearing))
    }

    pub(crate) fn reads_remarks(
        &mut self,
        number: u64,
        head: &str,
        hearing: &mut Hearing,
    ) -> Result<Vec<ToldRemark>, Stop> {
        let mut heard = hearing.heard.clone();
        heard.extend(hearing.to_settle.iter().map(|told| told.mark.clone()));
        let read: Vec<ToldRemark> =
            self.step(REMARKS_STEP, &RemarksInput { number, head }, |cx, _| {
                let unheard = unheard(&cx.settings.gh, &cx.repo.root, number, &heard)?;
                Ok(unheard.into_iter().map(ToldRemark::from).collect())
            })?;
        hearing.to_settle.extend(read.iter().cloned());
        Ok(read)
    }

    pub(crate) fn settles_remarks(&mut self, hearing: &mut Hearing) -> Result<(), Stop> {
        if hearing.to_settle.is_empty() {
            return Ok(());
        }
        let settled = hearing.to_settle.drain(..).map(|told| told.mark);
        hearing.heard.extend(settled);
        self.says_heard(hearing)
    }

    fn says_heard(&mut self, hearing: &Hearing) -> Result<(), Stop> {
        let input = HeardInput {
            branch: hearing.branch.clone(),
            heard: hearing.heard.clone(),
        };
        self.step(REMARKS_HEARD_STEP, &input, |cx, _| {
            if hearing.tells_the_stack_lander {
                say_heard(&cx.git(), cx.repo, &input).map_err(Error::from)?;
            }
            Ok(())
        })
    }

    fn heard_in_earlier_attempts(&self) -> Result<BTreeSet<String>, Error> {
        let inputs: Vec<(i64, String)> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, input FROM effect
                 WHERE unit = ?1 AND attempt < ?2 AND kind = ?3 AND result IS NOT NULL",
            )?
            .query_map(
                rusqlite::params![self.unit.id.0, self.attempt, REMARKS_HEARD_STEP],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        let mut heard = BTreeSet::new();
        for (effect, input) in inputs {
            let said: HeardInput = serde_json::from_str(&input).map_err(|_| Error::Corrupt {
                effect,
                column: "input",
                value: input.clone(),
            })?;
            heard.extend(said.heard);
        }
        Ok(heard)
    }

    pub(crate) fn hears_no_more_remarks(&self, hearing: &Hearing) {
        if hearing.tells_the_stack_lander {
            forget_remarks_heard_or_warn(&self.git(), self.repo, self.unit.id, &hearing.branch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{heard_in_arg, is_written_by_wf, without_wfs_mark, written_by_wf};
    use crate::pull_request::{RED_AT_BASE_COMMENT, parse_pr_arg, unit_of_pr_arg};
    use tracker::UnitId;

    #[test]
    fn a_comment_of_wfs_is_known_by_its_last_line_and_one_that_quotes_it_is_not() {
        let own = written_by_wf("The gate failed.\n");
        assert!(is_written_by_wf(&own) && is_written_by_wf(&format!("{own}\n")));
        assert_eq!(without_wfs_mark(&own), "The gate failed.");
        assert!(is_written_by_wf(&format!(
            "{RED_AT_BASE_COMMENT}\n\n- lint"
        )));
        assert!(is_written_by_wf("<!-- wf answer: fixed a b -->\nFixed."));
        let quoted: Vec<String> = own.lines().map(|line| format!("> {line}")).collect();
        let quoted = quoted.join("\n");
        for said in [
            format!("{quoted}\n\nWhy?"),
            format!("Why?\n\n{quoted}"),
            String::from("Rename this."),
        ] {
            assert!(!is_written_by_wf(&said), "{said}");
        }
    }

    #[test]
    fn a_probe_argument_carries_the_remarks_heard_beside_its_unit_and_head() {
        let arg = "12@abc/t7.a2.hears-0a1b-2c3d.again1";
        assert_eq!(parse_pr_arg(arg), Ok((12, "abc")));
        assert_eq!(unit_of_pr_arg(arg), Some(UnitId(7)));
        let heard = heard_in_arg(arg).unwrap();
        assert_eq!(Vec::from_iter(heard), ["0a1b", "2c3d"]);
        assert_eq!(heard_in_arg("12@abc/t7.a2.hears"), Some([].into()));
        assert_eq!(heard_in_arg("12@abc/t7.a2.again1"), None);
        assert_eq!(heard_in_arg("12@abc"), None);
    }
}
