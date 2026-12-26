use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use lane::{NOT_SETTLED_EXIT, WF_STARTED_OUTSIDE_A_UNIT, WF_STATE_DIR};
use serde::Deserialize;
use wf::anyhow::{self, Context, bail, ensure};
use wf::{Effort, Factory, RunCheck, SignedDuration, clap};

use crate::{CLAUDE_MODEL, check, left_out, worker};

const COMMAND: &str = "settle-conflict";
const SOLVED_BEFORE: &str = "solved-before";
const SOLVED_BEFORE_FLAG: &str = "--solved-before";
const EFFORT: Effort = Effort::Medium;
const MOST_MENDS: u32 = 2;
const TIME_LIMIT: SignedDuration = SignedDuration::from_mins(20);
const MEMORY_NEEDED: u64 = 5 << 30;
const CANNOT: &str = "CANNOT";
const PASS: &str = "PASS";
const COULD_NOT_RUN: u8 = 75;
const COMMITS_SHOWN_CHARS: usize = 7000;
const OUTPUT_SHOWN_CHARS: usize = 8000;
const DIAGRAMS: &str = "machines";
const WRITES_THE_DIAGRAMS: [&str; 2] = ["xtask", "machines"];

pub const GUIDE_CONFLICT: &str = "docs/harness.md holds only what code cannot say, within a word limit. Drop a paragraph that a side added there when --help, a name, an error message or a test says the same, which loses nothing. Move it to one of those when it could say it, and keep it only when none can. A line on what to use in place of work sessions do by hand goes in crates/wf/by-hand.txt.";

pub fn register(factory: Factory) -> Factory {
    let factory = factory.command_with_exit_code(
        clap::Command::new(COMMAND)
            .about("Settle the merge under way in this directory with a session, the compiler and a review, and leave it staged: the stack lander runs this beside its check. Exits 0 if settled, 3 if it cannot keep both sides, 75 if it could not run")
            .arg(
                clap::Arg::new(SOLVED_BEFORE)
                    .long(SOLVED_BEFORE)
                    .action(clap::ArgAction::SetTrue)
                    .help("Every file was settled as it was before: only compile and lint the merge, with no session. Exits 3 if that fails"),
            )
            .hide(true),
        COULD_NOT_RUN,
        |matches, _| {
            let tree = std::env::current_dir()?;
            let settled = if matches.get_flag(SOLVED_BEFORE) {
                compiles_as_solved_before(&tree)?
            } else {
                settle(&tree)?
            };
            Ok(match settled {
                Settled::BothSidesKept => ExitCode::SUCCESS,
                Settled::Not { why } => {
                    eprintln!("{why}");
                    ExitCode::from(NOT_SETTLED_EXIT)
                }
            })
        },
    );
    match wf::executable() {
        Ok(this) => factory
            .stack_lander_settles_conflicts_with(run(&this))
            .stack_lander_checks_reused_conflicts_with(checks_reused(&this)),
        Err(why) => {
            tracing::warn!(name: "conflict.goes_to_its_lane", %why, "conflict.goes_to_its_lane");
            factory
        }
    }
}

fn run(this: &Path) -> RunCheck {
    RunCheck {
        name: String::from(COMMAND),
        command: vec![this.to_string_lossy().into_owned(), COMMAND.to_owned()],
        time_limit: TIME_LIMIT,
        memory_needed: Some(MEMORY_NEEDED),
        slots: Vec::new(),
        ..check()
    }
}

fn checks_reused(this: &Path) -> RunCheck {
    let mut check = run(this);
    check.name = format!("{COMMAND} {SOLVED_BEFORE_FLAG}");
    check.command.push(SOLVED_BEFORE_FLAG.to_owned());
    check
}

enum Settled {
    BothSidesKept,
    Not { why: String },
}

