use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use os::Os;

use super::Factory;
use crate::up::{GithubSignIn, SignInLostAtReboot, Starting};

struct GithubSignInQuestion {
    gh: lane::Gh,
    remote: String,
    root: PathBuf,
    lanes_env: BTreeMap<String, String>,
}

impl GithubSignInQuestion {
    fn host(&self) -> Result<String, lane::ToolError> {
        self.gh.host_of(&self.root, &self.remote)
    }

    fn held_for(&self, host: &str) -> Result<lane::HeldSignIn, lane::ToolError> {
        self.gh.sign_in_held(&self.root, host, &self.lanes_env)
    }

    fn lost_at_reboot(&self) -> Result<Option<SignInLostAtReboot>, lane::ToolError> {
        let host = self.host()?;
        let held = self.held_for(&host)?;
        Ok(
            (held == lane::HeldSignIn::OnlyByTheLoginSession)
                .then(|| SignInLostAtReboot::of(&host)),
        )
    }
}

impl Factory {
    pub(super) fn required_programs(&self) -> Vec<&str> {
        let default_worker = self
            .programs
            .kinds()
            .next()
            .and_then(|_| self.worker.program());
        let mut required: Vec<&str> = Vec::new();
        for program in self
            .requires
            .iter()
            .map(String::as_str)
            .chain(default_worker)
        {
            if !required.contains(&program) {
                required.push(program);
            }
        }
        required
    }

    pub(super) fn unrunnable_requirements(
        &self,
        os: &dyn Os,
        starting: Starting,
    ) -> Option<String> {
        let unfit = self.unfit_programs(os, starting);
        let refusals: Vec<String> = self
            .unrunnable(os, starting, &self.required_programs())
            .into_iter()
            .chain(unfit)
            .collect();
        (!refusals.is_empty()).then(|| refusals.join("\n"))
    }

    fn env_of_its_jobs(&self, os: &dyn Os) -> BTreeMap<String, String> {
        let mut env = self.passed_env();
        let path = os.path_for_a_job(&env).path;
        env.extend(path.map(|path| (os::PATH.to_owned(), path)));
        env
    }

    fn unfit_programs(&self, os: &dyn Os, starting: Starting) -> Vec<String> {
        let env = self.env_of_its_jobs(os);
        let mut refusals = Vec::new();
        for worker in std::iter::once(&*self.worker).chain(self.named_workers.values()) {
            if let Some(why) = worker.why_its_program_is_unfit(Path::new("."), &env) {
                let refusal = crate::up::unfit_program(starting, &why);
                if !refusals.contains(&refusal) {
                    refusals.push(refusal);
                }
            }
        }
        refusals
    }

    pub(super) fn unrunnable_whatever_the_worker(
        &self,
        os: &dyn Os,
        starting: Starting,
    ) -> Option<String> {
        let declared: Vec<&str> = self.requires.iter().map(String::as_str).collect();
        self.unrunnable(os, starting, &declared)
    }

    fn unrunnable(&self, os: &dyn Os, starting: Starting, required: &[&str]) -> Option<String> {
        let env = self.env_of_its_jobs(os);
        let path = env.get(os::PATH).map(String::as_str);
        let gh = self.gh.program.to_string_lossy();
        let asks_gh = self.needs_github_sign_in && !required.contains(&&*gh);
        let refusals: Vec<String> = required
            .iter()
            .copied()
            .chain(asks_gh.then_some(&*gh))
            .filter_map(|program| crate::up::unrunnable_requirement(starting, program, path))
            .collect();
        (!refusals.is_empty()).then(|| refusals.join("\n"))
    }

