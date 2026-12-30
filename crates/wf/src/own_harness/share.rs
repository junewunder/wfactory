use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail, ensure};
use harness_file::{Check, FILE, Guard, HarnessFile};
use serde::Serialize;

use super::{GUIDES, ServedBy, guides_in};
use crate::install::{Install, PINNED_LAUNCHER, PrivateLauncher, write_launcher};
use crate::output::{Output, Render};
use crate::script_tools::{ToolsOfAFile, is_declared_as};
use crate::setup::{has_setup, with_the_declined_of};

pub(super) struct Share {
    top: PathBuf,
    private_file: PathBuf,
    text: String,
    guides: Vec<(PathBuf, PathBuf)>,
    launcher: Option<String>,
    waits_for_a_yes: bool,
}

pub(crate) fn named_in_both(kind: &str, name: &str, one: &str, other: &Path) -> String {
    format!(
        "{kind}.{name} is named both in {one} and in {}: rename one of the two",
        other.display()
    )
}

fn read(file: &Path, text: &str) -> anyhow::Result<HarnessFile> {
    HarnessFile::parse(text).map_err(|mistakes| anyhow::anyhow!(in_the_file(file, &mistakes)))
}

pub(crate) fn in_the_file(file: &Path, mistakes: &harness_file::Mistakes) -> String {
    let named = file.display().to_string();
    let lines = mistakes
        .0
        .iter()
        .map(|mistake| mistake.to_string().replacen(FILE, &named, 1));
    lines.collect::<Vec<_>>().join("\n")
}

