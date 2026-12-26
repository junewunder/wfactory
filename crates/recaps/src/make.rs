use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use facts::NamedChecks;
use jiff::Timestamp;
use secrets::Secrets;
use together::Note;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::evidence::{CheckRun, Evidence, MayChange, RanIn, Verdict};
use crate::recap::{
    ChangedSince, Check, Commit, Cut, File, MOST_CHECKS, MOST_COMMITS, MOST_FILES,
    MOST_FILES_OF_A_SUBAGENT, MOST_RUNNING, MOST_SUBAGENTS, MOST_TYPED, MOST_UNCOMMITTED, Made,
    Open, Recap, Report, Stands, Subagent, Typed, Uncommitted, counted, cut_to,
};
use crate::subagents::{Reported, Seen};
use crate::work::{Changes, commits, settled, trees, uncommitted};

const LONGEST_MESSAGE: usize = 240;
const LONGEST_NAME: usize = 160;
const LONGEST_DESCRIPTION: usize = 80;
const LONGEST_FILE_OF_A_SUBAGENT: usize = 60;
const LONGEST_START_OF_A_REPORT: usize = 100;
const LETTERS_OF_A_COMMIT: usize = 10;
const KNOWN_TO_CHECK: [&str; 16] = [
    "cargo test",
    "cargo nextest run",
    "cargo clippy",
    "cargo check",
    "pytest",
    "python -m pytest",
    "python3 -m pytest",
    "uv run pytest",
    "npm test",
    "npm run test",
    "pnpm test",
    "yarn test",
    "go test",
    "make test",
    "make check",
    "just test",
];

pub struct Asked<'a> {
    pub app: &'a str,
    pub session: &'a str,
    pub at: Timestamp,
    pub made: Made,
}

pub struct Text(Secrets);

pub fn checks_to_know<S>(hand: &Hand<'_, S>) -> NamedChecks {
    let known = KNOWN_TO_CHECK
        .iter()
        .map(|command| command.split(' ').map(str::to_owned).collect());
    let checks = hand.owner_checks().iter().map(|check| &check.run.command);
    let jobs = hand.owner_jobs().iter().map(|job| &job.command);
    NamedChecks::new(checks.chain(jobs).cloned().chain(known))
}

impl Text {
    pub fn near<'a>(folders: impl IntoIterator<Item = &'a Path>) -> Text {
        Text(lane::secrets_near(folders))
    }

    pub fn on_one_line(&self, text: &str) -> String {
        self.0
            .hide(text)
            .split(|letter: char| letter.is_whitespace() || letter.is_control())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn on_its_lines(&self, text: &str) -> String {
        let hidden = self.0.hide(text);
        let is_shown = |letter: &char| !letter.is_control() || ['\n', '\t'].contains(letter);
        hidden.chars().filter(is_shown).collect()
    }

    fn short(&self, text: &str, longest: usize) -> String {
        let line = self.on_one_line(text);
        let letters = line.chars().count();
        if letters <= longest {
            return line;
        }
        let start: String = line.chars().take(longest).collect();
        let more = counted((letters - longest) as u64, "more letter");
        format!("{start}… (+{more})")
    }

    fn name(&self, text: &str) -> String {
        self.short(text, LONGEST_NAME)
    }

    fn path(&self, file: &Path, folder: Option<&Path>) -> String {
        let below = folder.and_then(|folder| file.strip_prefix(folder).ok());
        self.name(&below.unwrap_or(file).to_string_lossy())
    }
}

fn named(name: &str, ran_in: &RanIn, folder: Option<&Path>, text: &Text) -> String {
    let ran_in = match ran_in {
        RanIn::TheSessionsFolder => None,
        RanIn::Folder(ran_in) if Some(ran_in.as_path()) == folder => None,
        RanIn::Folder(ran_in) => Some(text.path(ran_in, folder)),
        RanIn::NotKnown { .. } => Some(String::from("a folder not known")),
    };
    let name = text.name(name);
    match ran_in {
        Some(ran_in) => format!("{name} (in {ran_in})"),
        None => name,
    }
}

fn settled_in(ran_in: &RanIn, folder: Option<&Path>) -> RanIn {
    match (ran_in, folder) {
        (RanIn::Folder(ran_in), _) => RanIn::Folder(settled(ran_in)),
        (RanIn::TheSessionsFolder, Some(folder)) => RanIn::Folder(folder.to_path_buf()),
        (other, _) => other.clone(),
    }
}