fn compiles_as_solved_before(tree: &Path) -> anyhow::Result<Settled> {
    let left = unmerged(tree)?;
    ensure!(left.is_empty(), "still unmerged: {}", left.join(", "));
    let staged = staged(tree)?;
    Ok(match compiled(tree, &staged)? {
        None => Settled::BothSidesKept,
        Some(why) => Settled::Not { why },
    })
}

fn settle(tree: &Path) -> anyhow::Result<Settled> {
    let conflicted = unmerged(tree)?;
    ensure!(!conflicted.is_empty(), "no file here is unmerged");
    let mut session = Session::default();
    let mut said = session.asked(tree, &prompt(tree, &conflicted)?)?;
    if gives_up(&said) {
        return Ok(Settled::Not { why: said });
    }
    let mut judged_before = None;
    for mends in 0..=MOST_MENDS {
        let left = unmerged(tree)?;
        let new = git(tree, &["ls-files", "--others", "--exclude-standard"])?;
        let findings = if !new.is_empty() {
            vec![format!(
                "New files that are not staged, so stage those the merge needs with `git add` and delete the others:\n{new}"
            )]
        } else if left.is_empty() {
            let staged = staged(tree)?;
            if judged_before.as_ref() == Some(&staged.files) {
                let why = format!("the session changed nothing about what was found: {said}");
                return Ok(Settled::Not { why });
            }
            let findings = judged(tree, &conflicted, &staged)?;
            judged_before = Some(staged.files);
            findings
        } else {
            vec![format!(
                "Still unmerged, so settle and stage with `git add` or `git rm`: {}",
                left.join(", ")
            )]
        };
        if findings.is_empty() {
            return Ok(Settled::BothSidesKept);
        }
        let findings = findings.join("\n\n");
        if mends == MOST_MENDS {
            let why = format!("still wrong after {MOST_MENDS} mends:\n{findings}");
            return Ok(Settled::Not { why });
        }
        said = session.asked(
            tree,
            &format!(
                "The merge is not right yet. Mend what these findings name, by the same rules as before.\n\n{findings}"
            ),
        )?;
        if gives_up(&said) {
            return Ok(Settled::Not { why: said });
        }
    }
    bail!("no verdict after {MOST_MENDS} mends")
}

fn gives_up(said: &str) -> bool {
    said.lines().any(|line| {
        line.trim_start_matches(['*', '#', '>', '-', ' '])
            .strip_prefix(CANNOT)
            .is_some_and(|rest| {
                !rest.starts_with(|next: char| next == '_' || next.is_alphanumeric())
            })
    })
}

fn judged(tree: &Path, conflicted: &[String], staged: &Staged) -> anyhow::Result<Vec<String>> {
    let (compiled, reviewed) = std::thread::scope(|scope| {
        let reviewed = scope.spawn(|| reviewed(tree, conflicted, &staged.files));
        (compiled(tree, staged), reviewed.join())
    });
    let reviewed = reviewed.map_err(|_| anyhow::anyhow!("the review panicked"))??;
    Ok([compiled?, reviewed].into_iter().flatten().collect())
}

fn compiled(tree: &Path, staged: &Staged) -> anyhow::Result<Option<String>> {
    let lints = ["xtask", "lint"];
    let types = [
        "check",
        "--locked",
        "--workspace",
        "--all-targets",
        "--message-format",
        "short",
    ];
    for args in [&types[..], &lints[..]] {
        if let Some(why) = cargo_fails(tree, args)? {
            return Ok(Some(why));
        }
    }
    Ok(staged.diagrams_not_written.clone())
}

fn cargo_fails(tree: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let ran = Command::new("cargo")
        .current_dir(tree)
        .env_remove(WF_STATE_DIR)
        .args(args)
        .output()
        .context("cannot run cargo")?;
    if ran.status.success() {
        return Ok(None);
    }
    let printed = [ran.stdout, ran.stderr].concat();
    let printed = String::from_utf8_lossy(&printed);
    Ok(Some(format!(
        "`cargo {}` fails:\n{}",
        args.join(" "),
        end_of(&printed, OUTPUT_SHOWN_CHARS)
    )))
}

