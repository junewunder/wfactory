use std::collections::BTreeMap;
use std::path::Path;

use harness_file::{
    Command, FILE, Guard, GuardAnswer, GuardedCommand, HarnessFile, Instead, Mistake, Ready,
    Remedy, Runs, Targets, ToldBy, Tool,
};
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
    Guard {
        commands: &'f [GuardedCommand],
        answer: GuardAnswer,
        reason: &'f str,
        instead: &'f Instead,
    },
    Guides,
}

impl Entry<'_> {
    fn of_a_tool(tool: &Tool) -> Entry<'_> {
        let declared = Declaration::read(tool.declaration()).ok();
        Entry::Tool {
            command: &tool.command,
            time_limit: declared.and_then(|it| SignedDuration::try_from(it.time_limit).ok()),
        }
    }

    fn of_a_guard(guard: &Guard) -> Entry<'_> {
        let Guard {
            name: _,
            commands,
            answer,
            reason,
            instead,
            stops: _,
            lets_through: _,
            line: _,
        } = guard;
        Entry::Guard {
            commands,
            answer: *answer,
            reason,
            instead,
        }
    }

    fn is_a_command(&self) -> bool {
        match self {
            Entry::Runs { .. } | Entry::Tool { .. } | Entry::FolderOfTools => true,
            Entry::Guard { .. } | Entry::Guides => false,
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
    let HarnessFile {
        references: _,
        checks,
        jobs,
        globs: _,
        tool_folder,
        tools,
        tool_mistakes: _,
        guards,
        guard_mistakes: _,
        guides_switched_on_line,
        declined: _,
    } = file;
    let checks = checks.iter();
    let checks = checks.map(|check| {
        let entry = Entry::Runs {
            runs: &check.runs,
            ready: check.ready.as_ref(),
        };
        (("check", check.name.as_str()), entry)
    });
    let jobs = jobs.iter();
    let jobs = jobs.map(|job| {
        let entry = Entry::Runs {
            runs: &job.runs,
            ready: None,
        };
        (("job", job.name.as_str()), entry)
    });
    let tools = tools.iter();
    let tools = tools.map(|tool| (("tool", tool.name.as_str()), Entry::of_a_tool(tool)));
    let folder = tool_folder.as_deref().and_then(Path::to_str);
    let folder = folder.map(|folder| (("tools", folder), Entry::FolderOfTools));
    let guards = guards.iter();
    let guards = guards.map(|guard| (("guard", guard.name.as_str()), Entry::of_a_guard(guard)));
    let guides = guides_switched_on_line.map(|_| (("guides", "= true"), Entry::Guides));
    checks
        .chain(jobs)
        .chain(tools)
        .chain(folder)
        .chain(guards)
        .chain(guides)
        .collect()
}

fn guards_left_out(mistakes: &[Mistake]) -> Option<String> {
    let each = mistakes.iter().map(|mistake| {
        let (line, key) = (mistake.line, plain(&mistake.key));
        let wrong = plain(&mistake.wrong);
        format!("A guard is left out for a mistake at line {line}: {key}: {wrong}\n")
    });
    (!mistakes.is_empty()).then(|| each.collect())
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
        Entry::Guard {
            commands,
            answer,
            reason,
            instead,
        } => what_a_guard_does(commands, *answer, reason, instead),
        Entry::Guides => String::from(
            "  gives:   sessions each guide of this repository, now or later, whose text is not shown here\n",
        ),
    }
}

