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

    pub(super) fn env_of_its_jobs(&self, os: &dyn Os) -> BTreeMap<String, String> {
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
        let old_git = crate::up::git_the_jobs_get(&env).and_then(crate::up::GitTooOldForLanes::of);
        let refusals: Vec<String> = required
            .iter()
            .copied()
            .chain(asks_gh.then_some(&*gh))
            .filter_map(|program| crate::up::unrunnable_requirement(starting, program, path))
            .chain(old_git.map(|old| old.refuses(starting)))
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

    pub(super) fn check_branch_rules(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
        keeps_stack_lander: bool,
        signs_commits: bool,
    ) -> anyhow::Result<Vec<String>> {
        use lane::branch_rules::LandsBy;

        if self.fork.is_some() {
            return Ok(Vec::new());
        }
        let way = if let Some((_, status)) = &self.stack_lander {
            LandsBy::Stack {
                status,
                kept_here: keeps_stack_lander,
            }
        } else if let Some(method) = self.merge_method {
            LandsBy::PullRequest(method)
        } else if self.pull_requests_every.is_some() || self.programs.kinds().next().is_some() {
            LandsBy::Undeclared
        } else {
            return Ok(Vec::new());
        };
        let question = self.sign_in_question_with(root, services_env(), self.passed_env());
        way.check(
            &self.gh,
            &self.repo(root.to_owned()),
            &question.lanes_env,
            signs_commits,
        )
        .map_err(anyhow::Error::msg)
    }

    pub(super) fn github_words_warning(&self) -> Option<String> {
        let factory = self.gh.token_command.is_some();
        let session = self.session_token_command.is_some();
        if !factory && !session {
            return None;
        }
        let (words, effect) = match self.gh.words_from {
            lane::WordsFrom::SignedInAccount => (
                "issue text and comments",
                "With SignedInAccount, wf may hold your issues or omit your comments if you use another account.",
            ),
            lane::WordsFrom::Nobody => (
                "issue text",
                "With WordsFrom::Nobody, wf skips all comments and may hold issues you write under another account.",
            ),
            _ => return None,
        };
        let lane = if factory {
            "the factory token's account"
        } else {
            "the usual gh account"
        };
        let tool = if session {
            "the session token's account"
        } else {
            "the usual gh account"
        };
        Some(format!(
            "warning: lanes trust {words} from {lane}. A unit's github_read trusts {words} from {tool}. {effect} To include your account, set Gh::words_from to WordsFrom::SignedInAccountAnd(&[\"your-login\"]) or use WhoCanPush to trust repository writers."
        ))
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
    fn up_explains_whose_github_text_is_trusted_when_either_sign_in_changes() {
        use lane::WordsFrom::{Everyone, Nobody, SignedInAccount, SignedInAccountAnd, WhoCanPush};

        for (from, writer, reader, warns) in [
            (SignedInAccount, true, false, true),
            (SignedInAccount, false, true, true),
            (SignedInAccount, true, true, true),
            (Nobody, false, true, true),
            (Nobody, true, true, true),
            (SignedInAccount, false, false, false),
            (SignedInAccountAnd(&["operator"]), true, true, false),
            (WhoCanPush, false, true, false),
            (Everyone, true, false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut gh = scripted_gh(dir.path());
            gh.words_from = from;
            gh.token_command = writer.then(|| vec!["echo".into(), "synthetic-writer".into()]);
            let mut factory = Factory::new("f").gh(gh);
            factory.session_token_command = reader.then(|| vec!["false".into()]);
            let os = Scripted::new();
            for args in [&["--lanes", "1", "--dry-run"][..], &["--lanes", "1"]] {
                let text = up_of(&factory, &os, dir.path(), args).unwrap();
                assert_eq!(
                    text.contains("SignedInAccountAnd"),
                    warns,
                    "explain how to trust the operator only for sign-in dependent text: {from:?} {args:?} {text}"
                );
                if warns {
                    let (lanes, tool) = text.split_once("github_read")
                        .expect("explain which account a unit's github_read trusts separately from the lanes");
                    assert!(
                        lanes.contains("issue text") && tool.contains("issue text"),
                        "{text}"
                    );
                    assert_eq!(lanes.contains("factory token"), writer, "{text}");
                    assert_eq!(tool.contains("session token"), reader, "{text}");
                    assert_eq!(text.contains("all comments"), from == Nobody, "{text}");
                }
            }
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

#[cfg(test)]
mod branch_rules {
    use std::path::Path;

    use lane::{Gh, MergeMethod, RunCheck};
    use test_services::Scripted;

    use super::super::in_flight::tests::{makes_the_state_impossible_to_copy, on_the_runs};
    use super::super::up::tests::{asks_no_worker, open_run, operator_services, up_of};
    use super::Factory;

    fn checkout(url: &str, rules: &str) -> (tempfile::TempDir, Factory) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT);
        git.run(root, &["init", "-q"]).unwrap();
        git.run(root, &["remote", "add", "project", url]).unwrap();
        let program = root.join("gh");
        os::write_program(
            &program,
            r#"#!/bin/sh
echo "$1 $2" >> calls
test "$GH_TOKEN" = service || exit 1
case "$1 $2" in
    "auth token") exit 0 ;;
    "api repos/o/r/rules/branches/release%2Fnext")
        test "$5 $6" = "--paginate --slurp" || exit 1
        echo '['
        cat rules || exit 1
        if test -f next; then
            echo ','
            cat next || exit 1
        fi
        echo ']' ;;
    "api repos/o/r/rulesets/7") echo '{"current_user_can_bypass":"always"}' ;;
    "api repos/o/r/rulesets/8") echo '{"current_user_can_bypass":"pull_requests_only"}' ;;
    "api repos/o/r/rulesets/9") echo '{"current_user_can_bypass":"never"}' ;;
    "api repos/o/r/branches/release%2Fnext/protection")
        if test -f protection; then cat protection; exit; fi
        cat protection-error >&2
        exit 1 ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        std::fs::write(root.join("rules"), rules).unwrap();
        std::fs::write(
            root.join("protection-error"),
            "gh: Branch not protected (HTTP 404)\n",
        )
        .unwrap();
        let factory = for_checkout(root);
        (dir, factory)
    }

    fn for_checkout(root: &Path) -> Factory {
        asks_no_worker()
            .gh(Gh {
                program: root.join("gh"),
                ..Gh::on(crate::SystemClock)
            })
            .env("GH_TOKEN", "service")
            .remote("project", "release/next")
    }

    fn stack(rules: &str) -> (tempfile::TempDir, Factory) {
        let (dir, factory) = checkout("https://github.com/o/r.git", rules);
        (
            dir,
            factory.stack_lander(
                RunCheck::posts_status("o/r", "ci/gate", "passed"),
                "ci/gate",
            ),
        )
    }

    fn calls(root: &Path) -> String {
        std::fs::read_to_string(root.join("calls")).unwrap()
    }

    const BOTH: [&[&str]; 2] = [&["--lanes", "1", "--dry-run"], &["--lanes", "1"]];
    const KEEP: [&[&str]; 2] = [
        &["--lanes", "1", "--stack-lander", "--dry-run"],
        &["--lanes", "1", "--stack-lander"],
    ];

    #[test]
    fn up_and_its_preview_read_the_target_once_and_start_nothing_when_a_push_cannot_land() {
        for (rules, why, fix) in [
            (
                r#"[{"type":"pull_request"}]"#,
                "pull_request",
                "Merges::Factory",
            ),
            (
                r#"[{"type":"required_linear_history"}]"#,
                "required_linear_history",
                "MergeMethod::Squash",
            ),
            (
                r#"[{"type":"required_signatures"}]"#,
                "unsigned",
                "Merges::Project",
            ),
            (
                r#"[{"type":"required_status_checks","parameters":{"required_status_checks":[{"context":"ci/gate"},{"context":"other"}]}}]"#,
                "other",
                ".stack_lander(",
            ),
        ] {
            let (dir, factory) = stack(rules);
            let os = Scripted::new();
            for words in KEEP {
                let refused = up_of(&factory, &os, dir.path(), words).unwrap_err();
                for part in ["o/r", "release/next", why, fix] {
                    assert!(refused.contains(part), "{part} missing from {refused}");
                }
            }
            assert_eq!(calls(dir.path()).matches("rules/branches/").count(), 2);
            assert!(os.starts().is_empty());
            assert!(!dir.path().join("state").exists());
        }
    }

    #[test]
    fn required_signatures_let_up_land_the_commits_an_operator_signs() {
        let rules = r#"[{"type":"required_signatures"}]"#;
        for sign in [true, false] {
            let (dir, factory) = stack(rules);
            let root = dir.path();
            let signer = root.join("signer");
            os::write_program(
                &signer,
                "#!/bin/sh\ncat > /dev/null\necho '[GNUPG:] SIG_CREATED ' >&2\necho synthetic\n",
            )
            .unwrap();
            let git = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT);
            for (key, value) in [
                ("user.name", "Operator"),
                ("user.email", "operator@example.test"),
                ("gpg.program", signer.to_str().unwrap()),
                ("commit.gpgsign", if sign { "true" } else { "false" }),
            ] {
                git.run(root, &["config", key, value]).unwrap();
            }
            let base = ["commit", "--no-gpg-sign", "--allow-empty", "-qm", "base"];
            git.run(root, &base).unwrap();
            let factory = factory.commits_as_operator(false);
            let said = up_of(&factory, &operator_services(), root, KEEP[0]);
            if sign {
                let said = said.unwrap();
                assert!(said.contains("wf signs the ones it makes"), "{said}");
            } else {
                let why = said.unwrap_err();
                assert!(why.contains("the unsigned commits wf makes"), "{why}");
            }
        }
    }

    #[test]
    fn a_rule_on_a_later_page_can_stop_the_stack_lander() {
        let (dir, factory) = stack(r#"[{"type":"future_rule"}]"#);
        std::fs::write(dir.path().join("next"), r#"[{"type":"pull_request"}]"#).unwrap();
        let os = Scripted::new();
        for words in KEEP {
            let why = up_of(&factory, &os, dir.path(), words).unwrap_err();
            assert!(
                why.contains("future_rule") && why.contains("pull_request"),
                "{why}"
            );
        }
        assert!(os.starts().is_empty());
    }

    #[test]
    fn only_the_machine_keeping_the_stack_lander_needs_the_bypass() {
        let rules = r#"[{"type":"pull_request","ruleset_id":9}]"#;
        for flag in [None, Some("--stack-lander=false")] {
            let (dir, factory) = stack(rules);
            let os = Scripted::new();
            for words in BOTH {
                let mut words = words.to_vec();
                words.extend(flag);
                let said = up_of(&factory, &os, dir.path(), &words).unwrap();
                assert!(
                    said.contains("pull_request")
                        && said.contains("account on the machine that keeps the stack lander"),
                    "{said}"
                );
            }
            assert!(!open_run(dir.path()).unwrap().stack_lander);
            assert!(!calls(dir.path()).contains("rulesets/9"));
            let why = up_of(&factory, &os, dir.path(), &["--stack-lander"]).unwrap_err();
            assert!(why.contains("pull_request"), "{why}");
            assert!(!open_run(dir.path()).unwrap().stack_lander);
        }
    }

    #[test]
    fn an_inherited_stack_lander_needs_a_bypass_unless_overridden() {
        let (dir, factory) = stack("[]");
        let os = Scripted::new();
        up_of(&factory, &os, dir.path(), KEEP[1]).unwrap();
        std::fs::write(
            dir.path().join("rules"),
            r#"[{"type":"pull_request","ruleset_id":9}]"#,
        )
        .unwrap();
        for like_last in [false, true] {
            let mut words = Vec::new();
            if like_last {
                on_the_runs(dir.path(), |runs| {
                    let run = runs.open_run().unwrap().unwrap();
                    assert!(runs.close(&run, || jiff::Timestamp::UNIX_EPOCH).unwrap());
                });
                words.push("--like-last");
            }
            for dry_run in [Some("--dry-run"), None] {
                let mut args = words.clone();
                args.extend(dry_run);
                let why = up_of(&factory, &os, dir.path(), &args).unwrap_err();
                assert!(why.contains("pull_request"), "{why}");
            }
            words.extend(["--dry-run", "--stack-lander=false"]);
            let said = up_of(&factory, &os, dir.path(), &words).unwrap();
            assert!(said.contains("pull_request"), "{said}");
        }
    }

    #[test]
    fn hand_back_still_checks_the_open_runs_stack_lander_when_the_preview_fails() {
        let (dir, factory) = stack("[]");
        let os = Scripted::new();
        up_of(&factory, &os, dir.path(), KEEP[1]).unwrap();
        makes_the_state_impossible_to_copy(dir.path());
        std::fs::write(dir.path().join("rules"), r#"[{"type":"pull_request"}]"#).unwrap();
        let why = up_of(&factory, &os, dir.path(), &["--hand-back"]).unwrap_err();
        assert!(why.contains("pull_request"), "{why}");
    }

    #[test]
    fn hand_back_checks_the_stack_lander_before_migrating_an_older_run_it_cannot_preview() {
        let (dir, factory) = stack(r#"[{"type":"pull_request"}]"#);
        let os = Scripted::new();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let live = state.join(crate::commands::DATABASE_FILE);
        store::create_as_of(&live, uuid::Uuid::from_u128(7), "run_stack_lander").unwrap();
        rusqlite::Connection::open(&live)
            .unwrap()
            .execute_batch(
                "INSERT INTO run (started_at, upped_at, lanes, grace_ms, stack_lander)
                 VALUES (0, 0, 1, 0, 1)",
            )
            .unwrap();
        makes_the_state_impossible_to_copy(dir.path());
        let before = store::identify(&live).unwrap();
        let up = |words: &[&str]| up_of(&factory, &os, dir.path(), words);
        let failed = up(&[]).unwrap_err();
        assert!(failed.contains(crate::up::PREVIEW_FAILED), "{failed}");
        let refused = up(&["--hand-back"]).unwrap_err();
        assert!(refused.contains("pull_request"), "{refused}");
        assert_eq!(store::identify(&live).unwrap(), before);
        assert!(os.starts().is_empty());

        std::fs::write(dir.path().join("rules"), "[]").unwrap();
        up(&["--hand-back"]).unwrap();
        assert_eq!(
            store::identify(&live).unwrap().schema,
            store::SCHEMA_VERSION
        );
        assert!(open_run(dir.path()).unwrap().stack_lander);
    }

    #[test]
    fn allowed_methods_are_compared_with_the_programs_method_and_reviews_are_conditions() {
        let rules = r#"[{"type":"pull_request","parameters":{"allowed_merge_methods":["rebase"],"required_approving_review_count":2,"require_code_owner_review":true}}]"#;
        for method in [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase] {
            let (dir, factory) = checkout("https://github.com/o/r", rules);
            let factory = factory.checks_merge_method(method);
            let result = up_of(&factory, &Scripted::new(), dir.path(), BOTH[0]);
            if method == MergeMethod::Rebase {
                let said = result.unwrap();
                assert!(
                    said.contains("2 approving review") && said.contains("code owner"),
                    "{said}"
                );
            } else {
                let why = result.unwrap_err();
                assert!(
                    why.contains(".checks_merge_method(MergeMethod::Rebase)"),
                    "{why}"
                );
            }
        }
    }

    const LINEAR_REBASE_ONLY: &str = r#"[{"type":"required_linear_history"},{"type":"pull_request","parameters":{"allowed_merge_methods":["rebase"]}}]"#;

    fn both_rules_recommend_rebase(why: &str, fix: &str) {
        assert!(
            !why.contains("MergeMethod::Squash"),
            "recommend only rebase: {why}"
        );
        for rule in ["required_linear_history", "allowed_merge_methods"] {
            assert!(
                why.lines()
                    .any(|line| line.contains(rule) && line.contains(fix)),
                "recommend {fix} for {rule}: {why}"
            );
        }
    }

    #[test]
    fn the_stack_lander_is_told_to_use_a_method_that_fits_both_rules() {
        let (dir, factory) = stack(LINEAR_REBASE_ONLY);
        let why = up_of(&factory, &Scripted::new(), dir.path(), KEEP[0]).unwrap_err();
        assert!(why.contains("Merges::Factory"), "{why}");
        both_rules_recommend_rebase(&why, "MergeMethod::Rebase");
    }

    #[test]
    fn only_rules_without_a_bypass_limit_the_recommendation_across_pages() {
        let (dir, factory) = checkout(
            "https://github.com/o/r",
            r#"[{"type":"pull_request","parameters":{"allowed_merge_methods":["squash","rebase"]}},{"type":"required_signatures","ruleset_id":7}]"#,
        );
        std::fs::write(
            dir.path().join("next"),
            r#"[{"type":"pull_request","parameters":{"allowed_merge_methods":["rebase","merge"]}}]"#,
        ).unwrap();
        let factory = factory.checks_merge_method(MergeMethod::Merge);
        let why = up_of(&factory, &Scripted::new(), dir.path(), BOTH[0]).unwrap_err();
        assert!(
            why.contains(".checks_merge_method(MergeMethod::Rebase)"),
            "{why}"
        );
    }

    #[test]
    fn changing_the_declared_method_as_told_allows_up() {
        for (rules, method, fix) in [
            (
                LINEAR_REBASE_ONLY,
                MergeMethod::Merge,
                Some(MergeMethod::Rebase),
            ),
            (
                r#"[{"type":"pull_request","parameters":{"allowed_merge_methods":["merge"]}},{"type":"required_linear_history"}]"#,
                MergeMethod::Merge,
                None,
            ),
            (
                r#"[{"type":"required_signatures"},{"type":"pull_request","parameters":{"allowed_merge_methods":["rebase"]}}]"#,
                MergeMethod::Squash,
                None,
            ),
            (
                r#"[{"type":"required_linear_history"}]"#,
                MergeMethod::Merge,
                Some(MergeMethod::Squash),
            ),
            (
                r#"[{"type":"required_signatures"}]"#,
                MergeMethod::Merge,
                None,
            ),
            (
                r#"[{"type":"required_signatures"}]"#,
                MergeMethod::Rebase,
                None,
            ),
            (
                r#"[{"type":"pull_request","parameters":{"allowed_merge_methods":[]}}]"#,
                MergeMethod::Merge,
                None,
            ),
        ] {
            let (dir, factory) = checkout("https://github.com/o/r", rules);
            let factory = factory.pull_requests(jiff::SignedDuration::from_mins(1));
            let os = Scripted::new();
            let run = |factory: &Factory| up_of(factory, &os, dir.path(), BOTH[1]);
            let original = factory.checks_merge_method(method);
            let why = run(&original).unwrap_err();
            assert!(os.starts().is_empty());
            let fixed = match fix {
                Some(fit) => {
                    let call = format!(".checks_merge_method(MergeMethod::{fit:?})");
                    assert!(why.contains(&call), "{why}");
                    if rules == LINEAR_REBASE_ONLY {
                        both_rules_recommend_rebase(&why, &call);
                    }
                    original.checks_merge_method(fit)
                }
                None => {
                    assert!(
                        why.contains("Remove .checks_merge_method(...)")
                            && !why.contains(".checks_merge_method(MergeMethod::")
                            && why.contains("Merges::Project"),
                        "{why}"
                    );
                    for_checkout(dir.path()).pull_requests(jiff::SignedDuration::from_mins(1))
                }
            };
            run(&fixed).unwrap();
        }
    }

    #[test]
    fn a_bypass_is_per_ruleset_and_a_pull_request_bypass_does_not_allow_a_stack_push() {
        let (dir, factory) = stack(
            r#"[{"type":"required_linear_history","ruleset_id":7},{"type":"pull_request","ruleset_id":7}]"#,
        );
        let said = up_of(&factory, &Scripted::new(), dir.path(), KEEP[1]).unwrap();
        assert!(
            said.contains("bypasses") && said.contains("required_linear_history"),
            "{said}"
        );
        assert_eq!(calls(dir.path()).matches("rulesets/7").count(), 1);
        let (dir, factory) = stack(
            r#"[{"type":"required_linear_history","ruleset_id":7},{"type":"required_signatures","ruleset_id":8}]"#,
        );
        let why = up_of(&factory, &Scripted::new(), dir.path(), KEEP[1]).unwrap_err();
        assert!(
            why.contains("bypasses") && why.contains("unsigned"),
            "{why}"
        );
    }

    #[test]
    fn the_pull_request_bypass_applies_to_merges_and_classic_protection_is_reported_separately() {
        let (dir, factory) = checkout(
            "https://github.com/o/r",
            r#"[{"type":"required_linear_history","ruleset_id":8}]"#,
        );
        std::fs::write(
            dir.path().join("protection"),
            r#"{"required_status_checks":{"contexts":["ci/test"]}}"#,
        )
        .unwrap();
        let said = up_of(
            &factory.checks_merge_method(MergeMethod::Merge),
            &Scripted::new(),
            dir.path(),
            BOTH[0],
        )
        .unwrap();
        for part in ["bypasses", "classic branch protection", "ci/test"] {
            assert!(said.contains(part), "{part} missing from {said}");
        }
    }

    #[test]
    fn a_program_that_chooses_its_method_later_is_told_which_methods_fit() {
        let (dir, factory) = checkout(
            "https://github.com/o/r",
            r#"[{"type":"pull_request","parameters":{"allowed_merge_methods":["rebase"]}}]"#,
        );
        let said = up_of(
            &factory.pull_requests(jiff::SignedDuration::from_mins(1)),
            &Scripted::new(),
            dir.path(),
            BOTH[0],
        )
        .unwrap();
        assert!(
            said.contains("rebase") && said.contains(".checks_merge_method("),
            "{said}"
        );
    }

    #[test]
    fn unknown_rules_failures_and_unreadable_classic_protection_are_visible_without_blocking_up() {
        let (dir, factory) = stack(
            r#"[{"type":"future_rule"},{"type":"required_status_checks","parameters":{"required_status_checks":[{"context":"ci/gate"}]}}]"#,
        );
        std::fs::write(
            dir.path().join("protection-error"),
            "gh: Not Found (HTTP 404)\n",
        )
        .unwrap();
        let said = up_of(&factory, &Scripted::new(), dir.path(), BOTH[0]).unwrap();
        assert!(
            said.contains("future_rule")
                && said.contains("could not read classic branch protection")
                && said.contains("Not Found (HTTP 404)"),
            "{said}"
        );
        std::fs::remove_file(dir.path().join("rules")).unwrap();
        let said = up_of(&factory, &Scripted::new(), dir.path(), BOTH[1]).unwrap();
        assert!(
            said.contains("warning: could not read GitHub branch rules"),
            "{said}"
        );
    }

    #[test]
    fn an_unprotected_branch_needs_no_warning() {
        let (dir, factory) = stack("[]");
        for words in BOTH {
            let said = up_of(&factory, &Scripted::new(), dir.path(), words).unwrap();
            assert!(
                !said.contains("branch rules") && !said.contains("classic branch protection"),
                "{said}"
            );
        }
        assert_eq!(calls(dir.path()).matches("/protection").count(), 2);
    }

    #[test]
    fn a_plain_push_asks_only_about_a_github_destination() {
        for (url, github) in [("../remote", false), ("https://github.com/o/r", true)] {
            let (dir, factory) = checkout(
                url,
                r#"[{"type":"pull_request"},{"type":"required_signatures"}]"#,
            );
            let factory =
                factory.program("work", |_, _| Ok(lane::Outcome::finished(String::new())));
            for words in BOTH {
                let said = up_of(&factory, &Scripted::new(), dir.path(), words).unwrap();
                for part in [
                    "pull_request would refuse",
                    "required_signatures would refuse",
                    "cx.land(...)",
                    "cx.land_by_pull_request(...)",
                ] {
                    assert_eq!(said.contains(part), github, "{said}");
                }
            }
            assert_eq!(dir.path().join("calls").exists(), github);
        }
    }
}