fn reviewed(tree: &Path, conflicted: &[String], staged: &str) -> anyhow::Result<Option<String>> {
    let files = conflicted.join(", ");
    let mut asked = format!(
        "Review how one merge conflict was settled. The merge is under way in this work tree and its result is staged: HEAD is a finished, already reviewed change, and MERGE_HEAD is the branch it lands on. These files conflicted: {files}. Judge only the merge, not either change. A paragraph dropped from docs/harness.md is no loss if --help, a name, an error message or a test says the same. Is anything either side added, changed or removed now lost, doubled or contradicted, in these files or in files that merged without a conflict but depend on them, such as a renamed function still called, or a list or a test left out? Useful: `git diff --cached HEAD`, `git diff --cached MERGE_HEAD`, `git diff $(git merge-base HEAD MERGE_HEAD) HEAD`. Run one plain git command at a time: pipes, redirects and several commands in one call are refused. The compiler runs beside you: run no cargo and change nothing. If nothing is lost, answer only {PASS}. Otherwise name each loss: the file, what is missing and which side it came from."
    );
    if let Some(left_out) = left_out::told_to_a_review(tree, staged, conflicted) {
        asked.push_str(&format!("\n\nRead this list first.\n\n{left_out}"));
    }
    let said = Session::default().read_only(tree, &asked)?;
    Ok((said.trim() != PASS).then(|| format!("A review of the merge says:\n{said}")))
}

fn prompt(tree: &Path, conflicted: &[String]) -> anyhow::Result<String> {
    let commits = |range: &str, files: &[String]| {
        let mut args = vec![
            "log",
            "--no-merges",
            "--format=- %h %s%n%w(0,4,4)%b",
            range,
            "--",
        ];
        args.extend(files.iter().map(String::as_str));
        git(tree, &args).map(|log| start_of(&log, COMMITS_SHOWN_CHARS).to_owned())
    };
    let change = commits("MERGE_HEAD..HEAD", &[])?;
    let landed = commits("HEAD..MERGE_HEAD", conflicted)?;
    let files = conflicted
        .iter()
        .map(|file| format!("- {file}"))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(format!(
        "You settle one merge conflict for the merge queue of this Rust repository. The work tree has a merge under way: HEAD is a finished, reviewed change, and MERGE_HEAD is the branch as it will be once what is being checked now has landed. These files hold conflict markers:\n{files}\n\nThe finished change:\n{change}\n\nWhat landed in those files since the two parted:\n{landed}\n\nMake the tree mean what both sides meant. Nothing either side added, changed or removed may be lost: if one side moved or renamed what the other changed, make that change in the new place. {GUIDE_CONFLICT} Then look past the markers. Files that merged without a conflict may still call something the other side renamed, build a struct without a field the other side added, or repeat a definition, a number or a list entry. Grep for such uses and mend them. Change nothing else.\n\nRun no cargo: the queue compiles and tests the result. It also writes the diagrams in {DIAGRAMS}/ and Cargo.lock again from the sources you settled, so an edit of one is refused and none is needed. If one of them conflicts, take either side whole with `git checkout --ours -- FILE` or `git checkout --theirs -- FILE`, or `git rm` a diagram whose machine is gone. Stage every file you settled with `git add`, and commit nothing.\n\nIf the two sides contradict each other so that both cannot be kept, change nothing further and begin your answer with {CANNOT} and why. Otherwise answer in a few lines: for each conflicted file, what each side meant and where both now stand."
    ))
}

fn unmerged(tree: &Path) -> anyhow::Result<Vec<String>> {
    let listed = git(tree, &["diff", "--name-only", "--diff-filter=U"])?;
    Ok(listed.lines().map(String::from).collect())
}

