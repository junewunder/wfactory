use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use crate::words::Account;
use crate::{AccountRole, Error, FRESH_ISSUES_ENV, Gh, Issues, Roles, TakeFailed, WordsFrom};

pub const WAITS_FOR_AN_APPROVER: &str = "an account that may approve work to apply ";
pub const EDITED_AFTER_APPROVAL: &str =
    "edited after it was approved: read it again, then remove and re-apply the label";
const PAGES_LIMIT: usize = 10;
const LABELING_FIELDS: &str = "pageInfo{hasPreviousPage startCursor} nodes{... on LabeledEvent{createdAt actor{login __typename} label{name}}}";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LabelsFrom {
    #[default]
    Anyone,
    WhoMayApprove,
    WhoMayApproveAnd(&'static [&'static str]),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Labelings {
    page_info: PageInfo,
    nodes: Vec<Option<Labeling>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_previous_page: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    start_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Labeling {
    #[serde(rename = "createdAt")]
    at: Timestamp,
    #[serde(deserialize_with = "Option::deserialize")]
    actor: Option<Account>,
    label: Label,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
pub(crate) struct Edits {
    #[serde(rename = "lastEditedAt")]
    body: Option<Timestamp>,
    editor: Option<serde::de::IgnoredAny>,
    renames: Option<Renames>,
}

#[derive(Deserialize)]
struct Renames {
    nodes: Vec<Rename>,
}

#[derive(Deserialize)]
struct Rename {
    #[serde(rename = "createdAt")]
    at: Timestamp,
}

impl Edits {
    fn hold_after(&self, at: Timestamp) -> Option<&'static str> {
        if self.body.is_some_and(|edited| edited >= at)
            || self
                .renames
                .as_ref()
                .is_some_and(|titles| titles.nodes.iter().any(|title| title.at >= at))
        {
            Some(EDITED_AFTER_APPROVAL)
        } else if self.renames.is_none() || (self.editor.is_some() && self.body.is_none()) {
            Some(
                "GitHub did not give the edit history needed to verify the approval: try again when it is available",
            )
        } else {
            None
        }
    }
}

enum Latest {
    Applied(Labeling),
    Unknown(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Approval {
    By(String),
    Held(String),
}

pub(crate) fn missing_label(label: &str) -> String {
    format!("an account that may approve work must read the issue and apply {label}")
}

pub(crate) struct Approvers<'a> {
    issues: &'a Issues,
    label: &'a str,
    fresh: bool,
    roles: Roles<'a>,
    known: BTreeMap<String, AccountRole>,
}

impl Gh {
    pub(crate) fn checks_approval_for_text(&self) -> bool {
        self.labels_from != LabelsFrom::Anyone && self.words_from != WordsFrom::Everyone
    }

    pub(crate) fn labelings_query(&self) -> String {
        let renames = if self.checks_approval_for_text() {
            "renames:timelineItems(itemTypes:[RENAMED_TITLE_EVENT],last:1){nodes{... on RenamedTitleEvent{createdAt}}}"
        } else {
            ""
        };
        format!(
            "labelings:timelineItems(itemTypes:[LABELED_EVENT],last:20){{{LABELING_FIELDS}}} {renames} "
        )
    }
}

impl<'a> Approvers<'a> {
    pub(crate) fn of(issues: &'a Issues, label: &'a str, fresh: bool) -> Approvers<'a> {
        let apps: &[&str] = match issues.gh.labels_from {
            LabelsFrom::Anyone | LabelsFrom::WhoMayApprove => &[],
            LabelsFrom::WhoMayApproveAnd(apps) => apps,
        };
        Approvers {
            issues,
            label,
            fresh,
            roles: Roles::new(&issues.gh, &issues.dir, issues.repo()).with_apps_that_approve(apps),
            known: BTreeMap::new(),
        }
    }

    pub(crate) fn checks_who_applied(&self) -> bool {
        self.issues.gh.labels_from != LabelsFrom::Anyone
    }

    pub(crate) fn approval(
        &mut self,
        issue: u64,
        latest: Option<Labelings>,
        edits: Option<&Edits>,
    ) -> Result<Approval, TakeFailed> {
        let approval = if self.checks_who_applied() {
            self.judged(issue, latest, edits)
        } else {
            self.applied_by(issue, latest)
                .map(|login| Approval::By(login.unwrap_or_default()))
        };
        let why = match approval.map_err(TakeFailed::from) {
            Ok(approval) => return Ok(approval),
            Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)) if !self.fresh => {
                crate::unread::some_left_unread();
                tracing::warn!(name: "issue.label_unverified", issue, why, "issue.label_unverified");
                unknown(&why)
            }
            Err(error) => return Err(error),
        };
        Ok(self.held(why))
    }

    fn held(&self, why: String) -> Approval {
        Approval::Held(format!("{WAITS_FOR_AN_APPROVER}{}: {why}", self.label))
    }

    pub(crate) fn applied_by(
        &self,
        issue: u64,
        latest: Option<Labelings>,
    ) -> Result<Option<String>, Error> {
        Ok(match self.latest(issue, latest)? {
            Latest::Applied(applied) => applied.actor.map(Account::login_to_ask_about),
            Latest::Unknown(_) => None,
        })
    }

    pub(crate) fn judged(
        &mut self,
        issue: u64,
        latest: Option<Labelings>,
        edits: Option<&Edits>,
    ) -> Result<Approval, Error> {
        let applied = match self.latest(issue, latest)? {
            Latest::Applied(applied) => applied,
            Latest::Unknown(why) => return Ok(self.held(unknown(why))),
        };
        let login = applied
            .actor
            .map(Account::login_to_ask_about)
            .unwrap_or_default();
        let role = self.role(login)?;
        Ok(if !role.may_approve() {
            self.held(format!(
                "it was applied at {}, and {}",
                applied.at, role.why
            ))
        } else if let Some(why) = edits.and_then(|edits| edits.hold_after(applied.at)) {
            Approval::Held(why.to_owned())
        } else {
            Approval::By(role.login)
        })
    }

    fn role(&mut self, login: String) -> Result<AccountRole, Error> {
        if let Some(role) = self.known.get(&login) {
            return Ok(role.clone());
        }
        let role = if self.fresh {
            self.roles.of_now(&login)?
        } else {
            self.roles.of(&login)?
        };
        self.known.insert(login, role.clone());
        Ok(role)
    }

    fn latest(&self, issue: u64, first: Option<Labelings>) -> Result<Latest, Error> {
        let Some(mut page) = first else {
            return Ok(Latest::Unknown("GitHub gave no list of who applied labels"));
        };
        for read in 1.. {
            for labeling in page.nodes.into_iter().rev() {
                match labeling {
                    None => {
                        return Ok(Latest::Unknown(
                            "GitHub left out one of the times a label was applied",
                        ));
                    }
                    Some(labeling) if labeling.label.name == self.label => {
                        return Ok(Latest::Applied(labeling));
                    }
                    Some(_) => {}
                }
            }
            if !page.page_info.has_previous_page {
                break;
            }
            let Some(before) = page.page_info.start_cursor else {
                return Ok(Latest::Unknown(
                    "GitHub has more of the list and no cursor to ask for it by",
                ));
            };
            if read == PAGES_LIMIT {
                return Ok(Latest::Unknown(
                    "labels were applied to the issue more often than wf reads",
                ));
            }
            page = self.page_before(issue, &before)?;
        }
        Ok(Latest::Unknown("GitHub lists no time it was applied"))
    }

    fn page_before(&self, issue: u64, before: &str) -> Result<Labelings, Error> {
        let repo = self.issues.repo();
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        let query = format!(
            "query=query IssueLabelings($owner:String!,$name:String!,$number:Int!,$before:String!){{repository(owner:$owner,name:$name){{issue(number:$number){{timelineItems(itemTypes:[LABELED_EVENT],last:100,before:$before){{{LABELING_FIELDS}}}}}}}}}"
        );
        let owner = format!("owner={owner}");
        let name = format!("name={name}");
        let number = format!("number={issue}");
        let before = format!("before={before}");
        let mut args = vec!["api", "graphql", "-f", &query, "-f", &owner, "-f", &name];
        args.extend(["-F", &number, "-f", &before]);
        if !self.fresh && std::env::var_os(FRESH_ISSUES_ENV).is_none() {
            args.extend(["--cache", "30s"]);
        }
        let gh = self.issues.gh.impatient().asking_about("issue", [issue]);
        let said = gh.run(&self.issues.dir, &args)?;
        let unreadable = |why: String| Error::GhAnswer {
            asked: format!("api graphql for who applied labels to issue {issue}"),
            answer: gh.answer_in_an_error(&said),
            why,
        };
        let mut answer: Value =
            serde_json::from_str(&said).map_err(|error| unreadable(error.to_string()))?;
        if !answer["errors"].is_null() {
            return Err(unreadable(String::from("GitHub answered with errors")));
        }
        let page = answer["data"]["repository"]["issue"]["timelineItems"].take();
        serde_json::from_value(page).map_err(|error| unreadable(error.to_string()))
    }
}

fn unknown(why: &str) -> String {
    format!("wf cannot tell who applied it last: {why}")
}
