use anyhow::{Context, bail};
use lane::{DEFAULT_GIT_LIMIT, Gh, Git, MergeAsk, MergeEnded, ToolError, UNDECIDED_MERGE_TRIES};
use serde::{Deserialize, Serialize};
use wf::{Checkout, SignedDuration};

use crate::branch::pull_request_of_the_branch;
use crate::last_shown::LastShown;
use crate::reading::{About, Commit, asked};
use crate::rules::files::escaped;
use crate::rules::{MergeMethod, merge_methods};
use crate::verbs::show::look;

const PAUSE: SignedDuration = SignedDuration::from_secs(10);
const LOOKS_AT_THE_BASE: u32 = 3;
const BETWEEN_LOOKS_AT_THE_BASE: SignedDuration = SignedDuration::from_secs(5);
const PAST_THE_RULES: &str = "--admin";

const NEITHER_MERGED_NOR_QUEUED: &str = "GitHub took the merge without an error, and the pull request is neither merged with a commit nor queued";

const STANDS: &str = "query=query PullRequestMerging($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){\
    url state headRefOid baseRefName isInMergeQueue mergeCommit{oid} autoMergeRequest{enabledAt}}}}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    All,
    WithNothingInTheWay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merging {
    ByThePerson,
    BySessions {
        which: Which,
        if_several_methods: MergeMethod,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "merge", rename_all = "snake_case")]
pub enum Ended {
    Merged {
        number: u64,
        url: String,
        commit: String,
        base: String,
        already: bool,
    },
    Queued {
        number: u64,
        url: String,
        wait_with: String,
    },
}

