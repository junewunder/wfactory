mod given;
mod narrower;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::opened_session::State;
use store::Store;
use together::{Left, Others, Session, Worked};
use wf::first_look::WorkTree;
use wf::guard::{Advice, Answer, Asked, Example, Examples, Followed, Found, Guard, Pattern, ToLog};
use wf::hook::{App, Event, KeptForSession, Moment};
use wf::report::shell::git::{Act, Does, Stash};
use wf::report::shell::{Ran, RanIn};
use wf::{DATABASE_FILE, Hand, shell_join};

use self::narrower::{
    OwnFiles, Switching, for_files, is_a_hard_reset, paths_whose_staged_files_it_takes,
    takes_ignored, takes_only_staged, takes_untracked,
};
use crate::git::what_git_would_do;
use crate::git_words::{named, subcommand};
use crate::shared_stash::puts_away;
use crate::uncommitted::always_discards;

const SWITCHES: [&str; 2] = ["switch", "checkout"];
const STAGES: [&str; 2] = ["add", "stage"];
const STAGES_ALL: [&str; 2] = ["add", "--all"];
const DIR: &str = "others-work-told";
const OPEN_WITH_NO_KNOWN_PROCESS_FOR: SignedDuration = SignedDuration::from_mins(30);

pub fn guard() -> Guard {
    Guard {
        name: String::from("others-work"),
        stops: Pattern::Where(|asked| asked.ran().iter().any(acts_on_a_whole_checkout)),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This acts on what another open session is working on in this checkout.",
            ),
            instead: String::from(
                "Name only this session's own files, or use a work tree of your own instead of a branch switch.",
            ),
        },
        examples: Examples {
            stopped: [
                "git stash",
                "git stash -u",
                "git stash push -m wip",
                "git stash branch fix",
                "git restore .",
                "git reset --hard",
                "git clean -fd",
                "git checkout -- src/a.rs",
                "git checkout main",
                "git checkout -b new",
                "git switch main",
                "git switch -c new",
                "cd a && git -C ../b stash",
                "bash -c 'git switch main'",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git stash list",
                "git stash pop",
                "git restore --staged a",
                "git reset HEAD~1",
                "git clean -nd",
                "git commit -m 'git stash'",
                "git worktree add ../b",
                "git branch new",
                "echo git switch main",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(refuses_what_is_anothers),
        follows_commands: Some(notes_what_it_told),
        after_the_call: None,
        at_git: None,
    }
}

fn acts_on_a_whole_checkout(ran: &Ran) -> bool {
    ran.program == "git" && (always_discards(ran) || puts_away(ran) || may_switch(ran))
}

fn may_switch(ran: &Ran) -> bool {
    subcommand(&ran.args).is_some_and(|(name, args)| {
        SWITCHES.contains(&name)
            || (name == "stash" && args.first().is_some_and(|does| does == "branch"))
    })
}

fn stages(ran: &Ran) -> bool {
    ran.program == "git" && subcommand(&ran.args).is_some_and(|(name, _)| STAGES.contains(&name))
}

fn acts_of(ran: &Ran, folder: &Path) -> anyhow::Result<Option<Vec<Act>>> {
    let does = what_git_would_do(ran, folder)?.map(|git| git.does);
    Ok(match does {
        Some(Does::Acts(acts)) => Some(acts),
        Some(Does::OnlyReads) => Some(Vec::new()),
        _ => None,
    })
}

fn staged_by(acts: Vec<Act>) -> BTreeSet<PathBuf> {
    acts.into_iter()
        .filter_map(|act| match act {
            Act::Stages { files, .. } => Some(files),
            _ => None,
        })
        .flatten()
        .collect()
}

fn git_with(args: Vec<String>) -> Ran {
    Ran {
        program: String::from("git"),
        args_as_sh_splits_them: args.clone(),
        args,
        paths_named: Vec::new(),
        read_from: Vec::new(),
        code: None,
    }
}

fn git(words: &[&str]) -> Ran {
    git_with(words.iter().map(|word| (*word).to_owned()).collect())
}

