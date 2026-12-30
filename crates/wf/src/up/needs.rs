use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use git_places::{GitVersion, OLDEST_GIT, OLDEST_GIT_FOR_LANES};
use os::{NoManager, Os};

use crate::cli::FactoryCommand;

pub fn warn_about_older_wf() {
    let Some(ran) = os::version_on_path("wf") else {
        return;
    };
    let schema = store::SCHEMA_VERSION;
    let reason = if ran.succeeded() {
        let Some(supported) = ran
            .stdout
            .trim()
            .strip_prefix("wf wfactory ")
            .and_then(crate::cli::schema_in)
        else {
            return;
        };
        if supported >= schema {
            return;
        }
        format!(
            "wf on the PATH understands store schema {supported} and cannot open schema {schema}"
        )
    } else if ran.stderr.contains("unexpected argument '--version'") {
        format!("wf on the PATH does not report its version and may not open store schema {schema}")
    } else {
        return;
    };
    let install = store::install_wf(store::wfactory_rev());
    tracing::warn!(name: "up.older_wf", "{reason}. Upgrade wf with\n{install}\n");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starting {
    Run,
    Back,
    Lane,
    Lander,
}

impl Starting {
    fn command(self) -> &'static str {
        match self {
            Starting::Run => "up",
            Starting::Back => "up --back",
            Starting::Lane => "lane",
            Starting::Lander => "lander",
        }
    }

    fn did_nothing(self) -> &'static str {
        match self {
            Starting::Run => "up started nothing",
            Starting::Back => "up --back changed nothing",
            Starting::Lane => "the lane claimed nothing",
            Starting::Lander => "the lander landed nothing",
        }
    }

    fn asks_the_manager_to(self) -> &'static str {
        match self {
            Starting::Run | Starting::Back => "keep the run",
            Starting::Lane => "run the lane's jobs",
            Starting::Lander => "run the lander's checks",
        }
    }

    fn path_searched(self) -> &'static str {
        match self {
            Starting::Run | Starting::Back => "the PATH the keeper gets",
            Starting::Lane => "the PATH the lane's sessions get",
            Starting::Lander => "the PATH the lander's checks get",
        }
    }

    fn path_of_its_git(self) -> &'static str {
        match self {
            Starting::Run => "the PATH that lanes get",
            Starting::Back => "the PATH kept for the run's keeper, which lanes get",
            Starting::Lane => "the PATH this lane was started with",
            Starting::Lander => "the PATH this lander was started with",
        }
    }

    fn git(self, env_of_the_jobs: &BTreeMap<String, String>) -> Option<GitVersion> {
        match self {
            Starting::Run | Starting::Back => git_the_jobs_get(env_of_the_jobs),
            Starting::Lane | Starting::Lander => git_of_this_process(),
        }
    }
}

pub fn unrunnable_requirement(
    starting: Starting,
    program: &str,
    path: Option<&str>,
) -> Option<String> {
    let shown_path = path.unwrap_or("<unset>");
    let (command, did_nothing, searched) = (
        starting.command(),
        starting.did_nothing(),
        starting.path_searched(),
    );
    Some(match os::find_program(Path::new(program), path) {
        os::FoundProgram::Runnable => return None,
        os::FoundProgram::NotExecutable(found) => format!(
            "{did_nothing}: the factory requires {program}, and {} on {searched} ({shown_path}) is not executable. Run chmod +x {}, or put an executable {program} earlier on that PATH",
            found.display(),
            found.display()
        ),
        os::FoundProgram::Nowhere => format!(
            "{did_nothing}: the factory requires {program}, and no executable {program} is on {searched} ({shown_path}). Run {command} from a shell whose PATH has it, such as a login shell, or give the factory .env(\"PATH\", ...) with the directory that holds {program}"
        ),
    })
}

pub fn unfit_program(starting: Starting, why: &str) -> String {
    format!("{}: {why}", starting.did_nothing())
}

const GIT_ANSWERS_WITHIN: Duration = Duration::from_secs(10);