fn changed_since(
    run: &CheckRun,
    evidence: &Evidence,
    changes: &Changes,
    folder: Option<&Path>,
) -> Option<ChangedSince> {
    let ended = run.ended?;
    let ran_in = match &run.ran_in {
        RanIn::TheSessionsFolder => folder,
        RanIn::Folder(ran_in) => Some(ran_in.as_path()),
        RanIn::NotKnown { .. } => None,
    };
    let tree = ran_in
        .filter(|folder| folder.is_dir())
        .and_then(WorkTree::around);
    let was_seen = |call: &MayChange| {
        tree.as_ref()
            .is_some_and(|tree| changes.all_were_seen_in(tree.folder(), call))
    };
    let more_may_have = evidence
        .may_change
        .iter()
        .filter(|call| run.call.is_none() || call.call != run.call)
        .filter(|call| call.ended.is_none_or(|over| over > ended.earliest))
        .any(|call| !was_seen(call));
    let in_doubt = changes.count_between(ended.earliest, Some(ended.latest));
    Some(match (in_doubt, run.began) {
        (0, _) => ChangedSince::ItsEnd {
            files: changes.count_between(ended.latest, None),
            more_may_have,
        },
        (_, Some(began)) => ChangedSince::ItsBeginning {
            files: changes.count_between(began, None),
            more_may_have,
        },
        (_, None) => ChangedSince::NotKnown,
    })
}

fn changed_while_it_ran(
    run: &CheckRun,
    since: Option<&ChangedSince>,
    changes: &Changes,
) -> Option<u64> {
    let began = run.began?;
    match since {
        Some(ChangedSince::ItsEnd { .. }) | None => {
            let ended = run.ended.map(|ended| ended.earliest);
            Some(changes.count_between(began, ended))
        }
        Some(ChangedSince::ItsBeginning { .. } | ChangedSince::NotKnown) => None,
    }
}

fn checks(
    evidence: &Evidence,
    changes: &Changes,
    folder: Option<&Path>,
    text: &Text,
) -> Vec<Check> {
    let every: Vec<CheckRun> = evidence
        .checks
        .iter()
        .map(|run| CheckRun {
            ran_in: settled_in(&run.ran_in, folder),
            ..run.clone()
        })
        .collect();
    let mut of_each: BTreeMap<(&str, &RanIn), Vec<&CheckRun>> = BTreeMap::new();
    for run in &every {
        of_each
            .entry((&run.name, &run.ran_in))
            .or_default()
            .push(run);
    }
    let mut last: Vec<(&CheckRun, u64)> = of_each
        .into_values()
        .filter_map(|runs| Some((*runs.last()?, runs.len() as u64)))
        .collect();
    last.sort_by_key(|(run, _)| (run.verdict != Verdict::Failed, std::cmp::Reverse(run.asked)));
    last.into_iter()
        .map(|(run, runs)| {
            let changed_since = changed_since(run, evidence, changes, folder);
            Check {
                name: named(&run.name, &run.ran_in, folder, text),
                runs,
                verdict: run.verdict,
                changed_while_it_ran: changed_while_it_ran(run, changed_since.as_ref(), changes)
                    .unwrap_or(0),
                changed_since,
            }
        })
        .collect()
}

fn uncommitted_of(
    files: Vec<PathBuf>,
    changes: &Changes,
    folder: Option<&Path>,
    text: &Text,
) -> Uncommitted {
    let changed: Vec<&Path> = changes.files().into_iter().map(|(file, _)| file).collect();
    let (its, others): (Vec<PathBuf>, Vec<PathBuf>) = files
        .into_iter()
        .partition(|file| changed.iter().any(|changed| changed.starts_with(file)));
    let its = its.iter().map(|file| text.path(file, folder)).collect();
    Uncommitted {
        its: Cut::to(its, MOST_UNCOMMITTED),
        others: others.len() as u64,
    }
}

fn text_for(evidence: &Evidence, trees: &[WorkTree]) -> Text {
    let near = evidence
        .folders
        .iter()
        .map(PathBuf::as_path)
        .filter(|folder| folder.is_dir());
    Text::near(near.chain(trees.iter().map(|tree| tree.folder())))
}

fn report_of(reported: Reported, text: &Text) -> Report {
    match reported {
        Reported::Whole(report) => {
            let start = cut_to(&text.on_one_line(&report), LONGEST_START_OF_A_REPORT);
            Report::BeginsInItsOwnWords(start)
        }
        Reported::NoLongerKept => Report::NoLongerKept,
        Reported::CouldNotBeRead => Report::CouldNotBeRead,
        Reported::NoneSeen => Report::NoneSeen,
    }
}

fn subagent(seen: Seen, most_files: usize, folder: Option<&Path>, text: &Text) -> Subagent {
    let mut files: Vec<String> = Vec::new();
    for file in &seen.edited {
        let file = text.path(&settled(file), folder);
        let file = cut_to(&file, LONGEST_FILE_OF_A_SUBAGENT);
        if !files.contains(&file) {
            files.push(file);
        }
    }
    Subagent {
        n: seen.n,
        depth: seen.depth,
        agent: seen.agent,
        description: cut_to(&text.on_one_line(&seen.description), LONGEST_DESCRIPTION),
        began: seen.began,
        ended: seen.ended,
        stands: seen.stands,
        files: Cut::to(files, most_files),
        more_files_may_have_changed: seen.may_have_changed_more,
        report: seen.report.map(|report| report_of(report, text)),
    }
}

