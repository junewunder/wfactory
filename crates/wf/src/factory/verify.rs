use std::collections::BTreeMap;
use std::panic::Location;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use repo_checks::References as Checkout;
use serde::Serialize;

use super::Factory;
use crate::output::{Output, Render};

type Caller = &'static Location<'static>;

#[derive(Default)]
pub(super) struct Places {
    pub(super) checks: Vec<(String, Caller)>,
    pub(super) jobs: BTreeMap<String, Caller>,
    pub(super) servers: BTreeMap<String, Caller>,
    pub(super) guards: BTreeMap<String, Caller>,
    landing: BTreeMap<(String, Vec<String>), Caller>,
}

impl Places {
    #[track_caller]
    pub(super) fn landing(&mut self, check: &lane::RunCheck) {
        self.landing.insert(
            (check.name.clone(), check.command.clone()),
            Location::caller(),
        );
    }
}

#[derive(Default, Serialize)]
struct Report {
    findings: Vec<String>,
    not_judged: usize,
}

impl Render for Report {
    fn human(&self) -> String {
        let mut lines = self.findings.clone();
        if self.not_judged > 0 {
            lines.push(format!("{} not judged", self.not_judged));
        } else if lines.is_empty() {
            lines.push(String::from("No missing references."));
        }
        lines.join("\n")
    }
}

impl Report {
    fn finding(&mut self, place: &str, why: &str) {
        self.findings
            .push(format!("{place}: {why}").replace(['\r', '\n'], " "));
    }

    fn command(&mut self, checkout: &Checkout, place: &str, command: &[String]) {
        match checkout.verify(command) {
            None => self.not_judged += 1,
            Some(missing) => {
                for why in missing {
                    self.finding(place, &why);
                }
            }
        }
    }

    fn glob(
        &mut self,
        checkout: &Checkout,
        place: &str,
        pattern: &str,
        folders: bool,
    ) -> anyhow::Result<()> {
        let matcher = lane::MayChange::new([pattern])?;
        let matches = |file: &str| {
            matcher.allows(file)
                || folders
                    && Path::new(file)
                        .ancestors()
                        .skip(1)
                        .filter_map(Path::to_str)
                        .any(|dir| !dir.is_empty() && matcher.allows(dir))
        };
        if !checkout.tracked().any(matches) {
            self.finding(place, &format!("{pattern:?} matches no file that git tracks. Write paths from the top of the repository."));
        }
        Ok(())
    }

    fn files(&mut self, factory: &Factory, checkout: &Checkout) -> anyhow::Result<()> {
        if let Err(why) = factory.refused_file() {
            self.findings.extend(why.lines().map(str::to_owned));
        }
        for file in factory.references_in_files() {
            let super::harness_file::ReferencesInFile {
                path,
                references,
                globs,
                mistakes,
            } = file;
            let place = |line, key: &str| format!("{}:{line}: {key}", path.display());
            for at in &references.commands {
                self.command(checkout, &place(at.line, &at.key), &at.command.words());
            }
            for glob in globs {
                self.glob(checkout, &place(glob.line, &glob.key), &glob.pattern, false)?;
            }
            for glob in &references.target_globs {
                self.glob(checkout, &place(glob.line, &glob.key), &glob.pattern, true)?;
            }
            for mistake in mistakes {
                self.finding(
                    &place(mistake.line, &mistake.key),
                    &format!("{}. {}", mistake.wrong, mistake.fix),
                );
            }
        }
        Ok(())
    }

