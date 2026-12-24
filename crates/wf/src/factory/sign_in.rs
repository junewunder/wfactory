use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;

use super::Factory;

impl Factory {
    pub(super) fn unrunnable_requirements(&self) -> Option<String> {
        let env = self.passed_env();
        let path = env.get("PATH").map(String::as_str);
        let gh = self.gh.program.to_string_lossy();
        let asks_gh = self.needs_github_sign_in && !self.requires.iter().any(|named| *named == gh);
        let refusals: Vec<String> = self
            .requires
            .iter()
            .map(String::as_str)
            .chain(asks_gh.then_some(&*gh))
            .filter_map(|command| crate::up::unrunnable_requirement(command, path))
            .collect();
        (!refusals.is_empty()).then(|| refusals.join("\n"))
    }

    pub(super) fn missing_github_sign_in(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> anyhow::Result<Option<String>> {
        if !self.needs_github_sign_in {
            return Ok(None);
        }
        let mut lanes_env = services_env();
        lanes_env.retain(|name, _| lane::SIGN_IN_ENV.contains(&name.as_str()));
        lanes_env.extend(self.passed_env());
        let host = self.gh.host_of(root, &self.remote)?;
        let signed_in = self
            .gh
            .holds_sign_in(root, &host, &lanes_env)
            .context("up started nothing: it could not ask gh whether it holds a sign-in")?;
        Ok((!signed_in).then(|| crate::up::missing_github_sign_in(&host)))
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
    use os::Scripted;

    use super::Factory;
    use crate::factory::up::tests::up_of;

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
            &["--dry-run"][..],
            &["--dry-run", "--until", "100h"],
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

    #[test]
    fn an_issue_lane_or_pull_request_landing_needs_the_sign_in_the_lanes_will_have() {
        let dir = tempfile::tempdir().unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(git.success());
        let program = dir.path().join("gh");
        os::write_program(&program, "#!/bin/sh\ntest -n \"$GH_TOKEN\"\n").unwrap();
        let plain = || {
            Factory::new("f").gh(lane::Gh {
                program: program.clone(),
                ..lane::Gh::on(crate::SystemClock)
            })
        };
        let missing = |factory: &Factory, token: Option<&str>| {
            let services = token.map(|token| (String::from("GH_TOKEN"), token.to_owned()));
            factory
                .missing_github_sign_in(dir.path(), || services.into_iter().collect())
                .unwrap()
        };
        assert_eq!(missing(&plain(), None), None);
        let queue = lane::IssueQueue {
            kind: "k",
            label: "l",
            repository: |_| Ok(String::from("o/r")),
            prerequisites: None,
            holds: None,
        };
        for factory in [
            plain().issue_lane("issues", queue),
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