pub fn git_the_jobs_get(env: &BTreeMap<String, String>) -> Option<GitVersion> {
    let git = Path::new("git");
    let path = env.get(os::PATH).map(String::as_str);
    if path.is_some() && os::find_program(git, path) != os::FoundProgram::Runnable {
        return None;
    }
    let asks = ["--version".into()];
    let ran = os::run_given_only(env, Path::new("."), git, &asks, GIT_ANSWERS_WITHIN).ok()?;
    GitVersion::said_by(&ran.stdout)
}

fn git_of_this_process() -> Option<GitVersion> {
    let ran = os::version_of(Path::new("git"), GIT_ANSWERS_WITHIN).ok()?;
    GitVersion::said_by(&ran.stdout)
}

pub fn git_too_old_to_start(
    starting: Starting,
    env_of_the_jobs: &BTreeMap<String, String>,
) -> Option<String> {
    let old = GitTooOldForLanes::of(starting, starting.git(env_of_the_jobs)?)?;
    Some(old.refuses())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "git is {found} on {}, and lanes and wf's own merges need git {}.{} or newer. Setup, trust and checks {} git {}.{} or newer",
    starting.path_of_its_git(),
    OLDEST_GIT_FOR_LANES.0,
    OLDEST_GIT_FOR_LANES.1,
    if found.is_before(OLDEST_GIT) { "need" } else { "work without it, with" },
    OLDEST_GIT.0,
    OLDEST_GIT.1
)]
pub struct GitTooOldForLanes {
    starting: Starting,
    found: GitVersion,
}

impl GitTooOldForLanes {
    pub fn of(starting: Starting, found: GitVersion) -> Option<GitTooOldForLanes> {
        found
            .is_before(OLDEST_GIT_FOR_LANES)
            .then_some(GitTooOldForLanes { starting, found })
    }

    fn refuses(&self) -> String {
        format!(
            "{}: {self}. Install a newer git, then run {} again",
            self.starting.did_nothing(),
            self.starting.command()
        )
    }
}

const BRANCHES_NAMED: usize = 10;
const NAME_ANOTHER: &str = "name the ones to land on with .remote(REMOTE, BRANCH) on the factory";

pub fn no_fork_to_push_to(starting: Starting, repo: &lane::Repo, unfit: &lane::Error) -> String {
    format!(
        "{}: the factory pushes to the fork {} and opens its pull requests on {}, and {unfit}",
        starting.did_nothing(),
        repo.pushes_to(),
        repo.remote
    )
}

pub fn no_base_to_land_on(
    starting: Starting,
    repo: &lane::Repo,
    base: &lane::BaseOnRemote,
) -> Option<String> {
    let lane::Repo {
        root,
        remote,
        branch,
        ..
    } = repo;
    let in_the_checkout = |args: &[&str]| {
        let root = root.to_string_lossy();
        let words = ["git", "-C", &root].into_iter().chain(args.iter().copied());
        lane::shell_join(&words.map(String::from).collect::<Vec<_>>())
    };
    let why = match base {
        lane::BaseOnRemote::Found | lane::BaseOnRemote::NotTold { .. } => return None,
        lane::BaseOnRemote::NoSuchRemote => format!(
            "this checkout has no remote {remote}. Add it with {}, or {NAME_ANOTHER}",
            in_the_checkout(&["remote", "add", remote, "URL"])
        ),
        lane::BaseOnRemote::NoBranchesYet => format!(
            "the remote {remote} is empty. Push the branch first, with {}",
            in_the_checkout(&["push", remote, &format!("HEAD:refs/heads/{branch}")])
        ),
        lane::BaseOnRemote::NoSuchBranch { default_first } => {
            let named = default_first
                .iter()
                .take(BRANCHES_NAMED)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let more = match default_first.len().saturating_sub(BRANCHES_NAMED) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            format!(
                "the remote {remote} has no branch {branch}. It has {named}{more}. Push {branch} to it, or {NAME_ANOTHER}"
            )
        }
    };
    Some(format!(
        "{}: the factory lands on {remote}/{branch}, and {why}",
        starting.did_nothing()
    ))
}

pub fn missing_github_sign_in(host: &str) -> String {
    format!(
        "up started nothing: the factory's lanes work with GitHub, and gh holds no sign-in for {host} that they can use. Run gh auth login --hostname {host}, then up again. A GH_TOKEN set only in this shell does not reach the lanes"
    )
}

