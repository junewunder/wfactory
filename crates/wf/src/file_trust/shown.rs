use std::collections::BTreeMap;
use std::path::Path;

use harness_file::{Command, FILE, HarnessFile, Ready, Remedy, Runs, Targets, ToldBy, Tool};
use jiff::SignedDuration;
use serde::Serialize;

use super::{FileTrust, Stands, WhyHeldBack};
use crate::output::Render;
use crate::script_tools::Declaration;

type Entries<'f> = BTreeMap<(&'static str, &'f str), Entry<'f>>;

#[derive(PartialEq, Eq)]
enum Entry<'f> {
    Runs {
        runs: &'f Runs,
        ready: Option<&'f Ready>,
    },
    Tool {
        command: &'f Command,
        time_limit: Option<SignedDuration>,
    },
    FolderOfTools,
}

impl Entry<'_> {
    fn of_a_tool(tool: &Tool) -> Entry<'_> {
        let declared = Declaration::read(tool.declaration()).ok();
        Entry::Tool {
            command: &tool.command,
            time_limit: declared.and_then(|it| SignedDuration::try_from(it.time_limit).ok()),
        }
    }
}

#[derive(Serialize)]
#[serde(transparent)]
pub struct Asked(String);

impl Render for Asked {
    fn human(&self) -> String {
        self.0.clone()
    }
}

fn plain(text: &str) -> String {
    let mut shown = String::new();
    for it in text.chars() {
        match it {
            '"' | '\'' | '\\' => shown.push(it),
            _ => shown.extend(it.escape_debug()),
        }
    }
    shown
}

fn over_lines(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(plain).collect();
    lines.join("\n         | ")
}

fn entries(file: &HarnessFile) -> Entries<'_> {
    let checks = file.checks.iter();
    let checks = checks.map(|check| {
        let entry = Entry::Runs {
            runs: &check.runs,
            ready: check.ready.as_ref(),
        };
        (("check", check.name.as_str()), entry)
    });
    let jobs = file.jobs.iter();
    let jobs = jobs.map(|job| {
        let entry = Entry::Runs {
            runs: &job.runs,
            ready: None,
        };
        (("job", job.name.as_str()), entry)
    });
    let tools = file.tools.iter();
    let tools = tools.map(|tool| (("tool", tool.name.as_str()), Entry::of_a_tool(tool)));
    let folder = file.tool_folder.as_deref().and_then(Path::to_str);
    let folder = folder.map(|folder| (("tools", folder), Entry::FolderOfTools));
    checks.chain(jobs).chain(tools).chain(folder).collect()
}

pub(crate) fn command_in_words(command: &Command) -> String {
    match command {
        Command::Shell(line) => line.clone(),
        Command::Words(words) => lane::shell_join(words),
    }
}

fn what_tells_it_can_run(ready: &Ready) -> String {
    let first = match &ready.told_by {
        ToldBy::Command(command) => {
            format!("  first:   {}\n", command_shown(command))
        }
        ToldBy::SameAsLocked { lock, installed } => format!(
            "  first:   compares {} with {}\n",
            plain(lock),
            plain(installed)
        ),
    };
    let or_else = match &ready.remedy {
        Remedy::Job(job) => format!("job {}", plain(job)),
        Remedy::Command(command) => command_shown(command),
    };
    format!("{first}  or else: {or_else}\n")
}

fn command_shown(command: &Command) -> String {
    over_lines(&command_in_words(command))
}

fn command_line(command: &Command) -> String {
    format!("  runs:    {}\n", command_shown(command))
}

fn what_runs(entry: &Entry<'_>) -> String {
    match entry {
        Entry::Runs { runs, ready } => {
            ready.map(what_tells_it_can_run).unwrap_or_default() + &what_a_run_runs(runs)
        }
        Entry::Tool {
            command,
            time_limit,
        } => {
            let limits = time_limit.map(|limit| format!("  limits:  {limit:#}\n"));
            command_line(command) + &limits.unwrap_or_default()
        }
        Entry::FolderOfTools => String::from(
            "  runs:    each script of this folder with a declaration beside it, now or later\n",
        ),
    }
}