fn has_been_read<T>(read: Option<T>, asked: &str, top: &Path) -> anyhow::Result<T> {
    read.with_context(|| {
        format!(
            "git does not say what `git {asked}` in {} takes",
            top.display()
        )
    })
}

#[derive(Default)]
struct Added {
    all: Staged,
    untracked: Staged,
}

impl Added {
    fn add(&mut self, does: Does, top: &Path) -> anyhow::Result<()> {
        let (acts, all, new) = match does {
            Does::OnlyReads => return Ok(()),
            Does::Acts(acts) => (acts, &mut self.all.surely, &mut self.untracked.surely),
            _ => {
                let acts = acts_of(&git(&STAGES_ALL), top)?;
                let acts = has_been_read(acts, &STAGES_ALL.join(" "), top)?;
                (acts, &mut self.all.perhaps, &mut self.untracked.perhaps)
            }
        };
        for act in acts {
            if let Act::Stages {
                files, untracked, ..
            } = act
            {
                all.extend(files);
                new.extend(untracked);
            }
        }
        Ok(())
    }
}

impl Staged {
    fn is_empty(&self) -> bool {
        self.surely.is_empty() && self.perhaps.is_empty()
    }

    fn among(&self, files: &BTreeSet<PathBuf>) -> Staged {
        Staged {
            surely: self.surely.intersection(files).cloned().collect(),
            perhaps: self.perhaps.intersection(files).cloned().collect(),
        }
    }
}

fn open_sessions(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<BTreeSet<Session>> {
    let database = hand.state_dir().join(DATABASE_FILE);
    if !database.exists() {
        return Ok(BTreeSet::new());
    }
    let store = Store::open_to_read(&database)?;
    let app = event.app.to_string();
    let own_process = event.app.session_process();
    let was_here_before = |opened: &tracker::OpenedSession| {
        event.app == App::ClaudeCode
            && opened.app == app
            && own_process.is_some()
            && opened.process == own_process
    };
    Ok(tracker::opened_sessions(store.sql()?)?
        .into_iter()
        .filter(|opened| is_open(opened, hand.now()) && !was_here_before(opened))
        .map(|opened| Session {
            app: opened.app,
            id: opened.session,
        })
        .filter(|session| *session != Session::of(event))
        .collect())
}

fn is_open(opened: &tracker::OpenedSession, now: Timestamp) -> bool {
    opened.state == State::Open
        && match opened.process {
            Some(process) => process.still_runs(),
            None => now.duration_since(opened.seen_at) < OPEN_WITH_NO_KNOWN_PROCESS_FOR,
        }
}

type AlreadyTold = BTreeSet<(String, PathBuf)>;

struct Told {
    surely: bool,
    about: AlreadyTold,
    advice: Advice,
}

#[derive(Debug, Clone, Default)]
struct Staged {
    surely: BTreeSet<PathBuf>,
    perhaps: BTreeSet<PathBuf>,
}

struct Taking {
    would: &'static str,
    files: BTreeSet<PathBuf>,
    unsure: BTreeSet<PathBuf>,
    to_stage_first: BTreeSet<PathBuf>,
}

struct Call<'a> {
    ran: &'a Ran,
    folder: &'a Path,
    staged: &'a Staged,
    tree: &'a WorkTree,
    is_here: bool,
    others: &'a Others,
}

fn already_told(event: &Event, hand: &Hand<'_, ()>) -> KeptForSession {
    KeptForSession::in_folder(hand.state_dir(), DIR, &event.session)
}