pub(crate) fn is_the_same_name(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

pub(crate) fn tools_in_both(
    theirs: &ToolsOfAFile,
    file: &Path,
    ours: &ToolsOfAFile,
) -> Vec<String> {
    let known = theirs.names();
    let is_known = |name: &str| known.iter().any(|other| is_the_same_name(other, name));
    let file = file.display().to_string();
    let twice = ours.names().into_iter().filter(|name| is_known(name));
    twice
        .map(|name| named_in_both("tool", name, &file, &ours.file))
        .collect()
}

fn clashes(theirs: &HarnessFile, file: &Path, ours: &HarnessFile, private: &Path) -> Vec<String> {
    let tools = tools_in_both(
        &ToolsOfAFile::of(file, theirs),
        file,
        &ToolsOfAFile::of(private, ours),
    );
    let file = file.display().to_string();
    let checks = ours.checks.iter().filter(|check| {
        let mut named = theirs.checks.iter();
        named.any(|other| is_the_same_name(&other.name, &check.name))
    });
    let jobs = ours.jobs.iter().filter(|job| {
        let mut named = theirs.jobs.iter();
        named.any(|other| is_the_same_name(&other.name, &job.name))
    });
    let guards = ours.guards.iter().filter(|guard| {
        let mut named = theirs.guards.iter();
        named.any(|other| is_the_same_name(&other.name, &guard.name))
    });
    checks
        .map(|check| named_in_both("check", &check.name, &file, private))
        .chain(jobs.map(|job| named_in_both("job", &job.name, &file, private)))
        .chain(guards.map(|guard| named_in_both("guard", &guard.name, &file, private)))
        .chain(tools)
        .collect()
}

fn is_the_guard(one: &Guard, other: &Guard) -> bool {
    let on_the_line_of_the_other = Guard {
        line: other.line,
        ..one.clone()
    };
    on_the_line_of_the_other == *other
}

fn without_its_format(text: &str) -> anyhow::Result<String> {
    let document = toml_edit::Document::parse(text)?;
    let Some((key, value)) = document.get_key_value("format") else {
        return Ok(text.to_owned());
    };
    let (key, value) = key
        .span()
        .zip(value.span())
        .context("the place of format in it is not known")?;
    Ok(without(text, key.start..value.end))
}

fn without(text: &str, place: Range<usize>) -> String {
    let (above, after) = (&text[..place.start], &text[place.end..]);
    let (beside, below) = after.split_once('\n').unwrap_or((after, ""));
    let beside = match beside.trim() {
        "" => String::new(),
        comment => format!("{comment}\n"),
    };
    format!("{above}{beside}{below}")
}

fn without_its_setup(text: &str) -> anyhow::Result<Option<String>> {
    let document = toml_edit::Document::parse(text)?;
    let setup = document.get("setup").and_then(toml_edit::Item::as_table);
    let Some(setup) = setup.filter(|setup| !setup.is_dotted() && !setup.is_implicit()) else {
        return Ok(None);
    };
    let header = setup
        .span()
        .context("the place of [setup] in it is not known")?;
    let mut places = vec![header];
    for (name, _) in setup {
        let (key, value) = setup
            .get_key_value(name)
            .and_then(|(key, value)| key.span().zip(value.span()))
            .with_context(|| format!("the place of {name} in it is not known"))?;
        places.push(key.start..value.end);
    }
    places.sort_by_key(|place| place.start);
    let left = places.into_iter().rev();
    Ok(Some(left.fold(text.to_owned(), |text, place| {
        without(&text, place)
    })))
}

fn added(theirs: &str, ours: &str) -> anyhow::Result<String> {
    let without_setup = if has_setup(theirs)? {
        without_its_setup(ours)?
    } else {
        None
    };
    let (theirs, ours) = match without_setup {
        Some(rest) => (with_the_declined_of(theirs, ours)?, rest),
        None => (theirs.to_owned(), ours.to_owned()),
    };
    let gap = if theirs.ends_with('\n') { "\n" } else { "\n\n" };
    Ok(format!(
        "{theirs}{gap}{}",
        without_its_format(&ours)?.trim_start()
    ))
}

fn holds_all_of(whole: &HarnessFile, parts: [&HarnessFile; 2]) -> bool {
    let checks: Vec<_> = parts.iter().flat_map(|part| &part.checks).collect();
    let jobs: Vec<_> = parts.iter().flat_map(|part| &part.jobs).collect();
    let tools: Vec<_> = parts.iter().flat_map(|part| &part.tools).collect();
    let guards: Vec<_> = parts.iter().flat_map(|part| &part.guards).collect();
    let declined: BTreeSet<_> = parts.iter().flat_map(|part| &part.declined).collect();
    let mistaken: usize = parts.iter().map(|part| part.tool_mistakes.len()).sum();
    let mistaken_guards: usize = parts.iter().map(|part| part.guard_mistakes.len()).sum();
    let gives_guides = |part: &HarnessFile| part.guides_switched_on_line.is_some();
    let folder = parts.iter().find_map(|part| part.tool_folder.as_ref());
    whole.checks.len() == checks.len()
        && whole.jobs.len() == jobs.len()
        && whole.tools.len() == tools.len()
        && whole.tool_mistakes.len() == mistaken
        && whole.tool_folder.as_ref() == folder
        && whole.guards.len() == guards.len()
        && whole.guard_mistakes.len() == mistaken_guards
        && gives_guides(whole) == parts.iter().any(|part| gives_guides(part))
        && guards
            .iter()
            .all(|guard| whole.guards.iter().any(|now| is_the_guard(now, guard)))
        && whole.declined.iter().collect::<BTreeSet<_>>() == declined
        && checks.iter().all(|check| {
            whole.checks.iter().any(|now| {
                let line = now.line;
                *now == Check {
                    line,
                    ..(*check).clone()
                }
            })
        })
        && jobs.iter().all(|job| whole.jobs.contains(job))
        && tools
            .iter()
            .all(|tool| whole.tools.iter().any(|now| is_declared_as(now, tool)))
}

impl Share {
    pub(super) fn look(top: &Path, folder: &Path, served_by: &ServedBy) -> anyhow::Result<Share> {
        let private_file = folder.join(FILE);
        let ours = match std::fs::read_to_string(&private_file) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => bail!(
                "there is no private harness to share here: setup --private makes one in {}",
                folder.display()
            ),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot read {}", private_file.display()));
            }
        };
        let own_factory = match served_by {
            ServedBy::AFactory {
                reads_the_file: true,
                ..
            } => None,
            ServedBy::AFactory { name, .. } => Some(name.clone()),
            ServedBy::PlainWf => Install::that_wrote_the_entry_in(top).map(|install| install.name),
        };
        if let Some(name) = own_factory {
            bail!(
                "nothing was moved: sessions here are served by this repository's factory {name}. If its code calls Factory::reads_wf_toml, run `{name} setup --share`. If not, it would no longer offer what is in {}: add that call first, or write the checks in its code",
                private_file.display()
            );
        }
        let read_ours = read(&private_file, &ours)?;
        let shared_file = top.join(FILE);
        let text = match std::fs::read_to_string(&shared_file) {
            Err(error) if error.kind() == ErrorKind::NotFound => ours,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot read {}", shared_file.display()));
            }
            Ok(theirs) => {
                let read_theirs = read(&shared_file, &theirs)?;
                let twice = clashes(&read_theirs, &shared_file, &read_ours, &private_file);
                ensure!(twice.is_empty(), "nothing was moved: {}", twice.join("\n"));
                ensure!(
                    read_ours.tool_folder.is_none(),
                    "nothing was moved: {} gives a folder in tools, and that line stands above every table: move it into {} by hand first",
                    private_file.display(),
                    shared_file.display()
                );
                ensure!(
                    read_ours.guides_switched_on_line.is_none(),
                    "nothing was moved: {} has the line guides = true, and that line stands above every table: move it into {} by hand first",
                    private_file.display(),
                    shared_file.display()
                );
                let text = added(&theirs, &ours)?;
                let is_whole = HarnessFile::parse(&text)
                    .is_ok_and(|whole| holds_all_of(&whole, [&read_theirs, &read_ours]));
                ensure!(
                    is_whole,
                    "nothing was moved: {} cannot be added below what {} holds: write each entry of both as a table of its own, such as [check.lint], and where one of them has a [ready] for all its checks, write ready in each check instead",
                    private_file.display(),
                    shared_file.display()
                );
                text
            }
        };
        let mut guides = Vec::new();
        for guide in guides_in(&folder.join(GUIDES)) {
            let Some(name) = guide.file_name() else {
                continue;
            };
            let shared = top.join(GUIDES).join(name);
            ensure!(
                shared.symlink_metadata().is_err(),
                "nothing was moved: the guide {} is there and so is {}: rename one of the two",
                shared.display(),
                guide.display()
            );
            guides.push((guide, shared));
        }
        let has_a_launcher = top.join(PINNED_LAUNCHER).symlink_metadata().is_ok();
        let launcher = PrivateLauncher::kept_in(folder)?
            .filter(|launcher| launcher.pins_a_release() && !has_a_launcher)
            .map(|launcher| launcher.for_the_top_of_a_repository());
        Ok(Share {
            top: top.to_owned(),
            private_file,
            text,
            guides,
            launcher,
            waits_for_a_yes: matches!(served_by, ServedBy::PlainWf),
        })
    }

    pub(super) fn carry_out(self, out: Output) -> anyhow::Result<ExitCode> {
        let mut commit = Vec::new();
        for (guide, shared) in &self.guides {
            let cannot = || format!("cannot copy {} to {}", guide.display(), shared.display());
            if let Some(folder) = shared.parent() {
                std::fs::create_dir_all(folder).with_context(cannot)?;
            }
            std::fs::copy(guide, shared).with_context(cannot)?;
            commit.push(shared.clone());
        }
        if let Some(launcher) = &self.launcher {
            let path = self.top.join(PINNED_LAUNCHER);
            write_launcher(&path, launcher)?;
            commit.push(path);
        }
        let shared_file = self.top.join(FILE);
        write_whole(&shared_file, &self.text)?;
        commit.insert(0, shared_file);
        let moved = self.guides.iter().map(|(guide, _)| guide);
        for gone in moved.chain([&self.private_file]) {
            std::fs::remove_file(gone)
                .with_context(|| format!("cannot remove {}", gone.display()))?;
        }
        if let Some(folder) = self.private_file.parent() {
            let _stays_while_it_holds_other_files = std::fs::remove_dir(folder.join(GUIDES));
        }
        tracing::info!(name: "setup.shared", files = commit.len(), "setup.shared");
        out.show(&Shared {
            commit,
            waits_for_a_yes: self.waits_for_a_yes,
        })?;
        Ok(ExitCode::SUCCESS)
    }
}

