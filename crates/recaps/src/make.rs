use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use facts::NamedChecks;
use jiff::Timestamp;
use secrets::Secrets;
use together::Note;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::evidence::{CheckRun, Evidence, MayChange, RanIn, Verdict};
use crate::exchanges::{
    Exchanges, OfferedOption, Part, Question, RefusedCall, Reply, WithThePerson,
};
use crate::recap::{
    ChangedSince, Check, Commit, Cut, File, MOST_CHECKS, MOST_COMMITS, MOST_FILES,
    MOST_FILES_OF_A_SUBAGENT, MOST_RUNNING, MOST_SUBAGENTS, MOST_TYPED, MOST_UNCOMMITTED, Made,
    Open, Recap, Report, Stands, Subagent, Typed, Uncommitted, counted, cut_to, on_one_line,
};
use crate::subagents::{Reported, Seen};
use crate::work::{Changes, Commits, commits, settled, trees, uncommitted};

const LONGEST_MESSAGE: usize = 240;
const CUT_HERE: &str = "… (+";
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

pub fn is_cut(text: &str) -> bool {
    text.contains(CUT_HERE)
}

pub fn checks_to_know<S>(hand: &Hand<'_, S>) -> NamedChecks {
    let known = KNOWN_TO_CHECK
        .iter()
        .map(|command| command.split(' ').map(str::to_owned).collect());
    let checks = hand
        .operator_checks()
        .iter()
        .map(|check| &check.run.command);
    let jobs = hand.operator_jobs().iter().map(|job| &job.command);
    NamedChecks::new(checks.chain(jobs).cloned().chain(known))
}