fn notes_what_it_told(followed: &Followed<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Vec<ToLog>> {
    let event = followed.event;
    if followed.is_refused {
        together::was_refused(event, hand.state_dir())?;
    }
    if !followed.has_spoken || !matches!(event.moment, Moment::BeforeTool(_)) {
        return Ok(Vec::new());
    }
    let unsure: AlreadyTold = told_of(event, followed.ran_in_folders(), hand)?
        .into_iter()
        .filter(|told| !told.surely)
        .flat_map(|told| told.about)
        .collect();
    if !unsure.is_empty() {
        let kept = already_told(event, hand);
        let _locked = kept.lock()?;
        let mut all: AlreadyTold = kept.read()?;
        all.extend(unsure);
        kept.write(&all, hand.now())?;
    }
    Ok(Vec::new())
}

fn told_of(event: &Event, ran: Vec<RanIn>, hand: &Hand<'_, ()>) -> anyhow::Result<Vec<Told>> {
    let open = open_sessions(event, hand)?;
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let here = event.folder.canonicalize().ok();
    let mut told: Vec<Told> = Vec::new();
    let mut staged: BTreeMap<PathBuf, Added> = BTreeMap::new();
    for found in ran {
        let Some(folder) = found
            .folder
            .filter(|_| stages(&found.ran) || acts_on_a_whole_checkout(&found.ran))
        else {
            continue;
        };
        let Some(git) = what_git_would_do(&found.ran, &folder)? else {
            continue;
        };
        let top = git.checkout.and_then(|checkout| checkout.work_tree);
        let Some(tree) = top.and_then(|top| WorkTree::around(&top)) else {
            continue;
        };
        let staged_here = staged.entry(tree.folder().to_path_buf()).or_default();
        if stages(&found.ran) {
            staged_here.add(git.does, tree.folder())?;
            continue;
        }
        let others = Others::in_tree(hand.state_dir(), &tree, &Session::of(event), &open)?;
        let call = Call {
            ran: &found.ran,
            folder: &folder,
            staged: if takes_only_staged(&found.ran) {
                &staged_here.all
            } else {
                &staged_here.untracked
            },
            is_here: here.as_deref() == Some(tree.folder()),
            tree: &tree,
            others: &others,
        };
        told.extend(call.told(&git.does)?);
    }
    Ok(told)
}

fn refuses_what_is_anothers(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let event = asked.event();
    let mut told = told_of(event, asked.ran_in_folders(), hand)?;
    if told.iter().any(|told| !told.surely) {
        let already: AlreadyTold = already_told(event, hand).read()?;
        told.retain(|told| told.surely || !told.about.is_subset(&already));
    }
    Ok((!told.is_empty()).then(|| {
        let reasons: Vec<&str> = told.iter().map(|told| &*told.advice.reason).collect();
        let instead: Vec<&str> = told.iter().map(|told| &*told.advice.instead).collect();
        Found {
            answer: if told.iter().any(|told| told.surely) {
                Answer::Refuse
            } else {
                Answer::RefuseOnce
            },
            advice: Advice {
                reason: reasons.join(" "),
                instead: instead.join(" "),
            },
        }
    }))
}

impl Call<'_> {
    fn told(&self, does: &Does) -> anyhow::Result<Option<Told>> {
        let acts: &[Act] = match does {
            Does::OnlyReads => return Ok(None),
            Does::Acts(acts) => acts,
            _ => &[],
        };
        let to = acts.iter().find_map(|act| match act {
            Act::Switches { to } => Some(to.as_str()),
            _ => None,
        });
        let switching = Switching::of(self.ran, to);
        let is_unread = !matches!(does, Does::Acts(_));
        if let Some(switching) = switching.filter(|_| to.is_some() || is_unread) {
            let stays = !switching.moves_even_to_the_same()
                && to.is_some()
                && to == self.branch().as_deref();
            if !stays {
                return Ok(self.would_switch(&switching));
            }
        }
        for taking in self.takings(does)? {
            let files: Vec<PathBuf> = taking.files.iter().cloned().collect();
            let left = self.others.have_uncommitted(&files)?;
            if !left.is_empty() {
                return Ok(Some(self.would_take(&taking, &files, &left)));
            }
        }
        Ok(None)
    }

    fn takings(&self, does: &Does) -> anyhow::Result<Vec<Taking>> {
        let widest;
        let (acts, is_read) = match does {
            Does::Acts(acts) => (acts, true),
            _ => {
                widest = self.at_most()?;
                (&widest, false)
            }
        };
        let is_sure = is_read || is_a_hard_reset(self.ran);
        let mut staged = self.staged_it_takes(is_read)?;
        let mut takings = Vec::new();
        for act in acts {
            let (files, would, takes_the_staged) = match act {
                Act::Discards { files } => (files, "discard", true),
                Act::RemovesUntracked { files } => (files, "delete", false),
                Act::Stashes(Stash::Puts { files, .. }) => (files, "stash away", true),
                _ => continue,
            };
            let mut files: BTreeSet<PathBuf> = files.iter().cloned().collect();
            let mut unsure = if is_sure {
                BTreeSet::new()
            } else {
                files.clone()
            };
            let mut to_stage_first = BTreeSet::new();
            if takes_the_staged {
                let Staged { surely, perhaps } = std::mem::take(&mut staged);
                let only_perhaps = perhaps.difference(&surely).cloned();
                unsure.extend(only_perhaps.filter(|file| !files.contains(file)));
                if !is_sure {
                    unsure.extend(surely.iter().cloned());
                }
                let all = surely.into_iter().chain(perhaps);
                to_stage_first = all.filter(|file| !files.contains(file)).collect();
                files.extend(to_stage_first.iter().cloned());
            }
            takings.push(Taking {
                would,
                files,
                unsure,
                to_stage_first,
            });
        }
        Ok(takings)
    }

    fn at_most(&self) -> anyhow::Result<Vec<Act>> {
        let widest: &[&str] = match subcommand(&self.ran.args) {
            Some(("clean", _)) if takes_ignored(self.ran) => &["clean", "-fdx"],
            Some(("clean", _)) => &["clean", "-fd"],
            Some(("stash", _)) if takes_untracked(self.ran) => &["stash", "push", "-u"],
            Some(("stash", _)) => &["stash", "push"],
            _ => &["reset", "--hard"],
        };
        let top = self.tree.folder();
        has_been_read(acts_of(&git(widest), top)?, &widest.join(" "), top)
    }

    fn staged_it_takes(&self, is_read: bool) -> anyhow::Result<Staged> {
        if self.staged.is_empty() {
            return Ok(Staged::default());
        }
        let Some(paths) = paths_whose_staged_files_it_takes(self.ran, self.tree) else {
            return Ok(Staged::default());
        };
        if paths.is_empty() || !is_read {
            return Ok(self.staged.clone());
        }
        let after = subcommand(&self.ran.args).map_or(0, |(_, args)| args.len() + 1);
        let mut args = self.ran.args[..self.ran.args.len() - after].to_vec();
        args.extend(STAGES_ALL.map(str::to_owned));
        args.push(String::from("--"));
        args.extend(paths);
        Ok(match acts_of(&git_with(args), self.folder)? {
            Some(acts) => self.staged.among(&staged_by(acts)),
            None => self.staged.clone(),
        })
    }

    fn branch(&self) -> Option<String> {
        let asked = ["symbolic-ref", "--quiet", "--short", "HEAD"];
        let answer = self.tree.git(&asked, None, None).ok()?;
        Some(String::from_utf8_lossy(&answer).trim().to_owned())
    }

    fn as_written(&self) -> String {
        shell_join(&[&[String::from("git")], &self.ran.args[..]].concat())
    }

    fn elsewhere(&self) -> Option<&Path> {
        (!self.is_here).then(|| self.tree.folder())
    }

    fn would_switch(&self, switching: &Switching) -> Option<Told> {
        let worked = self.others.have_worked();
        let who: Vec<String> = worked.iter().map(what_it_did).collect();
        let surely = worked.iter().any(|worked| worked.surely);
        (!worked.is_empty()).then(|| Told {
            surely,
            about: worked
                .iter()
                .map(|worked| (worked.session.id.clone(), self.tree.folder().to_path_buf()))
                .collect(),
            advice: Advice {
                reason: format!(
                    "`{}` would switch the branch of {} under another open session, and its next commit would land there: {}.",
                    self.as_written(),
                    self.tree.top,
                    who.join("; "),
                ),
                instead: format!(
                    "Leave this checkout on its branch and use a work tree of your own: `{}`.",
                    switching.in_a_new_work_tree(self.tree, self.elsewhere())
                ),
            },
        })
    }

    fn would_take(&self, taking: &Taking, files: &[PathBuf], left: &[Left]) -> Told {
        let theirs: BTreeSet<&PathBuf> = left.iter().flat_map(|left| &left.files).collect();
        let is_sure_to_take = |file: &&PathBuf| !taking.unsure.contains(*file);
        let surely = left
            .iter()
            .any(|left| left.surely && left.files.iter().any(|file| is_sure_to_take(&file)));
        let would = if theirs.iter().any(is_sure_to_take) {
            "would"
        } else {
            "may"
        };
        let whose: Vec<String> = left
            .iter()
            .map(|left| {
                let may_be = if left.surely { "" } else { "may be " };
                format!(
                    "{} {may_be}of {}",
                    names_of(&left.files),
                    in_words(&left.session)
                )
            })
            .collect();
        let mut own = self.others.own_among(files);
        own.retain(|file| !theirs.contains(file));
        let instead = if own.is_empty() {
            String::from(
                "Nothing else it takes is known to be this session's work, so leave those files as they are.",
            )
        } else {
            for_files(
                self.ran,
                self.tree,
                self.elsewhere(),
                &OwnFiles {
                    all: &own,
                    to_stage_first: &taking.to_stage_first,
                },
            )
        };
        Told {
            surely,
            about: left
                .iter()
                .flat_map(|left| {
                    left.files
                        .iter()
                        .map(|file| (left.session.id.clone(), self.tree.folder().join(file)))
                })
                .collect(),
            advice: Advice {
                reason: format!(
                    "`{}` {would} {} uncommitted work in {} that another open session is still at: {}.",
                    self.as_written(),
                    taking.would,
                    self.tree.top,
                    whose.join("; "),
                ),
                instead,
            },
        }
    }
}

