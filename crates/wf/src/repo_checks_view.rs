use repo_checks::{Called, Evidence, Job, Listing, Reason, Script, Step, Trigger, What};

use crate::commands::table;
use crate::output::Render;

fn from(evidence: &Evidence) -> String {
    format!("{}: {}", evidence.by, evidence.words.join(", "))
}

fn calls(called: &[Called], from: &str) -> String {
    if called.is_empty() {
        return String::from("-");
    }
    let calls: Vec<String> = called
        .iter()
        .map(|called| {
            if called.directory == from {
                called.command.clone()
            } else {
                format!("{} in {}", called.command, called.directory)
            }
        })
        .collect();
    calls.join(", ")
}

fn row(script: &Script, said: String, from: String) -> [String; 6] {
    [
        script.command.clone(),
        script.directory.clone(),
        said,
        from,
        script.file.clone(),
        calls(&script.calls, &script.directory),
    ]
}

fn headed(said: &str, rows: impl Iterator<Item = [String; 6]>) -> String {
    let heads = ["COMMAND", "DIRECTORY", said, "FROM", "FILE", "CALLS"].map(String::from);
    table(&std::iter::once(heads).chain(rows).collect::<Vec<_>>())
}

fn on(trigger: &Trigger) -> String {
    let limits = [
        ("paths", &trigger.paths),
        ("paths-ignore", &trigger.paths_ignore),
        ("branches", &trigger.branches),
        ("branches-ignore", &trigger.branches_ignore),
        ("types", &trigger.types),
    ];
    let limits: String = limits
        .iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(limit, values)| format!("; {limit}: {}", values.join(", ")))
        .collect();
    format!("{}{limits}", trigger.event)
}

fn because(reason: &Reason) -> String {
    match reason {
        Reason::ReadsASecret { names } => format!("reads the secret {}", names.join(", ")),
        Reason::NeedsAnotherSystem { systems } => {
            let systems: Vec<String> = systems.iter().map(ToString::to_string).collect();
            format!("needs {}", systems.join(" or "))
        }
        Reason::UsesAnAction { .. } => String::from("uses an action"),
        Reason::NeedsAnEarlierOutput { names } => {
            format!("needs an earlier output, {}", names.join(", "))
        }
        Reason::NeedsAValueFromGithub { names } => {
            format!("needs a value from GitHub, {}", names.join(", "))
        }
        Reason::MayReadASecret { names } => {
            format!("the secret {} is set around it", names.join(", "))
        }
        Reason::MayReadAnEarlierOutput { names } => {
            format!("the earlier output {} is set around it", names.join(", "))
        }
        Reason::MayReadAValueFromGithub { names } => {
            format!(
                "the value {} from GitHub is set around it",
                names.join(", ")
            )
        }
        Reason::CannotTellTheSystem { runners } => {
            format!("runs on {}", runners.join(" or "))
        }
        Reason::ExpectsServices { names } => {
            format!("expects the services {}", names.join(", "))
        }
        Reason::RunsInAContainer { image } => format!("runs in the container {image}"),
    }
}

fn on_one_line(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join(" \u{23ce} ")
}

fn step_row(step: &Step) -> [String; 5] {
    let (command, directory, called) = match &step.what {
        What::Command {
            command,
            directory,
            calls: called,
            ..
        } => (
            on_one_line(command),
            directory.clone(),
            calls(called, directory),
        ),
        What::Action { action } => (
            format!("uses {action}"),
            String::from("-"),
            String::from("-"),
        ),
    };
    let runs_here = if step.because.is_empty() {
        step.runs_here.to_string()
    } else {
        let because: Vec<String> = step.because.iter().map(because).collect();
        format!("{}: {}", step.runs_here, because.join("; "))
    };
    let condition = step.condition.as_deref();
    [
        command,
        directory,
        runs_here,
        condition.map_or(String::from("-"), on_one_line),
        called,
    ]
}

fn job(job: &Job) -> String {
    let mut lines = vec![
        format!("CI job {}:", job.name),
        format!("workflow: {}", job.workflow),
        format!("file: {}", job.file),
    ];
    if !job.called_from.is_empty() {
        lines.push(format!("called from: {}", job.called_from.join(", ")));
    }
    lines.extend(job.on.iter().map(|trigger| format!("on: {}", on(trigger))));
    if !job.needs.is_empty() {
        lines.push(format!("needs: {}", job.needs.join(", ")));
    }
    let conditions = job.conditions.iter();
    lines.extend(conditions.map(|words| format!("if: {}", on_one_line(words))));
    lines.extend(job.runs_on.iter().map(|runner| match runner.system {
        Some(system) => format!("runs on: {} ({system})", runner.labels),
        None => format!("runs on: {}", runner.labels),
    }));
    lines.extend(
        job.matrices
            .iter()
            .map(|matrix| format!("matrix: {matrix}")),
    );
    if let Some(not) = &job.not_followed {
        lines.push(format!(
            "not followed: {}, because {}",
            not.uses, not.because
        ));
    }
    if !job.steps.is_empty() {
        let heads = ["COMMAND", "DIRECTORY", "RUNS HERE", "IF", "CALLS"].map(String::from);
        let rows = std::iter::once(heads).chain(job.steps.iter().map(step_row));
        lines.push(table(&rows.collect::<Vec<_>>()));
    }
    lines.join("\n")
}

impl Render for Listing {
    fn human(&self) -> String {
        let mut parts = Vec::new();
        if self.checks.is_empty() {
            parts.push(format!("No check is written down in {}.", self.top));
        } else {
            let rows = self.checks.iter().map(|check| {
                let from = check.from.as_ref().map_or(String::from("-"), from);
                row(&check.script, check.kind.to_string(), from)
            });
            parts.push(format!("Checks in {}:\n{}", self.top, headed("KIND", rows)));
        }
        if !self.not_checks.is_empty() {
            let rows = self
                .not_checks
                .iter()
                .map(|not| row(&not.script, not.does.to_string(), from(&not.from)));
            parts.push(format!("Not checks:\n{}", headed("DOES", rows)));
        }
        parts.extend(self.ci.iter().map(job));
        if !self.not_read.is_empty() {
            let lines: Vec<String> = self
                .not_read
                .iter()
                .map(|not| format!("{}: {}", not.file, not.error))
                .collect();
            parts.push(format!("Not read:\n{}", lines.join("\n")));
        }
        parts.join("\n\n")
    }
}
