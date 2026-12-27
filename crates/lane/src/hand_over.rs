use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::being_checked::stack_lander_runs;
use crate::fence::Site;
use crate::git::Git;
use crate::latest_checks::latest_of;
use crate::pull_request::{Author, MERGED_WITHOUT_COMMIT, PrSaid, Standing, Viewed, said_of_open};
use crate::work_start::began_in_a_session;
use crate::{DEFAULT_GIT_LIMIT, Error, Gh, Merges, Repo};

pub const HANDED_OVER_STATUS: &str = "wf/handed-over";
pub(crate) const HAND_OVER_LABEL: &str = "wf-handed-over";
const ASKED_FIELDS: &str = "number,url,state,mergeCommit,headRefName,headRefOid,statusCheckRollup,reviews,isDraft,isCrossRepository,baseRefName,author";
const MAY_WRITE: [&str; 2] = ["admin", "write"];
const NO_SUCH_ACCOUNT: &str = "HTTP 404";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StackLanderSeen {
    Runs,
    Nowhere,
    CannotTell { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandedOver {
    pub pull_request: u64,
    pub url: String,
    pub head: String,
    pub onto: String,
    pub stack_lander: StackLanderSeen,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Asked {
    is_draft: bool,
    is_cross_repository: bool,
    base_ref_name: String,
    author: Option<Author>,
    #[serde(flatten)]
    pub(crate) viewed: Viewed,
}

pub(crate) fn is_handed_over(viewed: &Viewed) -> bool {
    !viewed.url.is_empty()
        && viewed.status_check_rollup.iter().any(|check| {
            check.context.as_deref() == Some(HANDED_OVER_STATUS)
                && check.target_url.as_deref() == Some(&viewed.url)
                && check.standing() == Standing::Passed
        })
}

pub fn hand_over(
    gh: &Gh,
    repo: &Repo,
    number: u64,
    now: Timestamp,
) -> Result<Result<HandedOver, String>, Error> {
    let asked = view(gh, repo, number)?;
    if let Some(why) = refusal(gh, repo, &asked)? {
        tracing::info!(name: "pull_request.not_handed_over", pull_request = number, why, "pull_request.not_handed_over");
        return Ok(Err(format!("#{number} was not handed over: {why}")));
    }
    if !asked
        .viewed
        .head_ref_name
        .starts_with(tracker::BRANCH_PREFIX)
    {
        label_for_the_lander(gh, repo, number)?;
    }
    let Viewed {
        url, head_ref_oid, ..
    } = asked.viewed;
    gh.run(
        &repo.root,
        &[
            "api",
            &format!("repos/{{owner}}/{{repo}}/statuses/{head_ref_oid}"),
            "--silent",
            "-f",
            "state=success",
            "-f",
            &format!("context={HANDED_OVER_STATUS}"),
            "-f",
            "description=Waits for the stack lander",
            "-f",
            &format!("target_url={url}"),
        ],
    )?;
    let stack_lander = match stack_lander_runs(repo, now) {
        Ok(true) => StackLanderSeen::Runs,
        Ok(false) => StackLanderSeen::Nowhere,
        Err(why) => StackLanderSeen::CannotTell {
            why: why.to_string(),
        },
    };
    tracing::info!(name: "pull_request.handed_over", pull_request = number, head = head_ref_oid, stack_lander = ?stack_lander, "pull_request.handed_over");
    Ok(Ok(HandedOver {
        pull_request: number,
        url,
        head: head_ref_oid,
        onto: repo.branch.clone(),
        stack_lander,
    }))
}

fn label_for_the_lander(gh: &Gh, repo: &Repo, number: u64) -> Result<(), Error> {
    let labels = "repos/{owner}/{repo}/labels";
    match gh.run(
        &repo.root,
        &["api", &format!("{labels}/{HAND_OVER_LABEL}"), "--silent"],
    ) {
        Ok(_) => {}
        Err(error) if error.to_string().contains("HTTP 404") => {
            gh.run(
                &repo.root,
                &[
                    "api",
                    labels,
                    "--silent",
                    "-f",
                    &format!("name={HAND_OVER_LABEL}"),
                ],
            )?;
        }
        Err(error) => return Err(error.into()),
    }
    let on = format!("repos/{{owner}}/{{repo}}/issues/{number}/labels");
    gh.run(
        &repo.root,
        &[
            "api",
            &on,
            "--silent",
            "-f",
            &format!("labels[]={HAND_OVER_LABEL}"),
        ],
    )?;
    Ok(())
}

pub(crate) fn view(gh: &Gh, repo: &Repo, number: u64) -> Result<Asked, Error> {
    let asking = gh.asking_about("pr", [number]);
    let number = number.to_string();
    let shown = gh.run(&repo.root, &["pr", "view", &number, "--json", ASKED_FIELDS])?;
    let mut asked: Asked = serde_json::from_str(&shown).map_err(|error| Error::GhAnswer {
        asked: format!("pr view {number}"),
        answer: gh.answer_in_an_error(&shown),
        why: error.to_string(),
    })?;
    let reviews = &mut asked.viewed.reviews;
    let ids: Vec<&str> = reviews.iter().map(|review| review.id.as_str()).collect();
    let trusted = asking.trusted(&repo.root, &ids)?;
    reviews.retain(|review| trusted.comment(&review.id));
    Ok(asked)
}

pub(crate) fn is_a_units(gh: &Gh, repo: &Repo, branch: &str) -> Result<bool, Error> {
    if !branch.starts_with(tracker::BRANCH_PREFIX) {
        return Ok(false);
    }
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let now = gh.clock.now();
    let site = Site { git, gh, repo, now };
    Ok(match site.remote_tip_fetched(branch)? {
        Some(tip) => !began_in_a_session(&git, repo, &tip)?,
        None => true,
    })
}

fn refusal(gh: &Gh, repo: &Repo, asked: &Asked) -> Result<Option<String>, Error> {
    let viewed = &asked.viewed;
    let branch = &viewed.head_ref_name;
    let onto = &repo.branch;
    if viewed.state.eq_ignore_ascii_case("MERGED") {
        return Ok(Some(match &viewed.merge_commit {
            Some(merged) => format!("it landed already, as {}", merged.oid),
            None => String::from(MERGED_WITHOUT_COMMIT),
        }));
    }
    if !viewed.state.eq_ignore_ascii_case("OPEN") {
        return Ok(Some(String::from("it is closed. Reopen it first")));
    }
    if asked.base_ref_name != *onto {
        return Ok(Some(format!(
            "it merges into {}, and this factory's stack lander lands on {onto} only",
            asked.base_ref_name
        )));
    }
    if asked.is_cross_repository {
        return Ok(Some(String::from(
            "its branch is in a fork, whose code no stack lander runs. Push the commits to a branch of this repository and open a pull request from there",
        )));
    }
    if asked.is_draft {
        return Ok(Some(String::from(
            "it is a draft. Mark it ready for review first",
        )));
    }
    if is_a_units(gh, repo, branch)? {
        return Ok(Some(format!(
            "its branch {branch} is a unit's, and that unit hands it over once its own checks passed. To land other work, open a pull request from a branch that does not start with {}",
            tracker::BRANCH_PREFIX
        )));
    }
    let author = asked.author.as_ref().map(|author| author.login.as_str());
    if !may_write(gh, repo, author)? {
        return Ok(Some(format!(
            "{} opened it, an account that may not write to this repository",
            author.unwrap_or("nobody GitHub names")
        )));
    }
    let failed: Vec<String> = latest_of(&viewed.status_check_rollup)
        .into_iter()
        .filter(|check| check.standing() == Standing::Failed)
        .map(|check| check.named())
        .collect();
    if !failed.is_empty() {
        return Ok(Some(format!(
            "on its head {} these checks failed: {}. Push a commit that mends it first",
            viewed.head_ref_oid,
            failed.join(", ")
        )));
    }
    if let Some(PrSaid::ChangesRequested { reviews }) =
        said_of_open(viewed, &viewed.head_ref_oid, Merges::StackLander)
    {
        return Ok(Some(format!(
            "a review of its head asks for changes: {}",
            reviews.join("\n")
        )));
    }
    Ok(None)
}

fn may_write(gh: &Gh, repo: &Repo, author: Option<&str>) -> Result<bool, Error> {
    let is_a_users = |login: &&str| {
        !login.is_empty()
            && login
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    };
    let Some(login) = author.filter(is_a_users) else {
        return Ok(false);
    };
    let asks = format!("repos/{{owner}}/{{repo}}/collaborators/{login}/permission");
    match gh.run(&repo.root, &["api", &asks, "--jq", ".permission"]) {
        Ok(permission) => Ok(MAY_WRITE.contains(&permission.trim())),
        Err(refused) if refused.to_string().contains(NO_SUCH_ACCOUNT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
