#[cfg(test)]
mod tests;

use std::io::Read;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use lane::issue_comments::Filing;
use wf::anyhow::{self, Context, Result, bail, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{Factory, Hand, json};

use crate::intake::issues::{Filed, Issues};

const NAME: &str = "request";
const OWNERS_WORDS: &str = "## The requester's words";

#[derive(Args)]
struct RequestArgs {
    #[arg(
        long,
        value_name = "FILE",
        help = "The requester's words, exactly as they gave them. Read from standard input when left out"
    )]
    from: Option<PathBuf>,
    #[arg(
        long,
        value_name = "TEXT",
        required_unless_present = "attach",
        help = "The issue's title, on one line"
    )]
    title: Option<String>,
    #[arg(
        long,
        value_name = "TEXT",
        required_unless_present = "attach",
        help = "Why the requester wants it, as one paragraph on one line: goals list shows it as the goal's reason"
    )]
    why: Option<String>,
    #[arg(
        long,
        value_name = "ISSUE",
        requires = "to",
        conflicts_with_all = ["from", "title", "why"],
        help = "Instead of filing a request, link this issue, by its number, as a sub-issue of the goal given with --to"
    )]
    attach: Option<NonZeroU64>,
    #[arg(
        long,
        value_name = "GOAL",
        requires = "attach",
        conflicts_with_all = ["from", "title", "why"],
        help = "The issue number of the goal that --attach links to"
    )]
    to: Option<NonZeroU64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub title: &'a str,
    pub why: &'a str,
    pub words: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attached {
    Now,
    Already,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    RequestArgs::augment_args(
        Command::new(NAME)
            .about("File what the requester asked for as a goal's issue, in their own words and with their reason, or link an issue to its goal")
            .after_help("The issue's body is the reason, then the requester's words unchanged under a heading of their own. It gets no label, so no lane takes it. Linking an issue that is linked to the goal already changes nothing, and GitHub refuses one that has another parent."),
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let args = RequestArgs::from_arg_matches(matches)?;
    let root = hand.root()?;
    let repo = (crate::QUEUE.repository)(root).map_err(anyhow::Error::msg)?;
    let issues = Issues {
        gh: &crate::github(),
        root,
        repo: &repo,
    };
    if let (Some(issue), Some(goal)) = (args.attach, args.to) {
        let attached = attach(&issues, hand.state_dir(), issue.get(), goal.get())?;
        let how = match attached {
            Attached::Now => "is now",
            Attached::Already => "was already",
        };
        return hand.show(
            &format!("#{issue} {how} a sub-issue of #{goal}"),
            &json!({"issue": issue, "goal": goal, "added": attached == Attached::Now}),
        );
    }
    let (Some(title), Some(why)) = (&args.title, &args.why) else {
        bail!("a request needs --title and --why");
    };
    let words = owners_words(args.from.as_deref())?;
    let filed = Request {
        title,
        why,
        words: &words,
    }
    .file(&issues, hand.state_dir(), Filing::Command)?;
    hand.show(
        &filed.shown(),
        &json!({"number": filed.number, "title": filed.title}),
    )
}

fn owners_words(from: Option<&Path>) -> Result<String> {
    match from {
        Some(path) => std::fs::read_to_string(path)
            .with_context(|| format!("cannot read the request {}", path.display())),
        None => {
            let mut words = String::new();
            std::io::stdin()
                .read_to_string(&mut words)
                .context("cannot read the request from standard input")?;
            Ok(words)
        }
    }
}

impl Request<'_> {
    pub fn body(&self) -> Result<String> {
        ensure!(
            !self.words.trim().is_empty(),
            "the request is empty: give the requester's words with --from or on standard input, beside their reason in --why"
        );
        ensure!(
            !self.why.trim().is_empty(),
            "--why is empty: give the requester's reason"
        );
        let body = format!("{}\n\n{OWNERS_WORDS}\n\n{}", self.why, self.words);
        ensure!(
            goals::reason_in(&body).as_deref() == Some(self.why),
            "--why must be one paragraph on one line, not a heading and with no space around it, or the goal's reason would not be read back as given"
        );
        Ok(body)
    }

    pub fn file(&self, issues: &Issues<'_>, state_dir: &Path, filing: Filing) -> Result<Filed> {
        ensure!(
            self.title.lines().count() == 1 && !self.title.trim().is_empty(),
            "--title must be one line with a word in it"
        );
        let body = self.body()?;
        let issues =
            issues.writing(filing, state_dir, &json!({"title":self.title, "body":body}))?;
        let filed = issues.create(self.title, &body, &[])?;
        tracing::info!(
            name: "goal.requested",
            repo = issues.repo,
            number = filed.number,
            "goal.requested"
        );
        Ok(filed)
    }
}

fn attach(issues: &Issues<'_>, state_dir: &Path, issue: u64, goal: u64) -> Result<Attached> {
    ensure!(
        issue != goal,
        "#{issue} cannot be a sub-issue of itself: give the goal's number with --to"
    );
    let child = issues.read(issue)?;
    ensure!(
        child.pull_request.is_none(),
        "#{issue} is a pull request: only an issue can be a sub-issue"
    );
    if issues.under(goal)?.contains(&child.id) {
        return Ok(Attached::Already);
    }
    issues
        .writing(
            Filing::Command,
            state_dir,
            &json!({"attach":issue,"to":goal}),
        )?
        .link_under(goal, &child)?;
    Ok(Attached::Now)
}