fn what_a_guard_does(
    commands: &[GuardedCommand],
    answer: GuardAnswer,
    reason: &str,
    instead: &Instead,
) -> String {
    let answers = match answer {
        GuardAnswer::Refuse => "refuses:",
        GuardAnswer::Warn => "warns:  ",
    };
    let mut shown = String::new();
    for command in commands {
        let words: Vec<&str> = std::iter::once(&command.program)
            .chain(&command.arguments)
            .map(String::as_str)
            .collect();
        shown.push_str(&format!("  {answers} {}\n", over_lines(&words.join(" "))));
    }
    let instead = match instead {
        Instead::Text(text) => over_lines(text),
        Instead::Check(name) => format!("the check {}", plain(name)),
        Instead::Job(name) => format!("the job {}", plain(name)),
    };
    shown.push_str(&format!(
        "  reason:  {}\n  instead: {instead}\n",
        over_lines(reason)
    ));
    shown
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

fn everything(file: &HarnessFile) -> String {
    let entries = entries(file);
    let left_out = guards_left_out(&file.guard_mistakes);
    if entries.is_empty() && left_out.is_none() {
        return String::from("It has no guard and does not switch guides on.\n");
    }
    let each: Vec<String> = entries
        .iter()
        .map(|((kind, name), entry)| format!("{kind} {}\n{}", plain(name), what_runs(entry)))
        .chain(left_out)
        .collect();
    each.join("\n")
}

fn what_changed(before: &HarnessFile, now: &HarnessFile) -> String {
    let left_out = guards_left_out(&now.guard_mistakes);
    let (before, now) = (entries(before), entries(now));
    let mut each = Vec::new();
    let mut same = 0;
    for ((kind, name), entry) in &now {
        let shown = plain(name);
        match before.get(&(*kind, *name)) {
            Some(was) if was == entry => same += 1,
            Some(was) => each.push(format!(
                "{kind} {shown} is {} now:\n{}  and was:\n{}",
                if entry.is_a_command() {
                    "another command"
                } else {
                    "different"
                },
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
            "Every command and guard is as it was, and guides are given or not as before: only other text is different.\n",
        ));
    } else if same > 0 {
        each.push(format!("As they were: {same}\n"));
    }
    each.extend(left_out);
    each.join("\n")
}

fn what_it_names(file: &HarnessFile) -> (&'static str, &'static str) {
    if entries(file).values().any(Entry::is_a_command) {
        (
            "names commands that would run as you, whenever a session asks for one",
            "The scripts these run are not shown.\n",
        )
    } else {
        ("names no command", "")
    }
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
        let shown = compared.unwrap_or_else(|| everything(file));
        let (names, not_shown) = what_it_names(file);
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
            "{opening}The {FILE} in {} {names}.\n\n{shown}\n{not_shown}{counts_for}\nAccept? Type yes or no:",
            plain(&self.top.to_string_lossy())
        )))
    }
}

#[cfg(test)]
mod tests {
    use harness_file::HarnessFile;

    use super::{everything, what_changed, what_it_names};

    fn file(tables: &str) -> HarnessFile {
        HarnessFile::parse(&format!("format = 1\n{tables}")).unwrap()
    }