struct Staged {
    files: String,
    diagrams_not_written: Option<String>,
}

fn staged(tree: &Path) -> anyhow::Result<Staged> {
    let ran = Command::new("cargo")
        .current_dir(tree)
        .args(["metadata", "--offline", "--format-version", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !ran.is_ok_and(|ran| ran.success()) {
        tracing::info!(name: "conflict.lock_not_written", "conflict.lock_not_written");
    }
    let diagrams_not_written = cargo_fails(tree, &WRITES_THE_DIAGRAMS)?;
    git(tree, &["add", "--update"])?;
    if tree.join(DIAGRAMS).is_dir() {
        git(tree, &["add", "--", DIAGRAMS])?;
    }
    Ok(Staged {
        files: git(tree, &["write-tree"])?,
        diagrams_not_written,
    })
}

fn git(tree: &Path, args: &[&str]) -> anyhow::Result<String> {
    let ran = Command::new("git").current_dir(tree).args(args).output()?;
    if !ran.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(String::from_utf8(ran.stdout)?)
}

fn start_of(text: &str, chars: usize) -> &str {
    let end = text.char_indices().nth(chars).map_or(text.len(), |at| at.0);
    text.get(..end).unwrap_or(text)
}

fn end_of(text: &str, chars: usize) -> &str {
    let skipped = text.chars().count().saturating_sub(chars);
    let from = text.char_indices().nth(skipped).map_or(0, |at| at.0);
    text.get(from..).unwrap_or(text)
}

#[derive(Debug, Default)]
struct Session {
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Answer {
    result: String,
    session_id: String,
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    total_cost_usd: f64,
    #[serde(default)]
    duration_ms: u64,
}

impl Session {
    fn asked(&mut self, tree: &Path, prompt: &str) -> anyhow::Result<String> {
        let settings = worker::settings_without_cargo().to_string();
        let mut args = vec!["--permission-mode", "acceptEdits", "--settings", &settings];
        if let Some(id) = &self.id {
            args.extend(["--resume", id]);
        }
        let answer = answered(tree, prompt, &args)?;
        self.id = Some(answer.session_id);
        Ok(answer.result)
    }

    fn read_only(&self, tree: &Path, prompt: &str) -> anyhow::Result<String> {
        let args = [
            "--permission-mode",
            "dontAsk",
            "--tools",
            "Read,Glob,Grep,Bash",
            "--allowedTools",
            "Read,Glob,Grep,Bash(git diff:*),Bash(git show:*),Bash(git log:*),Bash(git merge-base:*),Bash(git grep:*)",
        ];
        Ok(answered(tree, prompt, &args)?.result)
    }
}

fn answered(tree: &Path, prompt: &str, more: &[&str]) -> anyhow::Result<Answer> {
    let ran = Command::new("claude")
        .current_dir(tree)
        .env_remove(WF_STATE_DIR)
        .env(WF_STARTED_OUTSIDE_A_UNIT, "1")
        .args(["-p", "--model", CLAUDE_MODEL, "--effort", EFFORT.name()])
        .args(["--output-format", "json", "--strict-mcp-config"])
        .args(more)
        .args(["--", prompt])
        .stdin(Stdio::null())
        .output()
        .context("cannot run claude")?;
    let printed = String::from_utf8_lossy(&ran.stdout);
    let answer: Answer = serde_json::from_str(printed.trim()).with_context(|| {
        format!(
            "claude ended with {} and gave no answer: {}",
            ran.status,
            end_of(&String::from_utf8_lossy(&ran.stderr), OUTPUT_SHOWN_CHARS)
        )
    })?;
    ensure!(!answer.is_error, "claude: {}", answer.result);
    tracing::info!(name: "conflict.session_ended", session = answer.session_id, duration_ms = answer.duration_ms, cost_usd = answer.total_cost_usd, "conflict.session_ended");
    Ok(answer)
}