fn in_words(session: &Session) -> String {
    format!("session {} ({})", session.id, session.app)
}

fn names_of(files: &[PathBuf]) -> String {
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    named(&files)
}

fn what_it_did(worked: &Worked) -> String {
    let may_have = if worked.surely { "" } else { "may have " };
    let mut did = Vec::new();
    if !worked.files.is_empty() {
        did.push(format!("changed {}", names_of(&worked.files)));
    }
    match worked.commits {
        0 => {}
        1 => did.push(String::from("made 1 commit")),
        many => did.push(format!("made {many} commits")),
    }
    format!(
        "{} {may_have}{}",
        in_words(&worked.session),
        did.join(" and ")
    )
}

#[cfg(test)]
mod tests {
    use os::Process;
    use tracker::{OpenedSession, OpenedSessionId, ReachedBy};

    use super::*;

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads from /proc when a process started"
    )]
    fn a_session_whose_process_is_gone_or_that_went_silent_with_none_known_is_not_open() {
        let now = Timestamp::from_second(1_000_000).unwrap();
        let seen = |process, minutes_ago| OpenedSession {
            id: OpenedSessionId(1),
            app: App::ClaudeCode.to_string(),
            session: String::from("other"),
            thread: None,
            checkout: PathBuf::from("/w"),
            state: State::Open,
            reached_by: ReachedBy::Hooks,
            started_at: now,
            seen_at: now - SignedDuration::from_mins(minutes_ago),
            ended_at: None,
            process,
            parent: None,
        };
        let running = Process::running(std::process::id()).unwrap();
        let gone = Process {
            started: running.started - 1,
            ..running
        };
        assert!(is_open(&seen(Some(running), 600), now));
        assert!(!is_open(&seen(Some(gone), 0), now));
        assert!(is_open(&seen(None, 29), now));
        assert!(!is_open(&seen(None, 31), now));
        let ended = OpenedSession {
            state: State::Ended,
            ..seen(Some(running), 0)
        };
        assert!(!is_open(&ended, now));
    }
}