fn what_a_run_runs(runs: &Runs) -> String {
    let mut shown = command_line(&runs.command);
    match &runs.targets {
        Some(Targets::Matching(pattern)) => {
            shown.push_str(&format!("  on one:  {}\n", plain(pattern)));
        }
        Some(Targets::PrintedBy(command)) => {
            shown.push_str(&format!("  lists:   {}\n", command_shown(command)))
        }
        None => {}
    }
    for (name, value) in &runs.env {
        shown.push_str(&format!("  with:    {name}={}\n", over_lines(value)));
    }
    let memory = runs.memory_max.map(jobs::bytes_in_words);
    let slots = (!runs.slots.is_empty()).then(|| format!("slots {}", runs.slots.join(" ")));
    let limits: Vec<String> = std::iter::once(format!("{:#}", runs.time_limit))
        .chain(memory)
        .chain(slots)
        .collect();
    shown.push_str(&format!("  limits:  {}\n", limits.join(", ")));
    shown
}

fn every_command(file: &HarnessFile) -> String {
    let entries = entries(file);
    if entries.is_empty() {
        return String::from("It names no command.\n");
    }
    let each: Vec<String> = entries
        .iter()
        .map(|((kind, name), entry)| format!("{kind} {}\n{}", plain(name), what_runs(entry)))
        .collect();
    each.join("\n")
}

fn what_changed(before: &HarnessFile, now: &HarnessFile) -> String {
    let (before, now) = (entries(before), entries(now));
    let mut each = Vec::new();
    let mut same = 0;
    for ((kind, name), entry) in &now {
        let shown = plain(name);
        match before.get(&(*kind, *name)) {
            Some(was) if was == entry => same += 1,
            Some(was) => each.push(format!(
                "{kind} {shown} is another command now:\n{}  and was:\n{}",
                what_runs(entry),
                what_runs(was)
            )),
            None => each.push(format!("{kind} {shown} is new:\n{}", what_runs(entry))),
        }
    }
    for (kind, name) in before.keys().filter(|entry| !now.contains_key(*entry)) {
        each.push(format!("{kind} {} is gone\n", plain(name)));
    }
    if each.is_empty() {
        each.push(String::from(
            "Every command is as it was: only text that wf does not run is different.\n",
        ));
    } else if same > 0 {
        each.push(format!("As they were: {same}\n"));
    }
    each.join("\n")
}

impl FileTrust {
    fn default_branch_in_words(&self) -> Option<String> {
        let remote = self.remote.as_ref()?;
        let branch = plain(self.branch_now()?);
        Some(format!("the branch {branch} of {}", plain(&remote.url)))
    }

    fn compared(&self, now: &HarnessFile) -> anyhow::Result<Option<String>> {
        let on_the_branch = self
            .on_the_branch_now()?
            .map(|text| (text, "the default branch as last fetched"));
        let accepted_last = || Some((self.record.last.clone()?, "the version accepted last"));
        let Some((text, called)) = on_the_branch.or_else(accepted_last) else {
            return Ok(None);
        };
        let before = HarnessFile::parse(&text).ok();
        Ok(before
            .map(|before| format!("Compared with {called}:\n\n{}", what_changed(&before, now))))
    }

    pub fn asks(&self, text: &str, file: &HarnessFile) -> anyhow::Result<Asked> {
        let why = self.stands(text)?;
        let is_another_remote = self.is_of_another_remote();
        let compared = match why {
            Stands::HeldBack(WhyHeldBack::OtherVersion) if !is_another_remote => {
                self.compared(file)?
            }
            _ => None,
        };
        let opening = match &self.record.remote {
            Some(before) if is_another_remote => format!(
                "The remote is not the one accepted before, which was {}{}.\n",
                plain(&before.url),
                before
                    .branch
                    .as_ref()
                    .map(|branch| format!(" with the default branch {}", plain(branch)))
                    .unwrap_or_default()
            ),
            _ => String::new(),
        };
        let commands = compared.unwrap_or_else(|| every_command(file));
        let is_new_to_the_branch = !self.has_been_on(self.branch_now(), text)?;
        let this_version =
            "This version is accepted by its content: after another edit wf asks again.";
        let counts_for = match self.default_branch_in_words() {
            Some(branch) if is_new_to_the_branch => format!(
                "This version was never on {branch}. {this_version}\nA yes also accepts every version that branch holds, now and later."
            ),
            Some(branch) => {
                format!("A yes accepts every version {branch} holds, now and later.")
            }
            None => format!(
                "No default branch of a remote is known here, so no other version is accepted. {this_version}"
            ),
        };
        Ok(Asked(format!(
            "{opening}The {FILE} in {} names commands that would run as you, whenever a session asks for one.\n\n{commands}\nThe scripts these run are not shown.\n{counts_for}\nAccept? Type yes or no:",
            plain(&self.top.to_string_lossy())
        )))
    }
}

#[cfg(test)]
mod tests {
    use harness_file::HarnessFile;

    use super::{every_command, what_changed};

