use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use facts::NamedChecks;
use jiff::Timestamp;
use secrets::Secrets;
use together::Note;
use wf::Hand;

use crate::evidence::{CheckRun, Evidence, Verdict};
use crate::recap::{
    Check, Commit, Cut, File, MOST_CHECKS, MOST_COMMITS, MOST_FILES, MOST_RUNNING, MOST_TYPED,
    MOST_UNCOMMITTED, Made, Open, Recap, Typed, Uncommitted, counted,
};
use crate::work::{Changes, commits, trees, uncommitted};

const LONGEST_MESSAGE: usize = 240;
const LONGEST_NAME: usize = 160;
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

struct Text(Secrets);

pub fn checks_to_know<S>(hand: &Hand<'_, S>) -> NamedChecks {
    let known = KNOWN_TO_CHECK
        .iter()
        .map(|command| command.split(' ').map(str::to_owned).collect());
    let checks = hand.owner_checks().iter().map(|check| &check.run.command);
    let jobs = hand.owner_jobs().iter().map(|job| &job.command);
    NamedChecks::new(checks.chain(jobs).cloned().chain(known))
}

impl Text {
    fn short(&self, text: &str, longest: usize) -> String {
        let hidden = self.0.hide(text);
        let line = hidden
            .split(|letter: char| letter.is_whitespace() || letter.is_control())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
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

fn checks(evidence: &Evidence, changes: &Changes, text: &Text) -> Vec<Check> {
    let mut by_name: BTreeMap<&str, Vec<&CheckRun>> = BTreeMap::new();
    for run in &evidence.checks {
        by_name.entry(&run.name).or_default().push(run);
    }
    let mut last: Vec<(&CheckRun, u64)> = by_name
        .into_values()
        .filter_map(|runs| Some((*runs.last()?, runs.len() as u64)))
        .collect();
    last.sort_by_key(|(run, _)| (run.verdict != Verdict::Failed, std::cmp::Reverse(run.began)));
    last.into_iter()
        .map(|(run, runs)| Check {
            name: text.name(&run.name),
            runs,
            ended: run.ended,
            verdict: run.verdict,
            changed_while_it_ran: changes.count_between(run.began, run.ended),
            changed_since: run
                .ended
                .map_or(0, |ended| changes.count_between(ended, None)),
            more_may_have_changed_since: !changes.looked_after_each_call
                && run.ended.is_some_and(|ended| {
                    evidence
                        .may_change
                        .iter()
                        .any(|call| call.ended.is_none_or(|call_ended| call_ended > ended))
                }),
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

pub fn recap_of(asked: &Asked<'_>, evidence: &Evidence, note: Option<&Note>) -> Recap {
    let changes = Changes::of(evidence, note);
    let trees = trees(evidence, &changes);
    let folder = evidence
        .folders
        .first()
        .map(|folder| folder.canonicalize().unwrap_or_else(|_| folder.clone()));
    let folder = folder.as_deref();
    let near = evidence
        .folders
        .iter()
        .map(PathBuf::as_path)
        .filter(|folder| folder.is_dir());
    let text = Text(lane::secrets_near(
        near.chain(trees.iter().map(|tree| tree.folder())),
    ));
    let commits = commits(evidence, &trees);
    let checks = checks(evidence, &changes, &text);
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
    let left_running = evidence.left_running.iter().map(|what| text.name(what));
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
        more_files_may_have_changed: !changes.looked_after_each_call
            && !evidence.may_change.is_empty(),
        commits: Cut::to(made.collect(), MOST_COMMITS),
        some_commits_unread: commits.some_unread,
        checks: Cut::to(checks, MOST_CHECKS),
        open,
    }
}