fn write_whole(file: &Path, text: &str) -> anyhow::Result<()> {
    std::fs::write(file, text).with_context(|| format!("cannot write {}", file.display()))
}

#[derive(Debug, Serialize)]
struct Shared {
    commit: Vec<PathBuf>,
    waits_for_a_yes: bool,
}

impl Render for Shared {
    fn human(&self) -> String {
        let files = self
            .commit
            .iter()
            .map(|file| format!("  {}\n", file.display()));
        let held_back = if self.waits_for_a_yes {
            "The checks, jobs, tools and guards of its wf.toml are held back until you accept the file as it is now: run `wf trust` here, in a terminal\n"
        } else {
            ""
        };
        format!(
            "moved your private harness here; commit these:\n{}Your own settings go on starting the server, in each checkout that has the file: another worktree gets it once this commit is in its branch\n{held_back}",
            files.collect::<String>()
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use harness_file::HarnessFile;

    use super::{added, clashes, holds_all_of};

    const OURS: &str = "# mine\nformat = 1 # first\n\n# why\n[check.mine]\ncommand = \"true\"\ntime = \"1m\"\n\n[tool.say]\ncommand = \"true\"\ndescription = \"Say it\"\ntime = \"1s\"\n";

    #[test]
    fn a_private_file_is_added_below_every_byte_of_the_repositorys() {
        for theirs in [
            "format = 1\n",
            "format = 1 # one",
            "format = 1\n\n[job.theirs]\ncommand = [\"a\"]\ntime = \"2m\"\nenv = { A = \"b\" }",
        ] {
            let whole = added(theirs, OURS).unwrap();
            assert!(whole.starts_with(theirs), "{whole}");
            assert!(
                whole.contains("# mine\n# first\n\n# why\n[check.mine]"),
                "{whole}"
            );
            assert_eq!(whole.matches("format =").count(), 1, "{whole}");
            let read = |text: &str| HarnessFile::parse(text).unwrap();
            assert!(holds_all_of(&read(&whole), [&read(theirs), &read(OURS)]));
        }
    }

    #[test]
    fn guards_are_moved_whole_and_one_named_in_both_is_told() {
        let guard = |name: &str| {
            format!(
                "[[guard]]\nname = \"{name}\"\ncommands = [\"shred\"]\nanswer = \"warn\"\nreason = \"It is gone.\"\ninstead = \"Fold it.\"\n"
            )
        };
        let theirs = format!("format = 1\n\n{}", guard("theirs"));
        let ours = format!("format = 1\n\n{}", guard("ours"));
        let read = |text: &str| HarnessFile::parse(text).unwrap();
        let whole = added(&theirs, &ours).unwrap();
        assert!(holds_all_of(&read(&whole), [&read(&theirs), &read(&ours)]));
        assert!(!holds_all_of(
            &read(&theirs),
            [&read(&theirs), &read(&ours)]
        ));
        let file = Path::new("wf.toml");
        let told = clashes(&read(&theirs), file, &read(&guard_named_as(&theirs)), file);
        assert!(told.concat().contains("guard.Theirs"), "{told:?}");
        assert_eq!(clashes(&read(&theirs), file, &read(&ours), file), [""; 0]);
    }

    #[test]
    fn what_both_files_decline_becomes_one_list_with_the_comments_of_both() {
        let theirs = "format = 1\n\n[setup]\ndeclined = [\"make lint\"] # theirs\n\n[check.theirs]\ncommand = \"true\"\ntime = \"1m\"\n";
        let ours = format!(
            "{OURS}\n# above\n[setup] # beside\n# below\ndeclined = [\n    \"make lint\",\n    # slow\n    \"make b\", # later\n    \"make c\", # last\n] # after\n\n[job.mine]\ncommand = \"true\"\ntime = \"1m\"\n"
        );
        let whole = added(theirs, &ours).unwrap();
        let read = |text: &str| HarnessFile::parse(text).unwrap();
        assert!(
            holds_all_of(&read(&whole), [&read(theirs), &read(&ours)]),
            "{whole}"
        );
        assert_eq!(read(&whole).declined, ["make lint", "make b", "make c"]);
        for comment in [
            "theirs", "above", "beside", "below", "slow", "later", "last", "after",
        ] {
            let times = whole.matches(&format!("# {comment}\n")).count();
            assert_eq!(times, 1, "{comment}: {whole}");
        }
        let empty = added(theirs, "format = 1\n\n[setup]\n").unwrap();
        assert!(
            holds_all_of(&read(&empty), [&read(theirs), &read("format = 1\n")]),
            "{empty}"
        );
    }

    fn guard_named_as(theirs: &str) -> String {
        theirs.replace("theirs", "Theirs")
    }
}
