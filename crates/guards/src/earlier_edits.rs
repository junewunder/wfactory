use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::anyhow;
use wf::first_look::{ChangedBefore, anything_was_changed_before, changed_before_each};
use wf::guard::{Advice, Answer, Asked, Example, Examples, Guard, LooksAgain, Pattern};
use wf::report::shell::git::{Act, Does, Stash, what_git_would_do};
use wf::{Hand, shell_join};

use crate::git_words::subcommand;

const STAGES: [&str; 2] = ["add", "stage"];
const COMMITS: &str = "commit";
const PICKS_LINES: [&str; 2] = ["--patch", "--interactive"];
const PICKS_LINES_IN_ADD: [&str; 4] = ["-p", "-i", "-e", "--edit"];
const PICKS_LINES_IN_COMMIT: &str = "-p";
const ENDS_THE_FLAGS: &str = "--";
const NAMED_AT_MOST: usize = 10;
const OFFERED_AT_MOST: usize = 40;
const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '\\'];

pub fn untouched() -> Guard {
    guard(
        "earlier-edits-untouched",
        Answer::Refuse,
        Advice {
            reason: String::from(
                "This takes in files that were changed before this session began and that it never touched.",
            ),
            instead: String::from("Name the session's own files in git add --."),
        },
        refuses_the_untouched,
    )
}

pub fn mixed() -> Guard {
    guard(
        "earlier-edits-mixed",
        Answer::Warn,
        Advice {
            reason: String::from(
                "This takes in a file that holds changes from before this session began beside the session's own.",
            ),
            instead: String::from("Read its diff before you go on."),
        },
        warns_of_the_mixed,
    )
}

