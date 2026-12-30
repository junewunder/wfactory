use std::path::Path;

use serde::Serialize;

use crate::ci::{self, Job, Reason, RunsHere, Step, System, What};
use crate::files::Files;
use crate::followed::{Followed, Follower};
use crate::judge::Index;
use crate::{Named, NotFollowedBecause, NotRead, paths, sources};

pub const RUN_NOTHING_OF_THE_REPOSITORY: &[&str] = &[
    "git", "diff", "grep", "rg", "sed", "awk", "jq", "curl", "wget", "sort", "uniq", "wc", "cut",
    "tr", "basename", "dirname", "seq",
];
const ACTIONS_THAT_ONLY_SET_UP: &[&str] = &[
    "actions/cache",
    "actions/cache/restore",
    "actions/cache/save",
    "actions/checkout",
    "actions/create-github-app-token",
    "actions/download-artifact",
    "actions/setup-dotnet",
    "actions/setup-go",
    "actions/setup-java",
    "actions/setup-node",
    "actions/setup-python",
    "actions/upload-artifact",
    "actions-rs/toolchain",
    "actions-rust-lang/setup-rust-toolchain",
    "arduino/setup-protoc",
    "astral-sh/setup-uv",
    "aws-actions/configure-aws-credentials",
    "browser-actions/setup-chrome",
    "cachix/cachix-action",
    "cachix/install-nix-action",
    "conda-incubator/setup-miniconda",
    "denoland/setup-deno",
    "determinatesystems/nix-installer-action",
    "docker/login-action",
    "docker/setup-buildx-action",
    "docker/setup-qemu-action",
    "dtolnay/rust-toolchain",
    "erlef/setup-beam",
    "extractions/setup-just",
    "google-github-actions/auth",
    "google-github-actions/setup-gcloud",
    "gradle/actions/setup-gradle",
    "hashicorp/setup-terraform",
    "jdx/mise-action",
    "mozilla-actions/sccache-action",
    "oven-sh/setup-bun",
    "pnpm/action-setup",
    "ruby/setup-ruby",
    "shivammathur/setup-php",
    "step-security/harden-runner",
    "swatinem/rust-cache",
    "taiki-e/install-action",
    "webfactory/ssh-agent",
];

pub fn only_sets_up(action: &str) -> bool {
    let name = action.split('@').next().unwrap_or(action);
    ACTIONS_THAT_ONLY_SET_UP.contains(&name.to_ascii_lowercase().as_str())
}

fn is_known_only_when_it_runs(word: &str) -> bool {
    let reads_a_variable = word.split('$').skip(1).any(|after| {
        let is_the_output_of_a_command = after.starts_with('(') && !after.starts_with("((");
        !is_the_output_of_a_command
    });
    reads_a_variable || word.contains("{{")
}

pub struct Offered<'a> {
    pub check: &'a str,
    pub command: &'a [String],
}

pub struct Asked<'a> {
    pub offered: &'a [Offered<'a>],
    pub changed: &'a [String],
    pub base: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "why")]
pub enum Doubt {
    MayLoseItsFailure { check: String, runs: String },
    KnownOnlyWhenItRuns { check: String, runs: String },
    RunsItOtherwise { check: String, runs: String },
    CannotFollow { check: String, runs: String },
    PartNotFollowed { runs: String },
    ActionNotRead,
    StepsNotRead { because: NotFollowedBecause },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "verdict")]