pub fn no_manager(os: &dyn Os) -> Option<String> {
    no_manager_for(
        os,
        Starting::Run.command(),
        Starting::Run.did_nothing(),
        Starting::Run.asks_the_manager_to(),
    )
}

pub fn no_manager_for_the_jobs_of(os: &dyn Os, starting: Starting) -> Option<String> {
    no_manager_for_jobs(
        os,
        starting.command(),
        starting.did_nothing(),
        starting.asks_the_manager_to(),
    )
}

pub fn service_runner_for(command: &FactoryCommand) -> anyhow::Result<Option<os::JobRunner>> {
    let nothing = match command {
        FactoryCommand::Up(_) => Starting::Run.did_nothing(),
        FactoryCommand::Down(_) => "down stopped nothing",
        FactoryCommand::Lane(_) => Starting::Lane.did_nothing(),
        FactoryCommand::Lander(_) | FactoryCommand::StackLander(_) => {
            Starting::Lander.did_nothing()
        }
        _ => return Ok(None),
    };
    let (runner, picked) = jobs::job_runner_and_why(os::READ_LIMITS)?;
    if runner.runner_name() == os::JOB_SUPERVISOR {
        anyhow::bail!("{nothing}: {}", supervised_and_not_systemd(&picked.why));
    }
    Ok(Some(runner))
}

fn supervised_and_not_systemd(why: &jobs::WhyThisRunner) -> String {
    let advice = match why {
        jobs::WhyThisRunner::NoUserManager { seen } => format!(
            " This user has no service manager here ({seen}). On Linux with systemd, log in as this user through ssh or a console, or run loginctl enable-linger for this user."
        ),
        jobs::WhyThisRunner::MachineFile { file } => format!(
            " On Linux with a systemd user session, take job_runner out of {}.",
            file.display()
        ),
        jobs::WhyThisRunner::UsualHere | jobs::WhyThisRunner::PickedByThisProgram => String::new(),
    };
    format!(
        "up, lanes and landers need Linux with systemd to restart after a crash and keep running after logout. Everything a session you start yourself uses works here, with jobs under {}.{advice}",
        os::JOB_SUPERVISOR
    )
}

pub fn no_manager_for_jobs(
    os: &dyn Os,
    command: &str,
    did_nothing: &str,
    would: &str,
) -> Option<String> {
    let runs_jobs_as_services = os.runner_name() == os::SERVICE_MANAGER;
    runs_jobs_as_services
        .then(|| no_manager_for(os, command, did_nothing, would))
        .flatten()
}