fn guard(name: &str, answer: Answer, advice: Advice, looks_again: LooksAgain) -> Guard {
    Guard {
        name: name.to_owned(),
        stops: Pattern::Where(stages_or_commits),
        answer,
        advice,
        examples: Examples {
            stopped: [
                "git add -A",
                "git add .",
                "git stage src",
                "git commit -am 'Fix the login'",
                "git commit -m 'Fix the login'",
                "git add -A && git commit -m x",
                "cd a && git -C b add -u",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git push",
                "git add -p src/login.rs",
                "git log --grep commit",
                "git stash",
                "echo git add -A",
                "cat > notes.md <<'EOF'\ngit add -A\nEOF",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(looks_again),
    }
}

fn stages_or_commits(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .any(|ran| ran.program == "git" && takes_whole_files(&ran.args))
}

fn takes_whole_files(git_arguments: &[String]) -> bool {
    let Some((name, arguments)) = subcommand(git_arguments) else {
        return false;
    };
    let picks_here = |word: &str| match name {
        COMMITS => word == PICKS_LINES_IN_COMMIT,
        _ => PICKS_LINES_IN_ADD.contains(&word),
    };
    (name == COMMITS || STAGES.contains(&name))
        && !arguments
            .iter()
            .map(String::as_str)
            .take_while(|word| *word != ENDS_THE_FLAGS)
            .any(|word| PICKS_LINES.contains(&word) || picks_here(word))
}

#[derive(Default)]
struct Taken {
    staged: BTreeSet<PathBuf>,
    committed: BTreeSet<PathBuf>,
    unstaged_by_the_call: BTreeSet<PathBuf>,
    gone_by_the_call: BTreeSet<PathBuf>,
}

impl Taken {
    fn add(&mut self, act: Act, takes_whole_files: bool) {
        match act {
            Act::Stages { files } if takes_whole_files => {
                for file in files {
                    self.unstaged_by_the_call.remove(&file);
                    if !self.gone_by_the_call.contains(&file) {
                        self.staged.insert(file);
                    }
                }
            }
            Act::Commits { files } if takes_whole_files => {
                self.committed.extend(files.into_iter().filter(|file| {
                    !self.gone_by_the_call.contains(file)
                        && !self.unstaged_by_the_call.contains(file)
                }));
            }
            Act::Unstages { files } => self.unstaged_by_the_call.extend(files),
            Act::Discards { files }
            | Act::RemovesUntracked { files }
            | Act::Stashes(Stash::Puts { files }) => self.gone_by_the_call.extend(files),
            _ => {}
        }
    }

    fn files(&self) -> Vec<&Path> {
        self.staged
            .union(&self.committed)
            .map(PathBuf::as_path)
            .collect()
    }
}

fn taken_by_tree(asked: &Asked<'_>) -> anyhow::Result<BTreeMap<PathBuf, Taken>> {
    let mut trees: BTreeMap<PathBuf, Taken> = BTreeMap::new();
    for found in asked.ran_in_folders() {
        let Some(folder) = found.folder else {
            continue;
        };
        let Some(call) = what_git_would_do(&found.ran, &folder)? else {
            continue;
        };
        let tree = call.checkout.and_then(|checkout| checkout.work_tree);
        if let (Some(tree), Does::Acts(acts)) = (tree, call.does) {
            let taken = trees.entry(tree).or_default();
            for act in acts {
                taken.add(act, takes_whole_files(&found.ran.args));
            }
        }
    }
    Ok(trees)
}

struct Sorted<'a> {
    tree: &'a Path,
    is_where_the_session_is: bool,
    taken: &'a Taken,
    own: Vec<&'a Path>,
    untouched: Vec<&'a Path>,
    mixed: Vec<&'a Path>,
    not_known: Vec<&'a Path>,
}

fn advice_for_each_tree(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
    advises: fn(&Sorted<'_>) -> Option<Advice>,
) -> anyhow::Result<Option<Advice>> {
    let event = asked.event();
    if !anything_was_changed_before(hand, event.app, &event.session)? {
        return Ok(None);
    }
    let mut all: Option<Advice> = None;
    for (tree, taken) in &taken_by_tree(asked)? {
        let files = taken.files();
        let whole: Vec<PathBuf> = files.iter().map(|file| tree.join(file)).collect();
        let told = changed_before_each(hand, event.app, &event.session, &whole)?;
        let those = |wanted: ChangedBefore| {
            files
                .iter()
                .zip(&told)
                .filter(|(_, told)| **told == wanted)
                .map(|(file, _)| *file)
                .collect()
        };
        let sorted = Sorted {
            tree,
            is_where_the_session_is: event.folder.canonicalize().ok() == tree.canonicalize().ok(),
            taken,
            own: those(ChangedBefore::No),
            untouched: those(ChangedBefore::AndUntouchedSince),
            mixed: those(ChangedBefore::AndSince),
            not_known: those(ChangedBefore::NotKnown),
        };
        if let Some(advice) = advises(&sorted) {
            all = Some(match all {
                None => advice,
                Some(before) => Advice {
                    reason: format!("{} {}", before.reason, advice.reason),
                    instead: format!("{} {}", before.instead, advice.instead),
                },
            });
        }
    }
    Ok(all)
}

fn refuses_the_untouched(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Advice>> {
    advice_for_each_tree(asked, hand, |sorted| {
        (!sorted.untouched.is_empty()).then(|| Advice {
            reason: format!(
                "Not run: it would take in what was changed before this session began and what the session never touched: {}.",
                named(&sorted.untouched)
            ),
            instead: sorted.how_to_take_only_its_own(),
        })
    })
}

fn warns_of_the_mixed(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Advice>> {
    advice_for_each_tree(asked, hand, |sorted| {
        (!sorted.mixed.is_empty()).then(|| Advice {
            reason: format!(
                "Changed before this session began, and again by it, so that taking the whole file takes both: {}.",
                named(&sorted.mixed)
            ),
            instead: format!(
                "Read `{}`. If some of it is not yours to commit, stage only your lines with `git add -p`, or tell the person you work for that both went in.",
                sorted.git(&["diff", "HEAD"], &sorted.mixed[..sorted.mixed.len().min(NAMED_AT_MOST)])
            ),
        })
    })
}

impl Sorted<'_> {
    fn git(&self, does: &[&str], files: &[&Path]) -> String {
        let mut words = vec![String::from("git")];
        if !self.is_where_the_session_is {
            words.extend([String::from("-C"), self.tree.display().to_string()]);
        }
        let names: Vec<String> = files
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        if names
            .iter()
            .any(|name| name.starts_with(':') || name.contains(READ_AS_A_PATTERN))
        {
            words.push(String::from("--literal-pathspecs"));
        }
        words.extend(does.iter().map(|word| (*word).to_owned()));
        words.push(String::from(ENDS_THE_FLAGS));
        words.extend(names);
        shell_join(&words)
    }

    fn how_to_take_only_its_own(&self) -> String {
        let mut says = Vec::new();
        if self.own.is_empty() {
            says.push(String::from(
                "Nothing else it would take is known to be only this session's work.",
            ));
        } else if self.own.len() > OFFERED_AT_MOST {
            says.push(format!(
                "Name your own {} files in `git add --` instead of sweeping. The first are {}.",
                self.own.len(),
                named(&self.own)
            ));
        } else {
            says.push(self.the_lines());
        }
        if !self.mixed.is_empty() {
            says.push(format!(
                "Left out, since they also hold earlier changes: {}.",
                named(&self.mixed)
            ));
        }
        if !self.not_known.is_empty() {
            says.push(format!(
                "Left out, since they may have been there before: {}. Add those you know are yours.",
                named(&self.not_known)
            ));
        }
        says.push(String::from(
            "If the earlier changes should go in too, ask the person you work for to commit them.",
        ));
        says.join(" ")
    }

    fn the_lines(&self) -> String {
        let can_be_added: Vec<&Path> = self
            .own
            .iter()
            .copied()
            .filter(|file| {
                self.taken.staged.contains(*file) || self.tree.join(file).symlink_metadata().is_ok()
            })
            .collect();
        let adds = self.git(&["add"], &can_be_added);
        let is_in_the_commit = |file: &&Path| self.taken.committed.contains(*file);
        if !self.untouched.iter().any(is_in_the_commit) {
            return format!("Take only your own: `{adds}`.");
        }
        let commits = self.git(&["commit"], &self.own);
        let commits = format!(
            "`{commits}`, with your message before the `--` and without `-a`, which leaves out what else is staged"
        );
        if can_be_added.is_empty() {
            format!("Commit only your own: {commits}.")
        } else {
            format!("Take only your own: `{adds}`, then {commits}.")
        }
    }
}

fn named(files: &[&Path]) -> String {
    let mut names: Vec<String> = files
        .iter()
        .take(NAMED_AT_MOST)
        .map(|file| file.display().to_string())
        .collect();
    if files.len() > NAMED_AT_MOST {
        names.push(format!("and {} more", files.len() - NAMED_AT_MOST));
    }
    names.join(", ")
}