pub enum Verdict {
    RunByNone {
        only: Vec<String>,
    },
    CannotTell {
        doubts: Vec<Doubt>,
    },
    RunOnlyOnThisSystem {
        checks: Vec<String>,
        not_on: Vec<System>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unrun {
    pub workflow: String,
    pub file: String,
    pub job: String,
    pub name: Option<String>,
    #[serde(flatten)]
    pub what: What,
    pub conditions: Vec<String>,
    #[serde(flatten)]
    pub verdict: Verdict,
    pub runs_here: RunsHere,
    pub because: Vec<Reason>,
    pub by_hand: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotRun {
    pub steps: Vec<Unrun>,
    pub not_read: Vec<NotRead>,
}

pub fn not_run_by(folder: &Path, asked: &Asked<'_>) -> anyhow::Result<NotRun> {
    not_run_by_as_on(folder, asked, System::HERE)
}

pub fn not_run_by_as_on(folder: &Path, asked: &Asked<'_>, here: System) -> anyhow::Result<NotRun> {
    let files = Files::of(folder, &Named::default())?;
    if !ci::has_workflows(&files) {
        return Ok(NotRun::default());
    }
    let found = sources::read(&files);
    let index = Index::of(&found.entries);
    let ci = ci::read(&files, &index, here);
    let followed: Vec<(&str, Vec<Followed>)> = asked
        .offered
        .iter()
        .map(|offered| {
            let ran = Follower::new(&index, &files).words(offered.command);
            (offered.check, ran)
        })
        .collect();
    let pool = Pool::of(&followed);
    let set_off = ci.jobs.into_iter().filter(|job| {
        job.on
            .iter()
            .any(|trigger| trigger.is_set_off_by(asked.changed, asked.base))
    });
    Ok(NotRun {
        steps: set_off.flat_map(|job| pool.unrun_in(job)).collect(),
        not_read: ci.not_read,
    })
}

struct InACheck<'a> {
    check: &'a str,
    ran: &'a Followed,
    is_altered: bool,
}

struct Pool<'a>(Vec<InACheck<'a>>);

enum Part {
    Run { by: String },
    Doubted(Doubt),
    RunByNone(String),
}

impl Followed {
    fn said(&self) -> String {
        let all: Vec<&str> = self
            .around
            .iter()
            .chain(&self.words)
            .map(String::as_str)
            .collect();
        all.join(" ")
    }

    fn is_written_as(&self, other: &Followed) -> bool {
        self.words == other.words
            && self.around == other.around
            && self.directory.is_some()
            && self.directory == other.directory
    }

    fn holds_a_variable(&self) -> bool {
        self.around
            .iter()
            .chain(&self.words)
            .any(|word| is_known_only_when_it_runs(word))
    }

    fn is_like(&self, other: &Followed) -> bool {
        if self.asserts || other.asserts {
            return self.words == other.words;
        }
        if !self.scripts.is_empty() || !other.scripts.is_empty() {
            return self.scripts.iter().any(|one| other.scripts.contains(one));
        }
        let program = |of: &Followed| {
            of.words
                .first()
                .map(|program| paths::file_name(program).to_owned())
        };
        if program(self) != program(other) {
            return false;
        }
        if self.kinds.is_empty() && other.kinds.is_empty() {
            return self.words.get(1) == other.words.get(1);
        }
        self.kinds.iter().any(|kind| other.kinds.contains(kind))
    }

    fn may_run_anything(&self) -> bool {
        let program = self
            .words
            .first()
            .map_or("", |first| paths::file_name(first));
        self.is_unknown && !self.only_sets_up && !RUN_NOTHING_OF_THE_REPOSITORY.contains(&program)
    }
}

impl InACheck<'_> {
    fn is_as_written(&self, step: &Followed) -> bool {
        !self.is_altered && self.ran.is_written_as(step)
    }
}

