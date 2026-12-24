use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use wf::Hand;
use wf::guard::{Advice, Answer, Asked, Example, Examples, Found, Guard, Pattern};
use wf::report::shell::Ran;
use wf::report::shell::git::{Act, Does, what_git_would_do};

use crate::git::{Git, fields, path_of, top_of};
use crate::git_words::subcommand;
use crate::kept::{self, Before};

pub const MOST_UNTRACKED_BYTES: u64 = 200 * BYTES_IN_A_MEGABYTE;
const BYTES_IN_A_MEGABYTE: u64 = 1_000_000;
const LARGEST_NAMED: usize = 5;
const NOT_KEPT_NAMED: usize = 5;
const LONGEST_TIME_TO_ANSWER: Duration = Duration::from_millis(200);
const SHARE_OF_THE_TIME_TO_ANSWER: u32 = 5;
const WHERE_THE_CHECKOUT_BEGINS: &str = "$(git rev-parse --show-toplevel)";
const HERE: &[u8] = b"./";
const SHELLS: [&str; 4] = ["bash", "sh", "zsh", "dash"];
const FILLED_IN_BY_THE_SHELL: [char; 3] = ['$', '`', '{'];

pub fn guard() -> Guard {
    Guard {
        name: String::from("uncommitted"),
        stops: Pattern::Where(may_discard),
        answer: Answer::Warn,
        advice: Advice {
            reason: String::from("This git command discards uncommitted work."),
            instead: String::from(
                "Get it back with kept restore, which kept list names a copy for.",
            ),
        },
        examples: Examples {
            stopped: [
                "git reset --hard",
                "git reset -q --hard HEAD~1",
                "git checkout -- src/a.rs",
                "git checkout main",
                "cd ../b && git checkout .",
                "git restore .",
                "git restore --staged --worktree a",
                "git -C ../b clean -fd",
                "git switch --discard-changes main",
                "git rm -rf old",
                "bash -c 'git clean -fdx'",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git reset HEAD~1",
                "git reset --soft HEAD~1",
                "git restore --staged a",
                "git restore -S a",
                "git switch main",
                "git checkout -b fix",
                "git rm old",
                "git commit -m 'git reset --hard'",
                "echo git clean -fd",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(copies_what_is_lost),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Discards {
    Never,
    Perhaps,
    Always,
}

fn discards(git_arguments: &[String]) -> Discards {
    let Some((name, args)) = subcommand(git_arguments) else {
        return Discards::Never;
    };
    let flags = || args.iter().take_while(|arg| *arg != "--");
    let long = |start: &str| flags().any(|arg| arg.starts_with(start));
    let short = |letter: char| {
        flags().any(|arg| {
            arg.strip_prefix('-')
                .is_some_and(|letters| !letters.starts_with('-') && letters.contains(letter))
        })
    };
    let is_forced = || short('f') || args.iter().any(|arg| arg == "--force");
    let when = |discards: bool| {
        if discards {
            Discards::Always
        } else {
            Discards::Never
        }
    };
    match name {
        "clean" => Discards::Always,
        "reset" => when(long("--h") || long("--me")),
        "restore" => when(!(long("--st") || short('S')) || long("--w") || short('W')),
        "switch" => when(is_forced() || long("--di")),
        "rm" => when(is_forced()),
        "checkout" if is_forced() || args.iter().any(|arg| arg == "--" || arg == ".") => {
            Discards::Always
        }
        "checkout" if short('b') || short('B') || long("--orphan") => Discards::Never,
        "checkout" => Discards::Perhaps,
        _ => Discards::Never,
    }
}

fn may_discard(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .any(|ran| ran.program == "git" && discards(&ran.args) != Discards::Never)
}

fn copies_what_is_lost(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let event = asked.event();
    let call = Call {
        ran: asked.ran().to_vec(),
        folder: event.folder.clone(),
        session: event.session.clone(),
        command: asked.command().unwrap_or_default().to_owned(),
        now: hand.now(),
    };
    Ok(match asked.time_left() {
        Some(left) => in_time(left, move || call.answer()),
        None => call.answer(),
    }
    .unwrap_or_else(|error| Some(no_copy(&format!("{error:#}")))))
}

fn in_time<T: Send + 'static>(
    left: Duration,
    look: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let to_answer = LONGEST_TIME_TO_ANSWER.min(left / SHARE_OF_THE_TIME_TO_ANSWER);
    let limit = left.saturating_sub(to_answer);
    let (sender, answers) = mpsc::channel();
    std::thread::Builder::new()
        .name(String::from("uncommitted copy"))
        .spawn(move || sender.send(look()))
        .context("cannot start the thread that makes the copy")?;
    match answers.recv_timeout(limit) {
        Ok(answer) => answer,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            anyhow::bail!("it was not done within the {limit:.1?} this hook has")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("making it panicked"),
    }
}

fn no_copy(why: &str) -> Found {
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    Found {
        answer: Answer::Warn,
        advice: Advice {
            reason: format!(
                "wf made no copy of the uncommitted files this git command may discard: {why}."
            ),
            instead: String::from("What it discards cannot be brought back with kept restore."),
        },
    }
}

struct Call {
    ran: Vec<Ran>,
    folder: PathBuf,
    session: String,
    command: String,
    now: Timestamp,
}

#[derive(Default)]
struct Lost {
    in_checkouts: BTreeMap<PathBuf, LostHere>,
    somewhere_unknown: bool,
}

#[derive(Default)]
struct LostHere {
    discarded: BTreeSet<PathBuf>,
    untracked: BTreeSet<PathBuf>,
    staged_or_unstaged_first: BTreeSet<PathBuf>,
    ignored: Vec<String>,
    is_acted_on: bool,
}

impl Call {
    fn answer(&self) -> anyhow::Result<Option<Found>> {
        let mut lost = self.lost()?;
        lost.in_checkouts.retain(|_, here| here.is_acted_on);
        for (top, here) in &mut lost.in_checkouts {
            here.leave_out_ignored(top)?;
            if let Some(refused) = here.too_large(top) {
                return Ok(Some(refused));
            }
        }
        let mut told = Vec::new();
        for (top, here) in lost.in_checkouts {
            let kept = self.keep(&top, here);
            told.extend(kept.unwrap_or_else(|error| Some(no_copy(&format!("{error:#}")))));
        }
        if lost.somewhere_unknown {
            told.push(no_copy("its text does not say which checkout it acts in"));
        }
        Ok(joined(told))
    }

    fn keep(&self, top: &Path, here: LostHere) -> anyhow::Result<Option<Found>> {
        let mut files = here.discarded;
        files.extend(here.untracked);
        files.extend(here.staged_or_unstaged_first);
        let before = Before {
            checkout: top.to_string_lossy().into_owned(),
            session: self.session.clone(),
            command: self.command.clone(),
            not_kept: here.ignored,
        };
        let Some(copy) = kept::keep(top, &files, before, self.now)? else {
            return Ok(None);
        };
        if let Err(error) = kept::drop_old(top, self.now) {
            tracing::warn!(name: "kept.not_dropped", error = format!("{error:#}"), "kept.not_dropped");
        }
        let factory = wf::executable()?.to_string_lossy().into_owned();
        let command = [
            &factory,
            "kept",
            "restore",
            &copy.id,
            "--checkout",
            &copy.before.checkout,
        ]
        .map(str::to_owned);
        let not_kept = &copy.before.not_kept;
        let not_kept = if not_kept.is_empty() {
            String::new()
        } else {
            let more = not_kept.len().saturating_sub(NOT_KEPT_NAMED);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            let named = not_kept[..not_kept.len().min(NOT_KEPT_NAMED)].join(", ");
            format!(" Not in the copy: {named}{more}.")
        };
        let count = copy.files.len();
        Ok(Some(Found {
            answer: Answer::Warn,
            advice: Advice {
                reason: format!(
                    "wf copied {count} uncommitted file{} in {} before this git command.",
                    if count == 1 { "" } else { "s" },
                    copy.before.checkout
                ),
                instead: format!(
                    "To get what it discards back, run: {}{}",
                    lane::shell_join(&command),
                    not_kept
                ),
            },
        }))
    }

    fn lost(&self) -> anyhow::Result<Lost> {
        let mut lost = Lost::default();
        let mut folders = Folders::from(&self.folder, self.leaves_a_folder_again());
        for ran in &self.ran {
            if matches!(ran.program.as_str(), "cd" | "pushd" | "popd") {
                folders.follow(ran);
                continue;
            }
            if ran.program != "git" {
                continue;
            }
            let discards = discards(&ran.args);
            let changes_the_index = subcommand(&ran.args).is_some_and(|(name, _)| {
                matches!(name, "add" | "stage" | "reset" | "rm" | "restore")
            });
            if discards == Discards::Never && !changes_the_index {
                continue;
            }
            let is_filled_in = ran
                .args
                .iter()
                .any(|arg| arg.contains(FILLED_IN_BY_THE_SHELL));
            if folders.is_lost {
                lost.somewhere_unknown |= discards == Discards::Always;
                continue;
            }
            for folder in folders.git_may_run_in() {
                lost.add(ran, folder, discards, is_filled_in)?;
            }
        }
        Ok(lost)
    }

    fn leaves_a_folder_again(&self) -> bool {
        let text = self.command.replace(WHERE_THE_CHECKOUT_BEGINS, "");
        let mut before = None;
        let opens_a_subshell = text.chars().any(|c| {
            let opens =
                c == '(' && matches!(before, None | Some(';' | '&' | '|' | '(' | '{' | '$'));
            before = match c {
                '\n' => Some(';'),
                c if c.is_whitespace() => before,
                c => Some(c),
            };
            opens
        });
        opens_a_subshell
            || text.contains('`')
            || self
                .ran
                .iter()
                .any(|ran| SHELLS.contains(&ran.program.as_str()))
    }
}

impl Lost {
    fn add(
        &mut self,
        ran: &Ran,
        folder: &Path,
        discards: Discards,
        is_filled_in: bool,
    ) -> anyhow::Result<()> {
        let Some(call) = what_git_would_do(ran, folder)? else {
            return Ok(());
        };
        let Some(top) = call.checkout.and_then(|checkout| checkout.work_tree) else {
            self.somewhere_unknown |= is_filled_in && discards == Discards::Always;
            return Ok(());
        };
        let here = self.in_checkouts.entry(top.clone()).or_default();
        match call.does {
            Does::OnlyReads if !is_filled_in => {}
            Does::Acts(acts) if !is_filled_in || discards == Discards::Never => {
                for act in acts {
                    match act {
                        Act::Discards { files } => {
                            here.is_acted_on = true;
                            here.discarded.extend(files);
                        }
                        Act::RemovesUntracked { files } => {
                            here.is_acted_on = true;
                            here.untracked.extend(files);
                        }
                        Act::Stages { files } | Act::Unstages { files } => {
                            here.staged_or_unstaged_first.extend(files);
                        }
                        _ => {}
                    }
                }
            }
            _ if discards == Discards::Never => {}
            _ => {
                here.is_acted_on = true;
                let removes_untracked =
                    subcommand(&ran.args).is_some_and(|(name, _)| name == "clean");
                here.add_everything_uncommitted(&top, removes_untracked)?;
            }
        }
        Ok(())
    }
}

impl LostHere {
    fn add_everything_uncommitted(&mut self, top: &Path, untracked: bool) -> anyhow::Result<()> {
        let status = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--ignore-submodules=all",
            if untracked {
                "--untracked-files=all"
            } else {
                "--untracked-files=no"
            },
        ];
        for entry in fields(&Git::new(top, &status).bytes()?) {
            if let Some((how, path)) = entry.split_at_checked(3) {
                let files = if how.starts_with(b"?") {
                    &mut self.untracked
                } else {
                    &mut self.discarded
                };
                files.insert(path_of(path));
            }
        }
        Ok(())
    }

    fn leave_out_ignored(&mut self, top: &Path) -> anyhow::Result<()> {
        if self.untracked.is_empty() {
            return Ok(());
        }
        let mut asked = Vec::new();
        for path in &self.untracked {
            asked.extend(HERE);
            asked.extend(path.as_os_str().as_bytes());
            asked.push(0);
        }
        let ignored = Git::new(top, &["check-ignore", "-z", "--stdin"])
            .told(&asked)?
            .bytes_or_none_at_exit_1()?
            .unwrap_or_default();
        let ignored: BTreeSet<PathBuf> = fields(&ignored)
            .map(|path| path_of(path.strip_prefix(HERE).unwrap_or(path)))
            .collect();
        self.untracked.retain(|path| !ignored.contains(path));
        let kept: BTreeSet<&Path> = self
            .untracked
            .iter()
            .flat_map(|path| path.ancestors())
            .collect();
        let named: BTreeSet<String> = ignored
            .iter()
            .map(|path| {
                let folders = path.ancestors().skip(1);
                let whole_folder = folders
                    .take_while(|folder| {
                        !folder.as_os_str().is_empty()
                            && !kept.contains(folder)
                            && !top.join(folder).join(".git").exists()
                    })
                    .last();
                match whole_folder {
                    Some(folder) => format!("{}/ (ignored)", folder.display()),
                    None => format!("{} (ignored)", path.display()),
                }
            })
            .collect();
        self.ignored = named.into_iter().collect();
        Ok(())
    }

    fn too_large(&self, top: &Path) -> Option<Found> {
        let mut sizes: Vec<(u64, &Path)> = self
            .untracked
            .iter()
            .filter_map(|path| {
                let metadata = top.join(path).symlink_metadata().ok()?;
                Some((metadata.len(), path.as_path()))
            })
            .collect();
        let whole: u64 = sizes.iter().map(|(size, _)| size).sum();
        if whole <= MOST_UNTRACKED_BYTES {
            return None;
        }
        sizes.sort_by(|one, other| other.cmp(one));
        let largest: Vec<String> = sizes
            .iter()
            .take(LARGEST_NAMED)
            .map(|(size, path)| format!("{} ({} MB)", path.display(), megabytes(*size)))
            .collect();
        Some(Found {
            answer: Answer::Refuse,
            advice: Advice {
                reason: format!(
                    "Not run: the untracked files it would remove in {} hold {} MB, and wf copies at most {} MB before git removes them. The largest: {}.",
                    top.display(),
                    megabytes(whole),
                    megabytes(MOST_UNTRACKED_BYTES),
                    largest.join(", ")
                ),
                instead: String::from(
                    "Move or delete the large ones by name if they are yours to remove, or give git clean only the paths you mean, then run it again.",
                ),
            },
        })
    }
}

fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(BYTES_IN_A_MEGABYTE)
}

fn joined(told: Vec<Found>) -> Option<Found> {
    told.into_iter().reduce(|one, next| Found {
        answer: one.answer,
        advice: Advice {
            reason: format!("{} {}", one.advice.reason, one.advice.instead),
            instead: format!("{} {}", next.advice.reason, next.advice.instead),
        },
    })
}

struct Folders {
    visited: Vec<PathBuf>,
    may_be_in_any: bool,
    is_lost: bool,
}

impl Folders {
    fn from(folder: &Path, may_be_in_any: bool) -> Folders {
        Folders {
            visited: vec![folder.to_owned()],
            may_be_in_any,
            is_lost: false,
        }
    }

    fn git_may_run_in(&self) -> &[PathBuf] {
        if self.may_be_in_any {
            &self.visited
        } else {
            &self.visited[self.visited.len() - 1..]
        }
    }

    fn follow(&mut self, ran: &Ran) {
        let to = ran
            .args
            .iter()
            .find(|arg| *arg == "-" || !arg.starts_with('-'))
            .map_or("~", String::as_str);
        if ran.program == "popd" || to == "-" {
            self.may_be_in_any = true;
            return;
        }
        let Some(here) = self.visited.last() else {
            return;
        };
        let home = std::env::home_dir();
        let from_home = ["~", "$HOME", "${HOME}"].iter().find_map(|name| {
            let rest = to.strip_prefix(name)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/'))
        });
        let next = match (from_home, home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ if to == WHERE_THE_CHECKOUT_BEGINS => match top_of(here) {
                Ok(top) => top,
                Err(_) => return,
            },
            _ => here.join(to),
        };
        if next.is_dir() {
            self.is_lost &= from_home.is_none() && Path::new(to).is_relative();
            self.visited.retain(|folder| *folder != next);
            self.visited.push(next);
        } else if to.contains(FILLED_IN_BY_THE_SHELL) {
            self.is_lost = true;
        }
    }
}

#[cfg(test)]
mod tests;
