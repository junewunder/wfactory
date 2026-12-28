use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wf::{Codex, Cx, Factory, Gathered, Pause, Stop, WorkerChoice, Workspace};

use crate::effort;
use crate::intake::Assignment;

pub const MODEL: &str = "WFACTORY_CODEX_MODEL";
pub const SHARE: &str = "WFACTORY_CODEX_SHARE";
pub const REVIEWS: &str = "WFACTORY_CODEX_REVIEWS";
pub const HOOKS: &str = "WFACTORY_CODEX_HOOKS";
pub const DEFAULT_SHARE: u8 = 50;

const ON: &str = "on";
const OFF: &str = "off";
const WRITER: &str = "writer";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
}

pub fn how_to_choose_one() -> String {
    format!(
        "it picks the writer and the reviewer of a change together, so that no provider reviews its own work. Label an issue {} or {} to choose who writes its change, or set {SHARE} to the percentage of unlabelled issues Codex writes",
        Provider::Claude.label(),
        Provider::Codex.label()
    )
}

impl Provider {
    const ALL: [Provider; 2] = [Provider::Claude, Provider::Codex];

    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }

    pub fn label(self) -> String {
        format!("worker-{}", self.name())
    }

    fn other(self) -> Provider {
        match self {
            Provider::Claude => Provider::Codex,
            Provider::Codex => Provider::Claude,
        }
    }

    fn worker(self) -> Option<WorkerChoice> {
        match self {
            Provider::Claude => None,
            Provider::Codex => Some(WorkerChoice::named(self.name())),
        }
    }

    fn held(self, cx: &mut Cx<'_>, workspace: &Workspace) -> Result<Option<Pause>, Stop> {
        cx.plan_pause(workspace, &self.worker().unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexShare {
    pub model: String,
    pub percent: u8,
    pub reviews: bool,
    pub hooks: bool,
}

impl CodexShare {
    pub fn from_env() -> Result<Option<CodexShare>, String> {
        CodexShare::read(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    pub fn read(var: impl Fn(&str) -> Option<String>) -> Result<Option<CodexShare>, String> {
        let share = var(SHARE);
        let reviews = var(REVIEWS);
        let hooks = var(HOOKS);
        let Some(model) = var(MODEL) else {
            let alone = [(SHARE, &share), (REVIEWS, &reviews), (HOOKS, &hooks)]
                .into_iter()
                .find(|(_, value)| value.is_some());
            return match alone {
                None => Ok(None),
                Some((name, _)) => Err(format!(
                    "{name} is set without {MODEL}: set {MODEL} to the model Codex runs, or unset {name}"
                )),
            };
        };
        if model.trim().is_empty() {
            return Err(format!(
                "{MODEL} is empty: set it to the model Codex runs, or unset it to use Claude alone"
            ));
        }
        let percent = match share {
            None => DEFAULT_SHARE,
            Some(share) => share
                .parse()
                .ok()
                .filter(|percent| *percent <= 100)
                .ok_or_else(|| {
                    format!(
                        "{SHARE} is {share:?}: set it to a whole number from 0 to 100, the percentage of unlabelled issues Codex writes"
                    )
                })?,
        };
        let reviews = match reviews.as_deref() {
            None | Some(ON) => true,
            Some(OFF) => false,
            Some(other) => {
                return Err(format!(
                    "{REVIEWS} is {other:?}: set it to {ON} for Codex to review what Claude writes, or {OFF} for Claude to"
                ));
            }
        };
        let hooks = match hooks.as_deref() {
            None | Some(OFF) => false,
            Some(ON) => true,
            Some(other) => {
                return Err(format!(
                    "{HOOKS} is {other:?}: set it to {ON} for the factory's hooks to run in Codex's work sessions, or {OFF} for none to"
                ));
            }
        };
        Ok(Some(CodexShare {
            model,
            percent,
            reviews,
            hooks,
        }))
    }

    pub fn register(&self, factory: Factory) -> Factory {
        let codex = Codex {
            effort: effort::OF_CODEX,
            runs_hooks: self.hooks,
            ..Codex::new(&self.model)
        };
        let factory = if self.hooks {
            factory.env(HOOKS, ON)
        } else {
            factory
        };
        factory
            .named_worker(Provider::Codex.name(), codex)
            .requires("codex")
            .env(MODEL, &self.model)
            .env(SHARE, &self.percent.to_string())
            .env(REVIEWS, if self.reviews { ON } else { OFF })
    }

    pub fn picks(&self, issue_key: &str) -> Provider {
        let place = Sha256::digest(issue_key.as_bytes())
            .iter()
            .fold(0u16, |rest, byte| {
                (rest * 256 % 100 + u16::from(*byte)) % 100
            });
        if place < u16::from(self.percent) {
            Provider::Codex
        } else {
            Provider::Claude
        }
    }
}

fn labelled(labels: &[String]) -> Result<Option<Provider>, String> {
    let named: Vec<Provider> = Provider::ALL
        .into_iter()
        .filter(|provider| labels.contains(&provider.label()))
        .collect();
    match named[..] {
        [] => Ok(None),
        [provider] => Ok(Some(provider)),
        _ => Err(format!(
            "the issue is labelled both {} and {}: remove one, then requeue the unit",
            Provider::Claude.label(),
            Provider::Codex.label()
        )),
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Pick {
    provider: Provider,
    labelled: bool,
    #[serde(default)]
    never_codex: bool,
    #[serde(default = "codex_reviewed_before_it_was_a_choice")]
    codex_reviews: bool,
}

fn codex_reviewed_before_it_was_a_choice() -> bool {
    true
}

impl Pick {
    fn of(labels: &[String], issue_key: &str, share: &CodexShare) -> Result<Pick, String> {
        let label = labelled(labels)?;
        Ok(Pick {
            provider: label.unwrap_or_else(|| share.picks(issue_key)),
            labelled: label.is_some(),
            never_codex: label.is_none() && share.percent == 0 && !share.reviews,
            codex_reviews: share.reviews,
        })
    }
}

pub enum Judge {
    Reviewer {
        worker: Option<WorkerChoice>,
        is_asked_once: bool,
    },
    TheGateAlone,
}

pub struct Attempt {
    writer: Option<Provider>,
    codex_reviews: bool,
    reviews: u32,
    asked_last: Option<Provider>,
    sent_back_by: Option<Provider>,
    about_reviews: Vec<String>,
}

impl Attempt {
    pub fn begin(
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        issue: &Gathered,
        issue_key: &str,
        share: Option<&CodexShare>,
    ) -> Result<Attempt, Stop> {
        let (writer, codex_reviews) = match share {
            Some(share) if !cx.went_on_without_observing(WRITER)? => {
                let (writer, codex_reviews) = writer(cx, workspace, issue, issue_key, share)?;
                (Some(writer), codex_reviews)
            }
            Some(_) | None => (None, false),
        };
        Ok(Attempt {
            writer,
            codex_reviews,
            reviews: 0,
            asked_last: None,
            sent_back_by: None,
            about_reviews: Vec::new(),
        })
    }

    pub fn writer(&self) -> Option<WorkerChoice> {
        self.writer.and_then(Provider::worker)
    }

    pub fn next_judge(&mut self, cx: &mut Cx<'_>, workspace: &Workspace) -> Result<Judge, Stop> {
        let Some(writer) = self.writer else {
            return Ok(Judge::Reviewer {
                worker: None,
                is_asked_once: false,
            });
        };
        let other = writer.other();
        let never_asked = other == Provider::Codex && !self.codex_reviews;
        let pause = if never_asked {
            None
        } else {
            other.held(cx, workspace)?
        };
        let reviewer = if never_asked || pause.is_some() {
            writer
        } else {
            other
        };
        let is_asked_once = reviewer == Provider::Codex;
        if is_asked_once && self.sent_back_by == Some(reviewer) {
            self.about_reviews.push(format!(
                "Review {} was by {} and asked for a fix. The gate alone judged that fix, because {} reviews an attempt once.",
                self.reviews,
                reviewer.name(),
                reviewer.name()
            ));
            return Ok(Judge::TheGateAlone);
        }
        self.reviews += 1;
        self.asked_last = Some(reviewer);
        if let Some(pause) = pause {
            self.about_reviews.push(format!(
                "Review {} was by {}, which also wrote the change, because the plan of {} was held ({pause}).",
                self.reviews,
                writer.name(),
                other.name()
            ));
        }
        Ok(Judge::Reviewer {
            worker: reviewer.worker(),
            is_asked_once,
        })
    }

    pub fn sent_back(&mut self) {
        self.sent_back_by = self.asked_last;
    }

    pub fn body(&self, report: String) -> String {
        std::iter::once(report)
            .chain(self.about_reviews.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

fn writer(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    issue: &Gathered,
    issue_key: &str,
    share: &CodexShare,
) -> Result<(Provider, bool), Stop> {
    let pick = cx.observe(workspace, WRITER, |tree| {
        let Assignment { labels, .. } = Assignment::read(&tree.path.join(issue.relative_path()))?;
        Pick::of(&labels, issue_key, share)
    })?;
    let picked = pick.provider;
    let moves = !pick.labelled
        && !pick.never_codex
        && picked.held(cx, workspace)?.is_some()
        && picked.other().held(cx, workspace)?.is_none();
    let writer = if moves { picked.other() } else { picked };
    Ok((writer, pick.codex_reviews))
}

#[cfg(test)]
pub(crate) mod tests;