impl Ended {
    pub fn human(&self) -> String {
        match self {
            Ended::Merged {
                number,
                url,
                commit,
                base,
                already,
            } => {
                let already = match already {
                    true => " already",
                    false => "",
                };
                format!("#{number} is merged{already}: {commit} is on {base}. {url}")
            }
            Ended::Queued {
                number,
                url,
                wait_with,
            } => format!(
                "#{number} is queued, not merged: GitHub merges it once what it waits for has passed. {url}\nThis waits for up to an hour, until it is no longer open:\n{wait_with}\nThen call merge again, which says whether it is merged."
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MergesByItself {
    #[serde(rename = "enabledAt")]
    _enabled_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stands {
    url: String,
    state: String,
    head_ref_oid: String,
    base_ref_name: String,
    is_in_merge_queue: bool,
    merge_commit: Option<Commit>,
    auto_merge_request: Option<MergesByItself>,
}

impl Stands {
    fn is_queued(&self) -> bool {
        self.is_in_merge_queue || self.auto_merge_request.is_some()
    }
}

struct Asked<'a> {
    checkout: Checkout<'a>,
    gh: &'a Gh,
    number: u64,
    merging: Merging,
}

pub fn merge(
    checkout: &Checkout<'_>,
    merging: Merging,
    number: Option<u64>,
) -> anyhow::Result<Ended> {
    let number = match number {
        Some(number) => number,
        None => pull_request_of_the_branch(checkout)?,
    };
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    Asked {
        checkout: *checkout,
        gh: &gh,
        number,
        merging,
    }
    .merge()
}

fn without_the_way_past_the_rules(why: &str) -> String {
    let lines = why.lines().filter(|line| !line.contains(PAST_THE_RULES));
    lines.collect::<Vec<_>>().join("\n")
}

enum Tried {
    Ended(Ended),
    NotAsked { why: String },
    Undecided { why: String },
}

impl Asked<'_> {
    fn merge(&self) -> anyhow::Result<Ended> {
        let last_shown = LastShown::to_this_session(self.checkout.state_dir, self.number);
        let shown = last_shown.head()?;
        let was_shown = shown.is_some();
        let mut head = shown;
        let mut already = true;
        let mut why = String::new();
        for tried in 1..=UNDECIDED_MERGE_TRIES {
            if tried > 1 {
                self.gh.clock.sleep(PAUSE);
            }
            let stands = self.stands()?;
            if stands.state == "MERGED" {
                match self.settled(&stands, already)? {
                    Some(ended) => return Ok(ended),
                    None => why = String::from(lane::MERGED_WITHOUT_COMMIT),
                }
                continue;
            }
            let head = head.get_or_insert_with(|| stands.head_ref_oid.clone());
            match self.tried(&stands, head, was_shown)? {
                Tried::Ended(ended) => return Ok(ended),
                Tried::NotAsked { why: unknown } => why = unknown,
                Tried::Undecided { why: undecided } => {
                    already = false;
                    why = undecided;
                }
            }
        }
        bail!(
            "#{} cannot be said to be merged after {UNDECIDED_MERGE_TRIES} tries, so ask again later: {why}",
            self.number
        )
    }

    fn tried(&self, stands: &Stands, head: &str, was_shown: bool) -> anyhow::Result<Tried> {
        let number = self.number;
        let (base, url) = (&stands.base_ref_name, &stands.url);
        if stands.state != "OPEN" {
            let state = stands.state.to_lowercase();
            bail!("#{number} is {state}, so it cannot be merged. {url}");
        }
        if head != stands.head_ref_oid {
            return Err(self.moved(was_shown, head, &stands.head_ref_oid, stands));
        }
        if let Some(ended) = self.settled(stands, true)? {
            return Ok(Tried::Ended(ended));
        }
        let Merging::BySessions {
            which,
            if_several_methods,
        } = self.merging
        else {
            return Err(self.left_to_the_person(stands));
        };
        let look = look(&self.checkout, number)?;
        if head != look.shown.head {
            return Err(self.moved(was_shown, head, &look.shown.head, stands));
        }
        let failed: Vec<&str> = look
            .shown
            .failed_required_checks()
            .map(|line| line.what.as_str())
            .collect();
        if !failed.is_empty() {
            bail!(
                "#{number} is not merged, and nothing here merges past a required check: {}. {url}",
                failed.join("; ")
            );
        }
        if which == Which::WithNothingInTheWay && !look.shown.is_clear() {
            if look.shown.in_the_way.is_empty() && !look.read.tells_whether_it_conflicts() {
                let why = look.shown.not_known.join("; ");
                return Ok(Tried::NotAsked { why });
            }
            bail!(
                "not merged, since sessions of this factory merge only what nothing keeps from merging. {}",
                look.shown.human()
            );
        }
        let ask = MergeAsk {
            gh: self.gh,
            git: &Git::limited_to(DEFAULT_GIT_LIMIT),
            clock: &*self.gh.clock,
            root: self.checkout.root,
            number,
            head,
            method: self.method(base, if_several_methods)?.into(),
        };
        match ask.ended() {
            Ok(MergeEnded::Merged { .. } | MergeEnded::Queued) => {
                let settled = self.settled(&self.stands()?, false)?;
                Ok(settled.map_or_else(
                    || Tried::Undecided {
                        why: String::from(NEITHER_MERGED_NOR_QUEUED),
                    },
                    Tried::Ended,
                ))
            }
            Ok(MergeEnded::Undecided { why }) => Ok(Tried::Undecided {
                why: without_the_way_past_the_rules(&why),
            }),
            Ok(MergeEnded::Moved { head: moved }) => {
                Err(self.moved(was_shown, head, &moved, stands))
            }
            Ok(MergeEnded::Conflicts) => bail!(
                "#{number} is not merged, since it conflicts with {base}: bring {base} into its branch, settle the conflict and push. {url}"
            ),
            Ok(MergeEnded::AwaitsAReview) => {
                bail!("#{number} is not merged, since it waits for an approving review. {url}")
            }
            Ok(MergeEnded::Refused { why }) => bail!(
                "GitHub refused to merge #{number}: {}",
                without_the_way_past_the_rules(&why)
            ),
            Err(error) => match self.stands().map(|now| self.settled(&now, false)) {
                Ok(Ok(Some(ended))) => Ok(Tried::Ended(ended)),
                Ok(Err(why)) => Err(why),
                Ok(Ok(None)) | Err(_) => Err(error).with_context(|| {
                    format!("cannot tell whether #{number} was merged, so ask again")
                }),
            },
        }
    }

    fn settled(&self, stands: &Stands, already: bool) -> anyhow::Result<Option<Ended>> {
        match (stands.state.as_str(), &stands.merge_commit) {
            ("MERGED", Some(commit)) => self.merged(stands, &commit.oid, already).map(Some),
            ("OPEN", _) if stands.is_queued() => Ok(Some(self.queued(stands))),
            _ => Ok(None),
        }
    }

    fn stands(&self) -> anyhow::Result<Stands> {
        let of = format!("number={}", self.number);
        let answer: About<Stands> = asked(self.gh, self.checkout.root, STANDS, &["-F", &of], &[])?;
        Ok(answer.repository.pull_request)
    }

    fn method(&self, base: &str, if_several: MergeMethod) -> anyhow::Result<MergeMethod> {
        let allowed = merge_methods(self.gh, self.checkout.root, base)?;
        match allowed.as_slice() {
            [] => bail!(
                "#{} is not merged: the repository and the rules of {base} allow no merge method in common",
                self.number
            ),
            [only] => Ok(*only),
            several if several.contains(&if_several) => Ok(if_several),
            several => bail!(
                "#{} is not merged: the factory chose the method {}, and {base} allows only {}: change the factory's choice",
                self.number,
                if_several.human(),
                several
                    .iter()
                    .map(|method| method.human())
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
        }
    }

    fn left_to_the_person(&self, stands: &Stands) -> anyhow::Error {
        let methods = merge_methods(self.gh, self.checkout.root, &stands.base_ref_name);
        let flag = match methods.as_deref() {
            Ok([only]) => format!(" {}", lane::MergeMethod::from(*only).flag()),
            _ => String::new(),
        };
        anyhow::anyhow!(
            "#{} is not merged: in this factory the person merges. Give them this command, which merges only the commit that stands there now:\ngh pr merge {}{flag} --match-head-commit {}",
            self.number,
            stands.url,
            stands.head_ref_oid
        )
    }

    fn moved(&self, was_shown: bool, from: &str, to: &str, stands: &Stands) -> anyhow::Error {
        let number = self.number;
        let since = match was_shown {
            true => "since it was last shown to this session",
            false => "while it was being merged",
        };
        let goes_on = match stands.is_queued() {
            true => format!(
                " It is still set to merge by itself, which gh pr merge {number} --disable-auto stops."
            ),
            false => String::new(),
        };
        anyhow::anyhow!(
            "#{number} is not merged: commits were pushed {since}, and its head went from {from} to {to}. Look at them and call show, then merge.{goes_on} {}",
            stands.url
        )
    }

    fn queued(&self, stands: &Stands) -> Ended {
        let url = &stands.url;
        Ended::Queued {
            number: self.number,
            url: url.clone(),
            wait_with: format!(
                "for _ in $(seq 120); do [ \"$(gh pr view {url} --json state --jq .state)\" = OPEN ] || break; sleep 30; done"
            ),
        }
    }

    fn merged(&self, stands: &Stands, commit: &str, already: bool) -> anyhow::Result<Ended> {
        let number = self.number;
        let base = &stands.base_ref_name;
        let path = format!(
            "repos/{{owner}}/{{repo}}/compare/{}...{commit}?per_page=1",
            escaped(base)
        );
        let mut seen = String::new();
        for look in 1..=LOOKS_AT_THE_BASE {
            if look > 1 {
                self.gh.clock.sleep(BETWEEN_LOOKS_AT_THE_BASE);
            }
            let compared = self
                .gh
                .run(self.checkout.root, &["api", &path, "--jq", ".status"]);
            seen = match compared {
                Ok(said) if matches!(said.trim(), "behind" | "identical") => {
                    return Ok(Ended::Merged {
                        number,
                        url: stands.url.clone(),
                        commit: commit.to_owned(),
                        base: base.clone(),
                        already,
                    });
                }
                Ok(said) => format!("compared with {base}, it is {}", said.trim()),
                Err(ToolError::Failed { stderr, .. }) => stderr,
                Err(error) => return Err(error.into()),
            };
        }
        bail!(
            "GitHub calls #{number} merged as {commit}, but {base} does not hold that commit after {LOOKS_AT_THE_BASE} looks ({seen}): find out where it went before building on it. {}",
            stands.url
        )
    }
}

impl From<MergeMethod> for lane::MergeMethod {
    fn from(method: MergeMethod) -> lane::MergeMethod {
        match method {
            MergeMethod::Merge => lane::MergeMethod::Merge,
            MergeMethod::Squash => lane::MergeMethod::Squash,
            MergeMethod::Rebase => lane::MergeMethod::Rebase,
        }
    }
}