    fn github_sign_in_question(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
        passed_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> Option<GithubSignInQuestion> {
        (self.needs_github_sign_in || self.gh.token_command.is_some())
            .then(|| self.sign_in_question_with(root, services_env(), passed_env()))
    }

    fn sign_in_question_with(
        &self,
        root: &Path,
        mut lanes_env: BTreeMap<String, String>,
        passed_env: BTreeMap<String, String>,
    ) -> GithubSignInQuestion {
        lanes_env.retain(|name, _| lane::SIGN_IN_ENV.contains(&name.as_str()));
        lanes_env.extend(passed_env);
        GithubSignInQuestion {
            gh: self.gh.clone(),
            remote: self.remote.clone(),
            root: root.to_owned(),
            lanes_env,
        }
    }

    pub(super) fn host_the_run_is_not_signed_in_to(
        &self,
        os: &dyn Os,
        root: &Path,
        env_of_the_run: BTreeMap<String, String>,
    ) -> Result<Option<String>, lane::ToolError> {
        let services_env = os.environment().unwrap_or_default();
        let question = self.sign_in_question_with(root, services_env, env_of_the_run);
        let host = question.host()?;
        let held = question.held_for(&host)?;
        Ok((held == lane::HeldSignIn::Missing).then_some(host))
    }

    pub(super) fn sign_in_of_a_session(
        &self,
        root: &Path,
    ) -> Result<(String, lane::HeldSignIn), lane::ToolError> {
        let own_env = lane::SIGN_IN_ENV
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
            .collect();
        let question = self.sign_in_question_with(root, own_env, self.passed_env());
        let host = question.host()?;
        let held = question.held_for(&host)?;
        Ok((host, held))
    }

    pub(super) fn github_sign_in_for_up(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
        passed_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> anyhow::Result<Option<GithubSignIn>> {
        let Some(question) = self.github_sign_in_question(root, services_env, passed_env) else {
            return Ok(None);
        };
        let host = question.host()?;
        let held = question
            .held_for(&host)
            .context("up started nothing: it could not ask gh whether it holds a sign-in")?;
        match held {
            lane::HeldSignIn::Missing => anyhow::bail!(crate::up::missing_github_sign_in(&host)),
            lane::HeldSignIn::OnlyByTheLoginSession | lane::HeldSignIn::WithNobodyLoggedIn => {}
        }
        let mut checked = std::collections::BTreeSet::new();
        let mut login = None;
        for queue in self.issue_queues() {
            let Ok(repo) = (queue.repository)(root) else {
                continue;
            };
            if !checked.insert(repo.clone()) {
                continue;
            }
            let role = match lane::Roles::new(&question.gh, root, &repo)
                .signed_in(Some(&question.lanes_env))
            {
                Ok(role) => role,
                Err(error @ lane::Error::Tool(lane::ToolError::SignIn { .. })) => {
                    return Err(error.into());
                }
                Err(_) => continue,
            };
            if role.may == lane::May::OnlySuggest {
                anyhow::bail!(
                    "up needs write access for an issue lane. {}. Use `take` in a session to work on one issue.",
                    role.why
                );
            }
            login = Some(role.login);
        }
        if question.gh.token_command.is_some() {
            let login = match login.filter(|login| !login.is_empty()) {
                Some(login) => login,
                None => question.gh.impatient().signed_in_login(root).context(
                    "up started nothing: it could not identify the factory's GitHub sign-in",
                )?,
            };
            return Ok(Some(GithubSignIn::GithubLogin(login)));
        }
        Ok((held == lane::HeldSignIn::OnlyByTheLoginSession)
            .then(|| GithubSignIn::SignInLostAtReboot(SignInLostAtReboot::of(&host))))
    }

    pub(super) fn open_run_loses_its_sign_in_at_reboot(
        &self,
        os: &dyn Os,
        store: &store::Store,
        root: &Path,
        limit: Duration,
    ) -> Option<SignInLostAtReboot> {
        let env_of_the_run = || {
            let keeper = crate::up::keeper_of(store.id_if_a_run_is_open().ok()??).ok()?;
            os.service_env(&keeper).ok()?
        };
        let question = self.github_sign_in_question(
            root,
            || os.environment().unwrap_or_default(),
            || env_of_the_run().unwrap_or_else(|| self.passed_env()),
        )?;
        let why = match crate::status::within(limit, move || question.lost_at_reboot()) {
            Some(Ok(lost)) => return lost,
            Some(Err(error)) => error.to_string(),
            None => format!("gh gave no answer within {limit:?}"),
        };
        tracing::warn!(
            name: "status.sign_in_after_a_reboot_unknown",
            why,
            "status.sign_in_after_a_reboot_unknown"
        );
        None
    }

    pub(super) fn worker_sign_ins(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> Vec<(lane::Plan, lane::WorkerSignIn)> {
        let mut lanes_env = services_env();
        lanes_env.retain(|name, _| lane::CLAUDE_SIGN_IN_ENV.contains(&name.as_str()));
        lanes_env.extend(self.passed_env());
        let workers = std::iter::once(&*self.worker).chain(self.named_workers.values());
        let by_plan: BTreeMap<lane::Plan, _> = workers
            .filter_map(|worker| Some((worker.plan()?, worker)))
            .collect();
        by_plan
            .into_iter()
            .filter_map(|(plan, worker)| Some((plan, worker.sign_in(root, &lanes_env)?)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use test_services::Scripted;

    use super::Factory;
    use crate::factory::up::tests::{open_run, up_of};
    use crate::up::Starting;

    #[test]
    fn a_required_program_in_a_folder_added_to_the_path_of_every_job_is_found_there() {
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("tools");
        os::write_program(tools.join("fake-tool"), "#!/bin/sh\n").unwrap();
        let factory = Factory::new("f")
            .env("PATH", "/no-tool-here")
            .requires("fake-tool");
        let os = test_services::Scripted::new();
        let refused = |os: &dyn os::Os| factory.unrunnable_whatever_the_worker(os, Starting::Lane);
        assert!(refused(&os).unwrap().contains("(/no-tool-here)"));
        os.add_to_every_path(&tools);
        assert_eq!(refused(&os), None);
    }

    #[test]
    fn the_default_worker_is_required_once_a_kind_has_a_program_and_a_named_worker_never_is() {
        fn nothing(_: &mut lane::Cx<'_>, _: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
            Ok(lane::Outcome::finished(String::new()))
        }
        let factory = || Factory::new("f").named_worker("writer", lane::Codex::new("example"));
        let works = || factory().program("unit", nothing);
        assert!(factory().required_programs().is_empty());
        assert_eq!(works().required_programs(), ["claude"]);
        let declared = works().requires("claude").requires("python3");
        assert_eq!(declared.required_programs(), ["claude", "python3"]);
        let by_codex = works().worker(lane::Codex::new("example"));
        assert_eq!(by_codex.required_programs(), ["codex"]);
    }

    #[test]
    fn up_and_its_dry_run_name_a_sign_in_that_ends_before_the_run_stops_or_within_a_week() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let factory = Factory::new("f").env("PATH", &format!("{}:/usr/bin:/bin", bin.display()));
        let said = |answer: &str, words: &[&str]| {
            let program =
                format!("#!/bin/sh\n[ \"$*\" = 'auth status --json' ] && echo '{answer}'\n");
            os::write_program(bin.join("claude"), program).unwrap();
            up_of(&factory, &Scripted::new(), dir.path(), words).unwrap()
        };
        let ends_on = |day: u32| {
            format!(r#"{{"loggedIn":true,"loginExpiresAt":"1970-01-{day:02}T00:00:00.000Z"}}"#)
        };
        for words in [
            &["--dry-run", "--lanes", "1"][..],
            &["--dry-run", "--lanes", "1", "--until", "100h"],
            &["--lanes", "1"],
            &["--dry-run"],
        ] {
            let warned = said(&ends_on(4), words);
            assert!(
                warned.contains("the sign-in of claude ends at 19")
                    && warned.contains("claude auth login"),
                "{words:?}: {warned}"
            );
        }
        let out = said(r#"{"loggedIn":false}"#, &["--dry-run"]);
        assert!(out.contains("claude is not signed in"), "{out}");
        for (answer, words) in [
            (ends_on(4), &["--dry-run", "--until", "48h"][..]),
            (ends_on(9), &["--dry-run"]),
            (String::from(r#"{"loggedIn":true}"#), &["--dry-run"]),
            (String::from("no such command"), &["--dry-run"]),
        ] {
            let quiet = said(&answer, words);
            assert!(!quiet.contains("claude"), "{answer} {words:?}: {quiet}");
        }
        assert!(!said(&ends_on(4), &["--until", "48h"]).contains("claude"));
        assert!(
            !said(&ends_on(4), &["--dry-run"]).contains("claude"),
            "a dry run without --until reads the open run's stop time"
        );
        assert!(said(&ends_on(4), &["--dry-run", "--until", "none"]).contains("claude"));
    }

    const QUEUE: lane::IssueQueue = lane::IssueQueue {
        kind: "k",
        label: "l",
        repository: |_| Ok(String::from("o/r")),
        prerequisites: None,
        holds: None,
    };

    fn scripted_gh(dir: &std::path::Path) -> lane::Gh {
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(git.success());
        let program = dir.join("gh");
        os::write_program(
            &program,
            r#"#!/bin/sh
test -n "$GH_TOKEN" || exit 1
test "$1 $2" = "auth token" && exit 0
test "$1 $2" = "api graphql" || exit 1
case "$GH_TOKEN" in
    expired) echo 'gh: Bad credentials (HTTP 401)' >&2; exit 1 ;;
    offline) echo 'error connecting to api.github.com' >&2; exit 1 ;;
    limited) echo 'GraphQL: API rate limit exceeded' >&2; exit 1 ;;
    unknown) role=UNKNOWN ;;
    reader) role=READ ;;
    *) role=WRITE ;;
esac
printf '{"data":{"viewer":{"login":"keeper"},"repository":{"viewerPermission":"%s"}}}\n' "$role"
"#,
        )
        .unwrap();
        let mut gh = lane::Gh::on(crate::SystemClock);
        gh.program = program;
        gh.backoff.file = Some(dir.join("github.json"));
        gh
    }

    #[test]
    fn up_and_its_dry_run_name_the_factorys_writer_with_or_without_an_issue_queue() {
        for issues in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut gh = scripted_gh(dir.path());
            let command = dir.path().join("token");
            os::write_program(&command, "#!/bin/sh\necho synthetic-writer\n").unwrap();
            gh.token_command = Some(vec![command.display().to_string()]);
            let factory = Factory::new("f").gh(gh).needs_github_sign_in();
            let factory = if issues {
                factory.issue_lane("issues", QUEUE)
            } else {
                factory
            };
            let os = Scripted::new();
            if issues {
                os.set_environment([(String::from("GH_TOKEN"), String::from("reader"))].into());
            }
            for args in [&["--lanes", "1", "--dry-run"][..], &["--lanes", "1"]] {
                let text = up_of(&factory, &os, dir.path(), args).unwrap();
                assert!(text.contains("wf writes on GitHub as keeper"), "{text}");
                assert!(!text.contains("synthetic-writer"), "{text}");
            }
            os::write_program(&command, "#!/bin/sh\necho expired\n").unwrap();
            let refused = up_of(&factory, &os, dir.path(), &["--dry-run"]).unwrap_err();
            assert!(refused.contains("sign-in"), "{refused}");
        }
    }

    #[test]
    fn up_starts_an_issue_lane_when_signed_in_but_github_cannot_confirm_write_access() {
        for token in ["offline", "limited", "unknown"] {
            let dir = tempfile::tempdir().unwrap();
            let factory = Factory::new("f")
                .gh(scripted_gh(dir.path()))
                .issue_lane("issues", QUEUE)
                .env("GH_TOKEN", token);
            let os = Scripted::new();
            for args in [
                &["--kind", "issues=1", "--dry-run"][..],
                &["--kind", "issues=1"],
            ] {
                up_of(&factory, &os, dir.path(), args).unwrap_or_else(|why| {
                    panic!("{token} {args:?}: let the lane wait for GitHub: {why}")
                });
            }
            assert_eq!(open_run(dir.path()).unwrap().lanes, 1);
            let calls = lane::read_github(&dir.path().join("github.json"));
            assert_eq!(calls.last.is_some(), token == "limited");
        }
    }

    #[test]
    fn up_skips_only_the_issue_queue_that_cannot_name_its_repository() {
        let dir = tempfile::tempdir().unwrap();
        let unnamed = lane::IssueQueue {
            repository: |_| Err(String::from("origin names no GitHub repository")),
            ..QUEUE
        };
        let factory = Factory::new("f")
            .gh(scripted_gh(dir.path()))
            .issue_lane("local", unnamed)
            .env("GH_TOKEN", "reader");
        let args = ["--kind", "local=1", "--dry-run"];
        let dry_run = |factory: &Factory| up_of(factory, &Scripted::new(), dir.path(), &args);
        dry_run(&factory).expect("skip the permission check when the repository is unknown");
        let refused = dry_run(&factory.issue_lane("issues", QUEUE)).unwrap_err();
        assert!(
            refused.contains("o/r") && refused.contains("`take`"),
            "{refused}"
        );
    }

    #[test]
    fn an_issue_lane_or_pull_request_landing_needs_the_sign_in_the_lanes_will_have() {
        let dir = tempfile::tempdir().unwrap();
        let gh = scripted_gh(dir.path());
        let plain = || Factory::new("f").gh(gh.clone());
        let missing = |factory: &Factory, token: Option<&str>| {
            let services = token.map(|token| (String::from("GH_TOKEN"), token.to_owned()));
            factory
                .github_sign_in_for_up(
                    dir.path(),
                    || services.into_iter().collect(),
                    || factory.passed_env(),
                )
                .map(|lost| assert_eq!(lost, None))
                .err()
                .map(|refused| refused.to_string())
        };
        assert_eq!(missing(&plain(), None), None);
        let issues = plain().issue_lane("issues", QUEUE);
        let refused = missing(&issues, Some("reader")).unwrap();
        assert!(
            refused.contains("cannot push")
                && refused.contains("o/r")
                && refused.contains("`take`"),
            "{refused}"
        );
        let refused = up_of(
            &plain()
                .issue_lane("issues", QUEUE)
                .env("GH_TOKEN", "reader"),
            &Scripted::new(),
            dir.path(),
            &["--dry-run"],
        )
        .unwrap_err();
        assert!(
            refused.contains("write access") && refused.contains("`take`"),
            "{refused}"
        );
        assert_eq!(
            missing(&plain().needs_github_sign_in(), Some("reader")),
            None
        );
        for factory in [
            issues,
            plain().pull_requests(jiff::SignedDuration::from_mins(1)),
            plain().needs_github_sign_in(),
        ] {
            let refused = missing(&factory, None).unwrap();
            assert!(
                refused.contains("gh auth login --hostname github.com"),
                "{refused}"
            );
            assert_eq!(missing(&factory, Some("from-the-services")), None);
            let given = factory.env("GH_TOKEN", "from-the-factory");
            assert_eq!(missing(&given, None), None);
        }
    }
}