    #[test]
    fn a_command_cannot_hide_from_who_looks_at_it() {
        let shown = everything(&file(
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
        assert_eq!(everything(&before), shown);
        let now = file(
            "tools = \"lookups\"\n[tool.say]\ncommand = [\"two\"]\ndescription = \"Say it\"\ntime = \"20s\"\n",
        );
        assert_eq!(
            what_changed(&before, &now),
            "tool say is another command now:\n  runs:    two\n  limits:  20s\n  and was:\n  runs:    one\n  limits:  20s\n\ntools lookups is new:\n  runs:    each script of this folder with a declaration beside it, now or later\n"
        );
    }

    const NO_PKILL: &str = "[[guard]]\nname = \"no-pkill\"\ncommands = [\"pkill -f\", \"killall\"]\nanswer = \"refuse\"\nreason = \"It ends\\u001b[2K others.\\nAlways.\"\ninstead = \"End the job by its id.\"\n";
    const NO_PKILL_SHOWN: &str = "guard no-pkill\n  refuses: pkill -f\n  refuses: killall\n  reason:  It ends\\u{1b}[2K others.\n         | Always.\n  instead: End the job by its id.\n";
    const LINT: &str = "[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n";

    #[test]
    fn a_first_look_shows_guards_and_the_guides_switch_also_where_no_command_is_named() {
        let guarded = file(&format!("guides = true\n{NO_PKILL}"));
        assert_eq!(
            everything(&guarded),
            format!(
                "{NO_PKILL_SHOWN}\nguides = true\n  gives:   sessions each guide of this repository, now or later, whose text is not shown here\n"
            )
        );
        assert_eq!(what_it_names(&guarded), ("names no command", ""));
        assert!(what_it_names(&file(LINT)).0.starts_with("names commands"));
        assert!(everything(&file("")).starts_with("It has no guard"));
    }

    #[test]
    fn a_guard_that_is_gone_new_or_changed_in_any_part_is_told() {
        let before = file(&format!("{LINT}{NO_PKILL}"));
        let without = file(LINT);
        assert_eq!(
            what_changed(&before, &without),
            "guard no-pkill is gone\n\nAs they were: 1\n"
        );
        let added = what_changed(&without, &before);
        assert!(added.starts_with("guard no-pkill is new:\n  refuses: pkill -f\n"));
        for (from, to, shown) in [
            ("\"refuse\"", "\"warn\"", "  warns:   pkill -f\n"),
            ("pkill -f", "pkill -f never", "  refuses: pkill -f never\n"),
            ("Always.", "Never.", "| Never.\n"),
            ("End the job by its id.", "Go on.", "  instead: Go on.\n"),
            (
                "\"End the job by its id.\"",
                "{ check = \"lint\" }",
                "  instead: the check lint\n",
            ),
        ] {
            let now = file(&format!("{LINT}{}", NO_PKILL.replace(from, to)));
            let told = what_changed(&before, &now);
            let (is_now, was) = told.split_once("  and was:\n").unwrap();
            assert!(is_now.starts_with("guard no-pkill is different now:\n"));
            assert!(is_now.contains(shown), "{told}");
            assert_eq!(
                was,
                format!(
                    "{}\nAs they were: 1\n",
                    NO_PKILL_SHOWN.split_once('\n').unwrap().1
                )
            );
        }
    }

    #[test]
    fn a_guard_left_out_for_a_mistake_is_told_with_its_line() {
        let mistaken = NO_PKILL.replace("\"refuse\"", "\"perhaps\"");
        let told = what_changed(&file(NO_PKILL), &file(&mistaken));
        assert!(told.starts_with("guard no-pkill is gone\n"), "{told}");
        let left_out = "A guard is left out for a mistake at line 5: guard.answer: ";
        assert!(told.contains(left_out), "{told}");
        assert!(everything(&file(&mistaken)).starts_with(left_out));
    }

    #[test]
    fn a_change_of_the_guides_switch_alone_is_told() {
        let (off, on) = (file(LINT), file(&format!("guides = true\n{LINT}")));
        let told = what_changed(&off, &on);
        assert!(told.starts_with("guides = true is new:\n"), "{told}");
        assert_eq!(
            what_changed(&on, &off),
            "guides = true is gone\n\nAs they were: 1\n"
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
        assert!(
            same.starts_with("Every command and guard is as it was"),
            "{same}"
        );
    }

    #[test]
    fn what_a_check_runs_first_is_shown_and_another_one_is_another_command() {
        let with = |first: &str| {
            file(&format!(
                "[ready]\ncommand = \"{first}\"\nremedy = \"npm ci\"\n[check.a]\ncommand = \"one\"\ntime = \"1m\"\n"
            ))
        };
        let shown = everything(&with("true"));
        assert_eq!(
            shown,
            "check a\n  first:   true\n  or else: npm ci\n  runs:    one\n  limits:  1m\n"
        );
        let changed = what_changed(&with("true"), &with("touch ran"));
        assert!(changed.contains("check a is another command now:\n  first:   touch ran"));
        let compares = file(
            "[ready]\nlock = \"a.lock\"\ninstalled = \"b/a.lock\"\nremedy = \"c\"\n[check.a]\ncommand = \"one\"\ntime = \"1m\"\n[job.c]\ncommand = \"two\"\ntime = \"1m\"\n",
        );
        let shown = everything(&compares);
        assert!(
            shown.contains("  first:   compares a.lock with b/a.lock\n  or else: job c\n"),
            "{shown}"
        );
    }

    #[test]
    fn the_command_that_lists_targets_is_shown_as_one_that_runs() {
        let shown = everything(&file(
            "[check.a]\ncommand = [\"make\", \"{target}\"]\ntime = \"1m\"\ntargets = { command = \"ls | sort\" }\n[job.b]\ncommand = [\"make\", \"{target}\"]\ntime = \"1m\"\ntargets = \"apps/*\"\n",
        ));
        assert_eq!(
            shown,
            "check a\n  runs:    make '{target}'\n  lists:   ls | sort\n  limits:  1m\n\njob b\n  runs:    make '{target}'\n  on one:  apps/*\n  limits:  1m\n"
        );
    }
}