pub fn no_manager_for(
    os: &dyn Os,
    command: &str,
    did_nothing: &str,
    would: &str,
) -> Option<String> {
    let why = match os.manager_answers().err()? {
        NoManager::Missing { why } => {
            return Some(format!(
                "{did_nothing}: running {command} through systemd needs Linux with a systemd user session, and this machine has none ({why})"
            ));
        }
        NoManager::Refused(os::Unreachable { why, .. })
        | NoManager::NoAnswer(os::Unreachable { why, .. }) => why,
    };
    Some(format!(
        "{did_nothing}: the user service manager that would {would} did not answer ({why}). A shell from su or cron has none: log in as this user through ssh or a console and run {command} there, or run loginctl enable-linger for this user and set XDG_RUNTIME_DIR=/run/user/$(id -u)"
    ))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Starting;

    fn unrunnable_requirement(program: &str, path: Option<&str>) -> Option<String> {
        super::unrunnable_requirement(Starting::Run, program, path)
    }

    #[test]
    fn only_a_service_manager_with_no_program_to_ask_it_is_called_missing_and_not_a_slow_one() {
        let dir = tempfile::tempdir().unwrap();
        let answering = |name: &str, body: &str| {
            let program = dir.path().join(name);
            os::write_program(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
            os::Systemd::new()
                .with_systemctl(program)
                .with_limit(std::time::Duration::from_millis(300))
        };
        let missing = os::Systemd::new().with_systemctl(dir.path().join("nowhere"));
        let said = super::no_manager(&missing).unwrap();
        assert!(
            said.contains("up started nothing: running up through systemd"),
            "{said}"
        );
        assert!(said.contains("needs Linux with a systemd user session"));
        assert!(!said.contains("linger"), "{said}");
        for (os, why) in [
            (answering("slow", "exec sleep 60"), "gave no answer"),
            (
                answering("no-bus", "echo 'Failed to connect to bus' >&2; exit 1"),
                "Failed to connect to bus",
            ),
        ] {
            let said = super::no_manager(&os).unwrap();
            for part in [why, "did not answer", "loginctl enable-linger"] {
                assert!(said.contains(part), "{part}: {said}");
            }
            assert!(!said.contains("needs Linux"), "{said}");
        }
        assert_eq!(
            super::no_manager(&answering("answers", "echo Version=259")),
            None
        );
    }

    #[test]
    fn the_advice_for_a_supervised_machine_depends_on_why_it_runs_the_supervisor() {
        let said = super::supervised_and_not_systemd(&jobs::WhyThisRunner::MachineFile {
            file: "machine.toml".into(),
        });
        assert!(
            said.contains("take job_runner out of machine.toml"),
            "{said}"
        );
        let nobody = jobs::WhyThisRunner::NoUserManager {
            seen: String::from("none was seen"),
        };
        let said = super::supervised_and_not_systemd(&nobody);
        assert!(said.contains("(none was seen)"), "{said}");
        assert!(!said.contains("job_runner"), "{said}");
        let usual = super::supervised_and_not_systemd(&jobs::WhyThisRunner::UsualHere);
        assert!(!usual.contains("job_runner"), "{usual}");
    }

    #[test]
    fn a_job_runner_that_is_not_the_service_manager_runs_jobs_where_there_is_none() {
        let refused = |os: test_services::Scripted| {
            os.unreachable("no bus");
            super::no_manager_for_the_jobs_of(&os, Starting::Lane)
        };
        assert!(refused(test_services::Scripted::new()).is_some());
        assert_eq!(
            refused(test_services::Scripted::called("the supervisor")),
            None
        );
    }

    #[test]
    fn a_remote_with_many_branches_has_its_first_ones_named_and_the_rest_counted() {
        let base = lane::BaseOnRemote::NoSuchBranch {
            default_first: (1..=12).map(|n| format!("b{n}")).collect(),
        };
        let repo = lane::Repo::new(Path::new("/r"));
        let refused = super::no_base_to_land_on(Starting::Run, &repo, &base).unwrap();
        assert!(
            refused.contains("It has b1, b2,") && refused.contains("b10 and 2 more."),
            "{refused}"
        );
    }

    #[test]
    fn a_required_command_counts_only_as_an_executable_file_on_the_path_given() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        let plain = dir.path().join("plain");
        let runnable = dir.path().join("runnable");
        for made in [&empty, &plain, &runnable] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::create_dir_all(plain.join("worker-dir")).unwrap();
        os::write_program_with_mode(plain.join("fake-worker"), "#!/bin/sh\n", 0o644).unwrap();
        os::write_program(runnable.join("fake-worker"), "#!/bin/sh\n").unwrap();
        let path = |dirs: &[&Path]| {
            dirs.iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(":")
        };

        let missing = unrunnable_requirement("fake-worker", Some(&path(&[&empty])));
        let missing = missing.expect("nothing on the path runs fake-worker");
        assert!(
            missing.contains("fake-worker") && missing.contains(".env(\"PATH\""),
            "{missing}"
        );
        assert!(unrunnable_requirement("fake-worker", None).is_some());
        assert!(unrunnable_requirement("worker-dir", Some(&path(&[&plain]))).is_some());

        let unexecutable = unrunnable_requirement("fake-worker", Some(&path(&[&plain])))
            .expect("a file without execute permission does not run");
        assert!(
            unexecutable.contains(&format!("chmod +x {}", plain.join("fake-worker").display())),
            "{unexecutable}"
        );

        assert_eq!(
            unrunnable_requirement("fake-worker", Some(&path(&[&plain, &runnable]))),
            None
        );
        assert_eq!(
            unrunnable_requirement(&runnable.join("fake-worker").to_string_lossy(), Some("")),
            None
        );
        assert!(
            unrunnable_requirement(&plain.join("fake-worker").to_string_lossy(), None).is_some()
        );
    }
}
