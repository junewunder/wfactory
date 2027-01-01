mod agent_apps;
mod checkout;
mod files;
mod fix;
mod git;
mod github;
mod hooks;
mod jobs_start;
mod private;
mod program;
mod programs;
mod server;
mod session;
mod shell_line;
mod state;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;

use jobs::BadMachineFile;
use os::JobRunner;
use serde::Serialize;

use self::fix::{Command, Fix, OwnCommand};
use super::Factory;
use crate::cli::{DoctorArgs, Global};
use crate::install::OwnApp;
use crate::no_state::{ChosenBy, StateDirFound};
use crate::output::{Output, Render};

const FINDINGS: &[&dyn Finding] = &[
    &checkout::Checkout,
    &server::Server,
    &hooks::Hooks,
    &state::StateDirectory,
    &programs::Programs,
    &git::Git,
    &jobs_start::JobsStart,
    &agent_apps::AgentApps,
    &github::GitHub,
    &session::Session,
    &private::Entry,
    &private::Session,
];

trait Finding: Sync {
    fn about(&self) -> &'static str;
    fn look(&self, here: &Here<'_>) -> Vec<Stands>;
}

struct Here<'a> {
    factory: &'a Factory,
    top: Option<PathBuf>,
    folder: PathBuf,
    state_dir: Result<StateDirFound, String>,
    runner: Result<JobRunner, BadMachineFile>,
    machine_file: PathBuf,
    path: Option<String>,
    apps: Vec<OwnApp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "stands", rename_all = "snake_case")]
enum Stands {
    Working { evidence: String },
    Broken { evidence: String, fix: Fix },
    Unknown { evidence: String },
}

impl Stands {
    fn told_of(mut self, app: &str) -> Stands {
        let (Stands::Working { evidence }
        | Stands::Broken { evidence, .. }
        | Stands::Unknown { evidence }) = &mut self;
        *evidence = format!("{app}: {evidence}");
        self
    }

    fn working(evidence: impl Into<String>) -> Stands {
        Stands::Working {
            evidence: evidence.into(),
        }
    }

    fn unknown(evidence: impl Into<String>) -> Stands {
        Stands::Unknown {
            evidence: evidence.into(),
        }
    }

    fn mended_by(evidence: impl Into<String>, command: Command) -> Stands {
        Stands::Broken {
            evidence: evidence.into(),
            fix: Fix::Run(command),
        }
    }

    fn mended_by_hand(evidence: impl Into<String>, what: impl Into<String>) -> Stands {
        Stands::Broken {
            evidence: evidence.into(),
            fix: Fix::ByHand(what.into()),
        }
    }
}

#[derive(Debug, Serialize)]
struct Shown {
    about: &'static str,
    #[serde(flatten)]
    stands: Stands,
}

#[derive(Debug, Serialize)]
struct Diagnosis {
    #[serde(skip)]
    factory: String,
    works: bool,
    findings: Vec<Shown>,
}

impl Diagnosis {
    fn by(findings: &[&dyn Finding], here: &Here<'_>) -> Diagnosis {
        let findings: Vec<Shown> = findings
            .iter()
            .flat_map(|finding| {
                let about = finding.about();
                let seen = crate::panics::caught(|| finding.look(here)).unwrap_or_else(|panic| {
                    vec![Stands::unknown(format!(
                        "looking for it panicked at {}: {}",
                        panic.at, panic.words
                    ))]
                });
                seen.into_iter().map(move |stands| Shown { about, stands })
            })
            .collect();
        Diagnosis {
            factory: here.factory.name.clone(),
            works: findings
                .iter()
                .all(|shown| matches!(shown.stands, Stands::Working { .. })),
            findings,
        }
    }

    fn exit_code(&self) -> ExitCode {
        let is_broken = |shown: &Shown| matches!(shown.stands, Stands::Broken { .. });
        if self.findings.iter().any(is_broken) {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }
}

impl Render for Diagnosis {
    fn human(&self) -> String {
        if self.works {
            let mut looked_at: Vec<String> = self
                .findings
                .iter()
                .map(|shown| {
                    if [git::ABOUT, session::ABOUT, private::ABOUT_THE_SESSION]
                        .contains(&shown.about)
                        && let Stands::Working { evidence } = &shown.stands
                    {
                        format!("{} ({evidence})", shown.about)
                    } else {
                        shown.about.to_owned()
                    }
                })
                .collect();
            looked_at.dedup();
            return format!(
                "{}: this harness works here: {}\n",
                self.factory,
                looked_at.join(", ")
            );
        }
        self.findings.iter().map(Shown::lines).collect()
    }
}

impl Shown {
    fn lines(&self) -> String {
        let about = self.about;
        match &self.stands {
            Stands::Working { evidence } => format!("working  {about}: {evidence}\n"),
            Stands::Unknown { evidence } => format!("unknown  {about}: {evidence}\n"),
            Stands::Broken { evidence, fix } => match fix {
                Fix::Run(command) => {
                    format!("broken   {about}: {evidence}\n         fix: {command}\n")
                }
                Fix::ByHand(what) => {
                    format!("broken   {about}: {evidence}\n         fix by hand: {what}\n")
                }
            },
        }
    }
}

impl Here<'_> {
    fn os(&self) -> Option<&dyn os::Os> {
        self.runner
            .as_deref()
            .ok()
            .map(|runner| runner as &dyn os::Os)
    }

    fn own(&self, command: OwnCommand) -> Command {
        let mut own = vec![self.factory.name.clone()];
        if let Ok(StateDirFound {
            dir,
            chosen_by: ChosenBy::Flag,
        }) = &self.state_dir
        {
            own.extend([String::from("--state-dir"), dir.display().to_string()]);
        }
        own.extend(command.words().iter().map(|word| (*word).to_owned()));
        Command::Own(own)
    }
}

fn each_app_once(named: &[OwnApp]) -> Vec<OwnApp> {
    let mut apps = Vec::new();
    for app in named {
        if !apps.contains(app) {
            apps.push(*app);
        }
    }
    apps
}

impl Factory {
    pub(super) fn doctor(&self, global: &Global, asked: &DoctorArgs) -> anyhow::Result<ExitCode> {
        let here = Here {
            factory: self,
            folder: std::env::current_dir()?,
            top: crate::logging::toplevel_by_files_or_git(),
            state_dir: crate::logging::find_state_dir_in_time(global.state_dir.as_deref())
                .map_err(|error| format!("{error:#}")),
            runner: jobs::job_runner(),
            machine_file: jobs::machine_file(),
            path: std::env::var(os::PATH).ok(),
            apps: each_app_once(&asked.apps),
        };
        anyhow::ensure!(
            std::env::var_os(os::DOCTOR_STATE_DIR).is_none(),
            "the server entry starts doctor again: start mcp instead"
        );
        let adopts = os::adopt_orphans().is_ok();
        let diagnosis = Diagnosis::by(FINDINGS, &here);
        if adopts
            && os::end_descendants(std::time::Duration::from_secs(1)) == os::Descendants::SomeLeft
        {
            anyhow::bail!(
                "a process the launcher started is still there after SIGKILL: end it by hand"
            );
        }
        Output::of(global.json).show(&diagnosis)?;
        Ok(diagnosis.exit_code())
    }
}