pub struct WithItsReport {
    pub subagent: Subagent,
    pub whole_report: Option<String>,
    without_its_file: Option<Report>,
    last_told_running: Option<Timestamp>,
}

impl WithItsReport {
    pub fn only_kept(kept: &Subagent, without_its_file: Report) -> WithItsReport {
        let mut subagent = kept.clone();
        subagent.report = subagent.report.map(|_| without_its_file.clone());
        WithItsReport {
            subagent,
            whole_report: None,
            without_its_file: Some(without_its_file),
            last_told_running: None,
        }
    }

    pub fn or_as_kept(self, kept: &Subagent) -> WithItsReport {
        let had_ended = kept.stands != Stands::StillRunning;
        let was_sent_on_since = self.last_told_running > kept.ended;
        let ended_otherwise = ![Stands::StillRunning, kept.stands].contains(&self.subagent.stands);
        match &self.without_its_file {
            Some(why) if had_ended && !was_sent_on_since && !ended_otherwise => {
                WithItsReport::only_kept(kept, why.clone())
            }
            _ => self,
        }
    }
}

pub fn subagents_of(evidence: &Evidence, note: Option<&Note>) -> Vec<WithItsReport> {
    let trees = trees(evidence, &Changes::of(evidence, note));
    let text = text_for(evidence, &trees);
    let folder = evidence.folders.first().map(|folder| settled(folder));
    let each = evidence.subagents.each().into_iter();
    each.map(|seen| WithItsReport {
        whole_report: match &seen.report {
            Some(Reported::Whole(report)) => Some(text.on_its_lines(report)),
            _ => None,
        },
        without_its_file: seen
            .without_its_file
            .clone()
            .map(|why| report_of(why, &text)),
        last_told_running: seen.last_told_running,
        subagent: subagent(seen, usize::MAX, folder.as_deref(), &text),
    })
    .collect()
}

pub fn recap_of(asked: &Asked<'_>, evidence: &Evidence, note: Option<&Note>) -> Recap {
    let changes = Changes::of(evidence, note);
    let trees = trees(evidence, &changes);
    let folder = evidence.folders.first().map(|folder| settled(folder));
    let folder = folder.as_deref();
    let text = text_for(evidence, &trees);
    let commits = commits(evidence, &trees);
    let checks = checks(evidence, &changes, folder, &text);
    let typed = evidence.typed.iter().map(|typed| Typed {
        at: typed.at,
        text: text.short(&typed.text, LONGEST_MESSAGE),
    });
    let files = changes.files().into_iter().map(|(file, how)| File {
        path: text.path(file, folder),
        how,
    });
    let made = commits.made.iter().rev().map(|made| Commit {
        id: made.id.chars().take(LETTERS_OF_A_COMMIT).collect(),
        subject: text.name(&made.subject),
        surely_its: made.surely,
    });
    let each = evidence.subagents.each().into_iter();
    let subagents = each.map(|seen| subagent(seen, MOST_FILES_OF_A_SUBAGENT, folder, &text));
    let left_running = evidence.left_running.iter().map(|left| {
        let ran_in = settled_in(&left.ran_in, folder);
        named(&left.what, &ran_in, folder, &text)
    });
    let open = Open {
        failed_checks: checks
            .iter()
            .filter(|check| check.verdict == Verdict::Failed)
            .count() as u64,
        uncommitted: match asked.made {
            Made::AtAStop => {
                uncommitted(&trees).map(|files| uncommitted_of(files, &changes, folder, &text))
            }
            Made::FromItsTranscript => None,
        },
        end_not_seen: Cut::to(left_running.collect(), MOST_RUNNING),
        question_put_at: evidence.question,
    };
    Recap {
        app: asked.app.to_owned(),
        session: asked.session.to_owned(),
        folder: folder.map(|folder| text.name(&folder.to_string_lossy())),
        first: evidence.first,
        last: evidence.last,
        written_at: asked.at,
        made: asked.made,
        unread_lines: evidence.unread_lines,
        typed: Cut::to_the_first_and_the_last(typed.collect(), MOST_TYPED),
        files: Cut::to(files.collect(), MOST_FILES),
        more_files_may_have_changed: changes.some_may_be_unseen(evidence, &trees),
        commits: Cut::to(made.collect(), MOST_COMMITS),
        some_commits_unread: commits.some_unread,
        checks: Cut::to(checks, MOST_CHECKS),
        subagents: Cut::to(subagents.collect(), MOST_SUBAGENTS),
        open,
    }
    .fitted()
}
