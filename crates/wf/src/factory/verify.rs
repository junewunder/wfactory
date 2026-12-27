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
    pub(super) script_folders: Vec<Caller>,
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

    fn path(&mut self, checkout: &Checkout, place: &str, path: &Path, folder: bool) {
        match checkout.has_path(path, folder) {
            None => self.not_judged += 1,
            Some(false) => {
                let kind = if folder {
                    "script tool folder"
                } else {
                    "lock file"
                };
                self.finding(place, &format!("no {kind} {path:?} in the checkout. Name the {kind} from the top of the repository."));
            }
            Some(true) => {}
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
            if let Some(at) = &references.tool_folder {
                self.path(checkout, &place(at.line, &at.key), &at.path, true);
            }
            for at in &references.locks {
                self.path(checkout, &place(at.line, &at.key), &at.path, false);
            }
            for glob in globs {
                self.glob(checkout, &place(glob.line, &glob.key), &glob.pattern, false)?;
            }
            for glob in &references.target_globs {
                self.glob(checkout, &place(glob.line, &glob.key), &glob.pattern, true)?;
            }
            for advice in &references.advice {
                let here = place(advice.line, &format!("guard {}", advice.guard));
                self.advice(factory, &here, &advice.text);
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

    fn readiness(&mut self, checkout: &Checkout, here: &str, ready: &lane::Readiness) {
        let place = format!("{here} readiness");
        match ready.tells() {
            lane::TellsReady::Command(command) => self.command(checkout, &place, command),
            lane::TellsReady::InstalledAsLocked { lock, .. } => {
                self.path(checkout, &place, Path::new(lock), false);
            }
        }
        if let lane::Remedy::Words(words) = ready.remedy() {
            let Some(line) = remedy_command(words) else {
                self.not_judged += 1;
                return;
            };
            let command = harness_file::Command::Shell(line.to_owned());
            self.command(checkout, &format!("{here} remedy"), &command.words());
        }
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
                if let Some(targets) = check.listed_targets() {
                    let here = format!("{here} targets");
                    match targets.rule() {
                        lane::TargetRule::Matching(pattern) => {
                            self.glob(checkout, &here, pattern, true)?;
                        }
                        lane::TargetRule::PrintedBy(command) => {
                            self.command(checkout, &here, command);
                        }
                    }
                }
                if let Some(fix) = check.fix() {
                    self.command(checkout, &place(at, "fix", &fix.run.name), &fix.run.command);
                }
                if let Some(ready) = check.readiness() {
                    self.readiness(checkout, &here, ready);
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
        for (folder, at) in factory.script_folders.iter().zip(&places.script_folders) {
            let here = format!("{}:{}: script_tools", at.file(), at.line());
            self.path(checkout, &here, folder, true);
        }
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
        let words: Vec<_> = instead
            .split_inclusive(|c: char| {
                c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';' | '/' | '[' | ']')
            })
            .map(str::trim)
            .filter(|word| !advice_word(word).is_empty())
            .collect();
        let mut unclear = false;
        for (at, word) in words.iter().enumerate() {
            let (kind, field) = match advice_word(word) {
                "run_check" => ("check", "check"),
                "start_job" => ("job", "name"),
                _ => continue,
            };
            let Some(name) = advised_name(&words[..at], &words[at + 1..], kind, field) else {
                unclear = true;
                continue;
            };
            let held = factory.held_back();
            let exists = match kind {
                "check" => {
                    name == lane::ALL_NEEDED
                        || held.is_some_and(|file| file.names_check(name))
                        || factory
                            .owner_checks
                            .iter()
                            .any(|check| check.is_asked_for_by(name))
                }
                _ => {
                    held.is_some_and(|file| file.names_job(name))
                        || factory.owner_jobs.iter().any(|job| job.name == name)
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
        if unclear {
            self.not_judged += 1;
        }
    }
}

fn remedy_command(words: &str) -> Option<&str> {
    let quoted = words.strip_prefix("Run ").unwrap_or(words);
    if let Some(line) = quoted.strip_prefix('`') {
        return line.trim_end_matches('.').strip_suffix('`');
    }
    let prose = words.split_whitespace().any(|word| {
        word.ends_with([',', '.', ':', '!', '?']) || matches!(word, "then" | "and" | "or")
    });
    (!prose).then_some(words)
}

fn advice_word(word: &str) -> &str {
    word.trim_matches([
        '.', ':', '!', '?', '"', '\'', '`', '(', ')', ',', ';', '/', '[', ']',
    ])
}

fn advised_name<'a>(
    before: &[&'a str],
    after: &[&'a str],
    kind: &str,
    field: &str,
) -> Option<&'a str> {
    let name = if let [
        ..,
        "the",
        what,
        name,
        "instead," | "instead",
        "with",
        "the",
        "tool",
    ] = before
        && *what == kind
    {
        advice_word(name)
    } else {
        let ["with", rest @ ..] = after else {
            return None;
        };
        let rest = match rest {
            [key, rest @ ..] if key.trim_end_matches(['.', ':', ',', ';']) == field => rest,
            _ => rest,
        };
        let (word, next) = rest.split_first()?;
        let bare = word.trim_end_matches(['.', ':', '!', '?', ',', ';', ')', ']']);
        let quoted = ['"', '\'', '`']
            .into_iter()
            .any(|quote| bare.starts_with(quote) && bare.ends_with(quote));
        if !quoted && bare == *word && !matches!(next, [] | ["or" | "and", ..]) {
            return None;
        }
        advice_word(word)
    };
    let literal = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':');
    (!name.is_empty() && name.chars().all(literal)).then_some(name)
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

    fn checkout() -> (tempfile::TempDir, Checkout) {
        let top = tempfile::tempdir().unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(top.path())
            .output()
            .unwrap();
        assert!(git.status.success(), "{git:?}");
        let checkout = Checkout::of(top.path()).unwrap();
        (top, checkout)
    }

    fn style() -> lane::RunCheck {
        lane::RunCheck {
            name: String::from("style"),
            command: ["just", "tidy"].map(String::from).into(),
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        }
    }

    #[test]
    fn rust_findings_start_at_the_declarations_of_checks_jobs_and_guards() {
        let (_top, checkout) = checkout();
        let run = style();
        let job = lane::Run {
            name: String::from("build"),
            command: ["sh", "old.sh"].map(String::from).into(),
            ..lane::Run::from(&run)
        };
        let mut guard = crate::guard::that_only_a_person_allows(&["x"]);
        guard.name = String::from("heavy");
        guard.advice.instead =
            String::from("Call run_check with check style or start_job with name clean.");
        let style = lane::OperatorCheck::from(run).covers(["old/**"]).unwrap();
        let line = line!() + 1;
        let factory = Factory::new("x").operator_check(style);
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

    #[test]
    fn rust_checks_tool_folders_lock_files_and_remedies_but_not_install_outputs() {
        let (top, _) = checkout();
        std::fs::write(top.path().join("justfile"), "tidy:\n    true\n").unwrap();
        let checkout = Checkout::of(top.path()).unwrap();
        for words in ["sh prepare.sh", "Run `sh prepare.sh`.", "`sh prepare.sh`"] {
            let ready = lane::Readiness::installed_as_locked(
                "package-lock.json",
                "node_modules/.package-lock.json",
                lane::Remedy::words(words),
            );
            let check = lane::OperatorCheck::from(style())
                .only_when_ready(ready)
                .unwrap();
            let tools = line!() + 1;
            let factory = Factory::new("x").script_tools("scripts/tools");
            let at = line!() + 1;
            let factory = factory.operator_check(check);
            let mut report = Report::default();
            report.rust(&factory, &checkout).unwrap();
            assert_eq!(report.not_judged, 0, "{words}");
            let findings = report.findings;
            assert_eq!(findings.len(), 3, "{findings:?}");
            for (line, key, path) in [
                (tools, "script_tools", "scripts/tools"),
                (at, "check style readiness", "package-lock.json"),
                (at, "check style remedy", "prepare.sh"),
            ] {
                let start = format!("{}:{line}: {key}", file!());
                assert!(
                    findings
                        .iter()
                        .any(|told| told.starts_with(&start) && told.contains(path)),
                    "missing {start} {path} in {findings:?}"
                );
            }
        }
    }

    #[test]
    fn a_remedy_that_continues_in_prose_is_counted_once_as_unjudged() {
        let (top, _) = checkout();
        std::fs::write(top.path().join("ready.sh"), "").unwrap();
        let checkout = Checkout::of(top.path()).unwrap();
        for words in [
            "make deps, then ask again",
            "just setup, then ask again",
            "./install.sh, then retry",
            "make deps.",
            "just setup then ask again",
            "Dry the paper.",
        ] {
            let ready = lane::Readiness::told_by(["sh", "ready.sh"], lane::Remedy::words(words));
            let mut report = Report::default();
            report.readiness(&checkout, "check style", &ready);
            assert!(report.findings.is_empty(), "{words}: {:?}", report.findings);
            assert_eq!(report.not_judged, 1, "{words}");
        }
    }

    #[test]
    fn rust_checks_verify_the_glob_or_command_that_lists_their_targets() {
        let (_top, checkout) = checkout();
        let of = lane::TargetsOf::Check(String::from("style"));
        let files = lane::ListedTargets::matching(of.clone(), "apps/*");
        let list = lane::ListedTargets::printed_by(
            of,
            ["sh", "list.sh"].map(String::from).into(),
            &os::RunsWithInput::default(),
        );
        for (targets, missing) in [(files, "apps/*"), (list, "list.sh")] {
            let run = lane::RunCheck {
                command: ["just", "{target}"].map(String::from).into(),
                ..style()
            };
            let check = lane::OperatorCheck::from(run).on_a_listed_target(targets);
            let line = line!() + 1;
            let factory = Factory::new("x").operator_check(check);
            let mut report = Report::default();
            report.rust(&factory, &checkout).unwrap();
            assert_eq!(report.not_judged, 1);
            let here = format!("{}:{line}: check style targets", file!());
            assert!(
                matches!(report.findings.as_slice(), [one] if one.starts_with(&here) && one.contains(missing)),
                "missing {here} {missing} in {:?}",
                report.findings
            );
        }
    }

    #[test]
    fn guard_advice_checks_short_and_generated_wording_and_counts_unclear_calls() {
        let factory = Factory::new("x").operator_check(style());
        for (text, kind) in [
            ("Call run_check with gone.", "check"),
            ("call start_job with gone", "job"),
            ("Call run_check with gone, then wait.", "check"),
            ("Call run_check with `gone` to see its output.", "check"),
            ("Call start_job with name 'gone' before testing.", "job"),
            (
                "Run the check gone instead, with the tool run_check.",
                "check",
            ),
            (
                "Start the job gone instead, with the tool start_job.",
                "job",
            ),
        ] {
            let mut report = Report::default();
            report.advice(&factory, "guard", text);
            let missing = format!("no {kind} named \"gone\"");
            assert!(
                matches!(report.findings.as_slice(), [one] if one.contains(&missing)),
                "{text}: {:?}",
                report.findings
            );
            assert_eq!(report.not_judged, 0, "{text}");
        }
        for text in [
            "Use run_check instead.",
            "Use run_check with one of the checks it lists.",
            "Call run_check with only the check you need.",
            "Call start_job with name set to build.",
            "Use run_check/start_job.",
            "Call start_job with name.",
            "Call run_check with the same check.",
            "Call `run_check` with style or use start_job.",
            "Try start_job(name=...).",
        ] {
            let mut report = Report::default();
            report.advice(&factory, "guard", text);
            assert!(report.findings.is_empty(), "{text}: {:?}", report.findings);
            assert_eq!(report.not_judged, 1, "{text}");
        }
    }
}