    fn file(tables: &str) -> HarnessFile {
        HarnessFile::parse(&format!("format = 1\n{tables}")).unwrap()
    }

    #[test]
    fn a_command_cannot_hide_from_who_looks_at_it() {
        let shown = every_command(&file(
            "[check.a]\ncommand = \"true\\u001b[2K\\rmake \\u202e lint\\ncheck b\"\ntime = \"1m\"\nenv = { PATH = \"/made-up\\nLAMP=on\" }\n",
        ));
        assert_eq!(
            shown,
            "check a\n  runs:    true\\u{1b}[2K\\rmake \\u{202e} lint\n         | check b\n  with:    PATH=/made-up\n         | LAMP=on\n  limits:  1m\n"
        );
    }

    #[test]
    fn tools_are_shown_with_what_they_run_and_a_new_folder_of_them_is_named() {
        let before =
            file("[tool.say]\ncommand = \"one\"\ndescription = \"Say it\"\ntime = \"20s\"\n");
        let shown = "tool say\n  runs:    one\n  limits:  20s\n";
        assert_eq!(every_command(&before), shown);
        let now = file(
            "tools = \"lookups\"\n[tool.say]\ncommand = [\"two\"]\ndescription = \"Say it\"\ntime = \"20s\"\n",
        );
        assert_eq!(
            what_changed(&before, &now),
            "tool say is another command now:\n  runs:    two\n  limits:  20s\n  and was:\n  runs:    one\n  limits:  20s\n\ntools lookups is new:\n  runs:    each script of this folder with a declaration beside it, now or later\n"
        );
    }

    #[test]
    fn what_changed_names_what_is_new_what_runs_otherwise_and_what_is_gone() {
        let before = file(
            "[check.a]\ncommand = \"one\"\ntime = \"1m\"\n[check.b]\ncommand = \"two\"\ntime = \"1m\"\n[job.c]\ncommand = \"three\"\ntime = \"1m\"\n",
        );
        let now = file(
            "[check.a]\ncommand = \"one\"\ntime = \"1m\"\n[check.b]\ncommand = \"two\"\ntime = \"1m\"\nenv = { A = \"b\" }\n[job.b]\ncommand = \"four\"\ntime = \"1m\"\nmemory = \"2G\"\nslots = [\"heavy\"]\n",
        );
        assert_eq!(
            what_changed(&before, &now),
            "check b is another command now:\n  runs:    two\n  with:    A=b\n  limits:  1m\n  and was:\n  runs:    two\n  limits:  1m\n\njob b is new:\n  runs:    four\n  limits:  1m, 2.0 GiB, slots heavy\n\njob c is gone\n\nAs they were: 1\n"
        );
        let same = what_changed(&now, &now);
        assert!(same.starts_with("Every command is as it was"), "{same}");
    }

    #[test]
    fn what_a_check_runs_first_is_shown_and_another_one_is_another_command() {
        let with = |first: &str| {
            file(&format!(
                "[ready]\ncommand = \"{first}\"\nremedy = \"npm ci\"\n[check.a]\ncommand = \"one\"\ntime = \"1m\"\n"
            ))
        };
        let shown = every_command(&with("true"));
        assert_eq!(
            shown,
            "check a\n  first:   true\n  or else: npm ci\n  runs:    one\n  limits:  1m\n"
        );
        let changed = what_changed(&with("true"), &with("touch ran"));
        assert!(changed.contains("check a is another command now:\n  first:   touch ran"));
        let compares = file(
            "[ready]\nlock = \"a.lock\"\ninstalled = \"b/a.lock\"\nremedy = \"c\"\n[check.a]\ncommand = \"one\"\ntime = \"1m\"\n[job.c]\ncommand = \"two\"\ntime = \"1m\"\n",
        );
        let shown = every_command(&compares);
        assert!(
            shown.contains("  first:   compares a.lock with b/a.lock\n  or else: job c\n"),
            "{shown}"
        );
    }

    #[test]
    fn the_command_that_lists_targets_is_shown_as_one_that_runs() {
        let shown = every_command(&file(
            "[check.a]\ncommand = [\"make\", \"{target}\"]\ntime = \"1m\"\ntargets = { command = \"ls | sort\" }\n[job.b]\ncommand = [\"make\", \"{target}\"]\ntime = \"1m\"\ntargets = \"apps/*\"\n",
        ));
        assert_eq!(
            shown,
            "check a\n  runs:    make '{target}'\n  lists:   ls | sort\n  limits:  1m\n\njob b\n  runs:    make '{target}'\n  on one:  apps/*\n  limits:  1m\n"
        );
    }
}