impl Text {
    pub fn near<'a>(folders: impl IntoIterator<Item = &'a Path>) -> Text {
        Text(lane::secrets_near(folders))
    }

    pub fn on_its_lines(&self, text: &str) -> String {
        let hidden = self.0.hide(text);
        let shown = |letter: &char| !letter.is_control() || matches!(letter, '\n' | '\t');
        let shown: String = hidden.chars().filter(shown).collect();
        shown.trim().to_owned()
    }

    fn whole(&self, text: &str) -> String {
        self.0.hide(text)
    }

    fn whole_of(&self, text: Option<&String>) -> Option<String> {
        text.map(|text| self.whole(text))
    }

    pub fn without_secrets(&self, text: &str) -> String {
        self.0.hide(text)
    }

    pub fn on_one_line(&self, text: &str) -> String {
        on_one_line(&self.0.hide(text))
    }

    fn short(&self, text: &str, longest: usize) -> String {
        let line = self.on_one_line(text);
        let letters = line.chars().count();
        if letters <= longest {
            return line;
        }
        let start: String = line.chars().take(longest).collect();
        let more = counted((letters - longest) as u64, "more letter");
        format!("{start}{CUT_HERE}{more})")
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

pub fn last_runs(evidence: &Evidence, folder: Option<&Path>) -> Vec<(CheckRun, u64)> {
    let every: Vec<CheckRun> = evidence
        .checks
        .iter()
        .map(|run| CheckRun {
            ran_in: settled_in(&run.ran_in, folder),
            ..run.clone()
        })
        .collect();
    let mut of_each: BTreeMap<(String, RanIn), Vec<CheckRun>> = BTreeMap::new();
    for run in every {
        of_each
            .entry((run.name.clone(), run.ran_in.clone()))
            .or_default()
            .push(run);
    }
    let mut last: Vec<(CheckRun, u64)> = of_each
        .into_values()
        .filter_map(|mut runs| {
            let count = runs.len() as u64;
            Some((runs.pop()?, count))
        })
        .collect();
    last.sort_by_key(|(run, _)| (run.verdict != Verdict::Failed, std::cmp::Reverse(run.asked)));
    last
}

fn checks(
    evidence: &Evidence,
    changes: &Changes,
    folder: Option<&Path>,
    text: &Text,
) -> Vec<Check> {
    last_runs(evidence, folder)
        .into_iter()
        .map(|(run, runs)| {
            let run = &run;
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

fn reply(reply: &Reply, text: &Text) -> Reply {
    match reply {
        Reply::Chose(chosen) => Reply::Chose(chosen.iter().map(|one| text.whole(one)).collect()),
        Reply::Typed(typed) => Reply::Typed(text.whole(typed)),
        Reply::ChoseAndTyped(both) => Reply::ChoseAndTyped(text.whole(both)),
        Reply::Unanswered(why) => Reply::Unanswered(*why),
        Reply::NotKnown => Reply::NotKnown,
    }
}

fn questions(exchanges: &Exchanges, text: &Text) -> Vec<Question> {
    let part = |part: &Part| Part {
        question: text.whole(&part.question),
        options: part
            .options
            .iter()
            .map(|option| OfferedOption {
                label: text.whole(&option.label),
                description: text.whole(&option.description),
            })
            .collect(),
        reply: reply(&part.reply, text),
        note: text.whole_of(part.note.as_ref()),
    };
    exchanges
        .questions
        .iter()
        .map(|question| Question {
            parts: question.parts.iter().map(part).collect(),
            typed_instead: text.whole_of(question.typed_instead.as_ref()),
            ..question.clone()
        })
        .collect()
}

fn refused_calls(exchanges: &Exchanges, text: &Text) -> Vec<RefusedCall> {
    exchanges
        .refused
        .iter()
        .map(|refused| RefusedCall {
            what: text.name(&refused.what),
            reason: text.whole_of(refused.reason.as_ref()),
            ..refused.clone()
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
        .chain(&evidence.exchanges.folders_of_subagents)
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

pub struct Gathered {
    pub text: Text,
    folder: Option<PathBuf>,
    changes: Changes,
    trees: Vec<WorkTree>,
    commits: Commits,
    pub checks: Vec<Check>,
}

impl Gathered {
    pub fn from(evidence: &Evidence, note: Option<&Note>) -> Gathered {
        let changes = Changes::of(evidence, note);
        let trees = trees(evidence, &changes);
        let folder = evidence.folders.first().map(|folder| settled(folder));
        let text = text_for(evidence, &trees);
        let commits = commits(evidence, &trees);
        let checks = checks(evidence, &changes, folder.as_deref(), &text);
        Gathered {
            text,
            folder,
            changes,
            trees,
            commits,
            checks,
        }
    }

    pub fn files(&self) -> impl Iterator<Item = (&Path, File)> {
        self.changes.files().into_iter().map(|(file, how)| {
            let path = self.text.path(file, self.folder.as_deref());
            (file, File { path, how })
        })
    }

    pub fn commits_newest_first(&self) -> impl Iterator<Item = Commit> {
        self.commits.made.iter().rev().map(|made| Commit {
            id: made.id.chars().take(LETTERS_OF_A_COMMIT).collect(),
            subject: self.text.name(&made.subject),
            surely_its: made.surely,
        })
    }

    pub fn some_commits_unread(&self) -> bool {
        self.commits.some_unread
    }

    pub fn more_files_may_have_changed(&self, evidence: &Evidence) -> bool {
        self.changes.some_may_be_unseen(evidence, &self.trees)
    }

    pub fn uncommitted(&self) -> Option<Vec<PathBuf>> {
        uncommitted(&self.trees)
    }
}

pub fn recap_of(asked: &Asked<'_>, evidence: &Evidence, note: Option<&Note>) -> Recap {
    let gathered = Gathered::from(evidence, note);
    let (text, folder) = (&gathered.text, gathered.folder.as_deref());
    let typed = evidence.typed.iter().map(|typed| Typed {
        at: typed.at,
        text: text.short(&typed.text, LONGEST_MESSAGE),
    });
    let each = evidence.subagents.each().into_iter();
    let subagents = each.map(|seen| subagent(seen, MOST_FILES_OF_A_SUBAGENT, folder, text));
    let left_running = evidence.left_running.iter().map(|left| {
        let ran_in = settled_in(&left.ran_in, folder);
        named(&left.what, &ran_in, folder, text)
    });
    let open = Open {
        failed_checks: gathered
            .checks
            .iter()
            .filter(|check| check.verdict == Verdict::Failed)
            .count() as u64,
        uncommitted: match asked.made {
            Made::AtAStop => gathered
                .uncommitted()
                .map(|files| uncommitted_of(files, &gathered.changes, folder, text)),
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
        exchanges: Some(WithThePerson {
            questions: questions(&evidence.exchanges, text),
            refused: refused_calls(&evidence.exchanges, text),
            some_unread: evidence.exchanges.some_unread,
        }),
        files: Cut::to(gathered.files().map(|(_, file)| file).collect(), MOST_FILES),
        more_files_may_have_changed: gathered.more_files_may_have_changed(evidence),
        commits: Cut::to(gathered.commits_newest_first().collect(), MOST_COMMITS),
        some_commits_unread: gathered.some_commits_unread(),
        checks: Cut::to(gathered.checks, MOST_CHECKS),
        subagents: Cut::to(subagents.collect(), MOST_SUBAGENTS),
        open,
    }
    .fitted()
}