    fn rust(&mut self, factory: &Factory, checkout: &Checkout) -> anyhow::Result<()> {
        let place = |at: Caller, kind: &str, name: &str| {
            format!("{}:{}: {kind} {name}", at.file(), at.line())
        };
        for (name, at) in &factory.places.checks {
            let here = place(at, "check", name);
            if let Some(check) = factory
                .owner_checks
                .iter()
                .find(|check| check.run.name == *name)
            {
                self.command(checkout, &here, &check.run.command);
                if let Some(fix) = check.fix() {
                    self.command(checkout, &place(at, "fix", &fix.run.name), &fix.run.command);
                }
                if let Some(lane::TellsReady::Command(command)) =
                    check.readiness().map(lane::Readiness::tells)
                {
                    self.command(checkout, &format!("{here} readiness"), command);
                }
                for pattern in check
                    .covered_patterns()
                    .unwrap_or_default()
                    .iter()
                    .chain(check.patterns_not_covered())
                {
                    self.glob(checkout, &here, pattern, false)?;
                }
            }
            if let Some(eye) = factory.checks_by_eye.iter().find(|eye| eye.name() == name) {
                for pattern in eye.covered_patterns() {
                    self.glob(checkout, &here, pattern, false)?;
                }
            }
        }
        let places = &factory.places;
        for check in factory.landing_checks() {
            let key = (check.name.clone(), check.command.clone());
            let here = place(places.landing[&key], "check", &check.name);
            self.command(checkout, &here, &check.command);
            if let Some(keyed) = &check.keyed {
                for pattern in keyed.patterns() {
                    self.glob(checkout, &here, pattern, false)?;
                }
            }
        }
        for job in &factory.owner_jobs {
            if let Some(at) = places.jobs.get(&job.name) {
                self.command(checkout, &place(at, "job", &job.name), &job.command);
            }
        }
        for server in &factory.dev_servers {
            let here = place(places.servers[server.name()], "dev server", server.name());
            self.command(checkout, &here, server.command());
        }
        for guard in factory.guards() {
            if let Some(at) = places.guards.get(&guard.name) {
                self.advice(
                    factory,
                    &place(at, "guard", &guard.name),
                    &guard.advice.instead,
                );
            }
        }
        Ok(())
    }

    fn advice(&mut self, factory: &Factory, place: &str, instead: &str) {
        for (tool, kind, field) in [
            ("run_check", "check", "check"),
            ("start_job", "job", "name"),
        ] {
            let prefix = format!("{tool} with {field} ");
            for rest in instead.split(&prefix).skip(1) {
                let Some(word) = rest.split_whitespace().next() else {
                    self.not_judged += 1;
                    continue;
                };
                let name = word
                    .trim_end_matches(['.', ',', ';'])
                    .trim_matches(['"', '\'', '`']);
                let exists = match kind {
                    "check" => {
                        name == lane::ALL_NEEDED
                            || factory
                                .owner_checks
                                .iter()
                                .any(|check| check.is_asked_for_by(name))
                    }
                    _ => {
                        factory.owner_jobs.iter().any(|job| job.name == name)
                            || factory
                                .owner_checks
                                .iter()
                                .any(|check| check.fix().is_some_and(|fix| fix.run.name == name))
                    }
                };
                if !exists {
                    self.finding(
                        place,
                        &format!("no {kind} named {name:?}. Name a {kind} this factory offers."),
                    );
                }
            }
        }
    }
}

impl Factory {
    pub(super) fn verify(&self, out: Output) -> anyhow::Result<ExitCode> {
        let top = crate::logging::git_toplevel().context("run verify in a git checkout")?;
        let checkout = Checkout::of(&top)?;
        let mut report = Report::default();
        report.files(self, &checkout)?;
        report.rust(self, &checkout)?;
        out.show(&report)?;
        Ok(if report.findings.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Checkout, Factory, Report};

    #[test]
    fn rust_findings_start_at_the_declarations_of_checks_jobs_and_guards() {
        let top = tempfile::tempdir().unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(top.path())
            .output()
            .unwrap();
        assert!(git.status.success(), "{git:?}");
        let checkout = Checkout::of(top.path()).unwrap();
        let run = lane::RunCheck {
            name: String::from("style"),
            command: ["just", "tidy"].map(String::from).into(),
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        };
        let job = lane::Run {
            name: String::from("build"),
            command: ["sh", "old.sh"].map(String::from).into(),
            ..lane::Run::from(&run)
        };
        let mut guard = crate::guard::that_only_a_person_allows(&["x"]);
        guard.name = String::from("heavy");
        guard.advice.instead =
            String::from("Call run_check with check style or start_job with name clean.");
        let style = lane::OwnerCheck::from(run).covers(["old/**"]).unwrap();
        let line = line!() + 1;
        let factory = Factory::new("x").owner_check(style);
        let job_line = line!() + 1;
        let factory = factory.checkout_job(job);
        let guard_line = line!() + 1;
        let factory = factory.guard(guard);
        let mut report = Report::default();
        report.rust(&factory, &checkout).unwrap();
        let findings = report.findings;
        assert_eq!(findings.len(), 4, "{findings:?}");
        for (at, who, missing) in [
            (line, "check style", "tidy"),
            (line, "check style", "old/**"),
            (job_line, "job build", "old.sh"),
            (guard_line, "guard heavy", "clean"),
        ] {
            let start = format!("{}:{at}: {who}", file!());
            assert!(
                findings
                    .iter()
                    .any(|told| told.starts_with(&start) && told.contains(missing)),
                "missing {start} {missing} in {findings:?}"
            );
        }
    }
}