impl<'a> Pool<'a> {
    fn of(followed: &'a [(&'a str, Vec<Followed>)]) -> Pool<'a> {
        let mut pool = Vec::new();
        for (check, ran) in followed {
            let mut all = Vec::new();
            ran.iter().for_each(|one| one.each(false, &mut all));
            pool.extend(all.into_iter().map(|(ran, is_altered)| InACheck {
                check,
                ran,
                is_altered,
            }));
        }
        Pool(pool)
    }

    fn first(&self, is_it: impl Fn(&InACheck<'_>) -> bool) -> Option<(String, String)> {
        let found = self.0.iter().find(|one| is_it(one))?;
        Some((found.check.to_owned(), found.ran.said()))
    }

    fn parts(&self, ran: &Followed, parts: &mut Vec<Part>) {
        if ran.only_sets_up {
            return;
        }
        let is_fixed = !ran.holds_a_variable();
        let runs_it = |one: &InACheck<'_>| one.is_as_written(ran) && one.ran.fails_the_text;
        if let Some((by, _)) = self.first(runs_it).filter(|_| is_fixed) {
            parts.push(Part::Run { by });
            return;
        }
        if let Some(within) = &ran.within
            && !ran.has_more
        {
            within.iter().for_each(|one| self.parts(one, parts));
            return;
        }
        parts.push(match self.doubt(ran) {
            Some(doubt) => Part::Doubted(doubt),
            None if ran.was_not_followed => {
                Part::Doubted(Doubt::PartNotFollowed { runs: ran.said() })
            }
            None => Part::RunByNone(ran.said()),
        });
    }

    fn doubt(&self, ran: &Followed) -> Option<Doubt> {
        if let Some((check, runs)) = self.first(|one| one.is_as_written(ran)) {
            return Some(if ran.holds_a_variable() {
                Doubt::KnownOnlyWhenItRuns { check, runs }
            } else {
                Doubt::MayLoseItsFailure { check, runs }
            });
        }
        let mut own = Vec::new();
        ran.each(false, &mut own);
        own.retain(|(one, _)| !one.only_sets_up);
        let is_like = |one: &InACheck<'_>| own.iter().any(|(own, _)| one.ran.is_like(own));
        if let Some((check, runs)) = self.first(is_like) {
            return Some(Doubt::RunsItOtherwise { check, runs });
        }
        let (check, runs) = self.first(|one| one.ran.may_run_anything())?;
        Some(Doubt::CannotFollow { check, runs })
    }

    fn unrun_in(&self, job: Job) -> Vec<Unrun> {
        let Job {
            name,
            workflow,
            file,
            conditions,
            steps,
            not_followed,
            ..
        } = job;
        let unrun = |step: Step, verdict: Verdict| {
            let by_hand = match &step.what {
                What::Command { runs, .. } if step.runs_here != RunsHere::No => {
                    runs.by_hand.clone()
                }
                _ => None,
            };
            Unrun {
                workflow: workflow.clone(),
                file: file.clone(),
                job: name.clone(),
                name: step.name,
                what: step.what,
                conditions: conditions.iter().cloned().chain(step.condition).collect(),
                verdict,
                runs_here: step.runs_here,
                because: step.because,
                by_hand,
            }
        };
        let mut listed: Vec<Unrun> = steps
            .into_iter()
            .filter_map(|step| {
                let verdict = self.verdict(&step)?;
                Some(unrun(step, verdict))
            })
            .collect();
        listed.extend(not_followed.map(|not| {
            let step = Step {
                name: None,
                what: What::Action { action: not.uses },
                condition: None,
                runs_here: RunsHere::CannotTell,
                because: Vec::new(),
                also_on: Vec::new(),
                guides: Vec::new(),
            };
            let doubts = vec![Doubt::StepsNotRead {
                because: not.because,
            }];
            unrun(step, Verdict::CannotTell { doubts })
        }));
        listed
    }

    fn verdict(&self, step: &Step) -> Option<Verdict> {
        let mut parts = Vec::new();
        match &step.what {
            What::Action { action } if only_sets_up(action) => {}
            What::Action { .. } => parts.push(Part::Doubted(Doubt::ActionNotRead)),
            What::Command { runs, .. } => {
                for ran in &runs.followed {
                    self.parts(ran, &mut parts);
                }
            }
        }
        if parts.is_empty() {
            return None;
        }
        let needs_another = |because: &Reason| matches!(because, Reason::NeedsAnotherSystem { .. });
        if step.because.iter().any(needs_another) {
            return Some(Verdict::RunByNone { only: Vec::new() });
        }
        let of_the_step = parts.len();
        let (mut checks, mut doubts, mut only) = (Vec::new(), Vec::new(), Vec::new());
        for part in parts {
            match part {
                Part::Run { by } if checks.contains(&by) => {}
                Part::Run { by } => checks.push(by),
                Part::Doubted(doubt) if doubts.contains(&doubt) => {}
                Part::Doubted(doubt) => doubts.push(doubt),
                Part::RunByNone(command) => only.push(command),
            }
        }
        if !only.is_empty() {
            if only.len() == of_the_step {
                only.clear();
            }
            return Some(Verdict::RunByNone { only });
        }
        if !doubts.is_empty() {
            return Some(Verdict::CannotTell { doubts });
        }
        (!step.also_on.is_empty()).then(|| Verdict::RunOnlyOnThisSystem {
            checks,
            not_on: step.also_on.clone(),
        })
    }
}
