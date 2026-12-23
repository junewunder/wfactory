use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wf::anyhow::{Context, Result, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{Cx, Factory, Hand, Judged, NewUnit, Outcome, Stop, Unit, Workspace, json};

pub const KIND: &str = "culprit";
const COMMAND: &str = "find-culprit";
const TITLE: &str = "Name the commit that turned the default branch's gate red";
const NO_PASS: &str = "no-recorded-pass";
const MERGED: &str = "Merge pull request #";
const SHORT: usize = 12;

#[derive(Debug, Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Culprit {
    #[arg(
        long,
        value_name = "RUNS",
        default_value = "8",
        help = "The most gate runs to spend. Each run that gives a verdict halves the commits in doubt, so 8 settle up to 256"
    )]
    runs: NonZeroU32,
}

pub fn register(factory: Factory) -> Factory {
    factory.program(KIND, find).command(command(), queue)
}

fn command() -> Command {
    Culprit::augment_args(
        Command::new(COMMAND)
            .about("Queue a unit that names the commit which turned the default branch's gate red")
            .after_help("No lane takes the unit: take it in an owner's session, which runs it there. It takes the branch's tip as red, goes back along first parents to the nearest commit recorded as passing the gate, in a unit's check or as the stack lander's gate, and gates commits between the two, halving them each time. The unit's note names the first commit that fails, or the range still in doubt once the runs are spent. A run that gives no verdict counts as a run and says nothing about its commit."),
    )
}

fn queue(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let asked = Culprit::from_arg_matches(matches)?;
    let now = hand.now();
    let id = hand.tracker().add_unit(
        &NewUnit {
            title: TITLE,
            kind: KIND,
            payload: Some(&serde_json::to_value(&asked)?),
            ..NewUnit::default()
        },
        now,
    )?;
    hand.show(
        &format!("queued \"{TITLE}\" (unit {id}): no lane takes it, so call take with unit {id} in an owner's session"),
        &json!({ "unit": id, "runs": asked.runs }),
    )
}

fn find(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Culprit { runs } = unit.payload()?;
    let gate = crate::check();
    let workspace = cx.workspace_at_tip()?;
    let Some(since) = cx.since_pass(&workspace, &gate, Some(&crate::stack_gate()))? else {
        cx.name_cause(NO_PASS);
        return Ok(Outcome::Cant {
            why: format!(
                "no first-parent ancestor of the tip {} is recorded as passing {}, by a unit's check or by the stack lander's gate, so there is no commit to search from: gate one that should pass, then queue this again with {COMMAND}",
                short(&workspace.head),
                gate.name
            ),
        });
    };
    let mut search = Search::among(since.oldest_first.len());
    while search.runs < runs.get()
        && let Some(at) = search.next_to_gate()
    {
        for measured in cx.measure_at(
            &workspace,
            &since.oldest_first[at],
            std::slice::from_ref(&gate),
        )? {
            search.learn(at, &measured.judged);
        }
    }
    let first = named(cx, &workspace, &since.oldest_first[search.oldest])?;
    let last = named(cx, &workspace, &since.oldest_first[search.newest])?;
    Ok(Outcome::Finished {
        note: search.note(&gate.name, &first, &last),
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Search {
    oldest: usize,
    newest: usize,
    tip: usize,
    no_verdict: BTreeSet<usize>,
    runs: u32,
}

impl Search {
    fn among(commits: usize) -> Search {
        let tip = commits.saturating_sub(1);
        Search {
            oldest: 0,
            newest: tip,
            tip,
            no_verdict: BTreeSet::new(),
            runs: 0,
        }
    }

    fn next_to_gate(&self) -> Option<usize> {
        let middle = self.oldest + (self.newest - self.oldest).saturating_sub(1) / 2;
        (self.oldest..self.newest)
            .filter(|at| !self.no_verdict.contains(at))
            .min_by_key(|at| at.abs_diff(middle))
    }

    fn learn(&mut self, at: usize, judged: &Judged) {
        self.runs += 1;
        match judged {
            Judged::Pass => self.oldest = at + 1,
            Judged::Fail { .. } => self.newest = at,
            Judged::NoVerdict { .. } => {
                self.no_verdict.insert(at);
            }
        }
    }

    fn note(&self, gate: &str, first: &str, last: &str) -> String {
        let runs = counted(self.runs, "gate run");
        let mut note = if self.oldest == self.newest {
            format!("The first commit that fails {gate} is {first}, found in {runs}.")
        } else {
            format!(
                "After {runs}, the first commit that fails {gate} is one of {}, from {first} to {last}.",
                self.newest - self.oldest + 1
            )
        };
        let unjudged = self.no_verdict.range(self.oldest..self.newest).count();
        if unjudged > 0 {
            note.push_str(&format!(
                " The gate gave no verdict at {unjudged} of them, which counts neither as a pass nor as a failure."
            ));
        }
        if self.newest == self.tip {
            note.push_str(&format!(
                " {last} is the branch's tip, which was taken as failing and not gated."
            ));
        }
        note
    }
}

fn counted(count: u32, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}

fn short(commit: &str) -> &str {
    commit.get(..SHORT).unwrap_or(commit)
}

fn named(cx: &mut Cx<'_>, workspace: &Workspace, commit: &str) -> Result<String, Stop> {
    cx.observe(workspace, &format!("name of {commit}"), |workspace| {
        read_name(&workspace.path, commit)
    })
}

fn read_name(tree: &Path, commit: &str) -> Result<String> {
    let ran = std::process::Command::new("git")
        .current_dir(tree)
        .args([
            "log",
            "-1",
            "--no-show-signature",
            "--format=%P%n%s%n%b",
            commit,
        ])
        .output()
        .with_context(|| format!("cannot run git in {}", tree.display()))?;
    ensure!(
        ran.status.success(),
        "git log of {commit} in {} failed: {}",
        tree.display(),
        String::from_utf8_lossy(&ran.stderr).trim()
    );
    let shown = String::from_utf8_lossy(&ran.stdout);
    let mut lines = shown.lines();
    let parents = lines.next().unwrap_or_default();
    let subject = lines.next().unwrap_or_default();
    let title = lines.map(str::trim).find(|line| !line.is_empty());
    Ok(name(commit, parents, subject, title))
}

fn name(commit: &str, parents: &str, subject: &str, body: Option<&str>) -> String {
    let merged = parents
        .contains(' ')
        .then(|| subject.strip_prefix(MERGED)?.split_once(' '))
        .flatten()
        .filter(|(number, _)| number.parse::<u64>().is_ok());
    match (merged, body) {
        (Some((number, _)), Some(title)) => format!("{title} (#{number})"),
        _ => format!("{subject} ({})", short(commit)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searched(
        commits: usize,
        most: u32,
        verdict: impl Fn(usize) -> Judged,
    ) -> (Search, Vec<usize>) {
        let mut search = Search::among(commits);
        let mut gated = Vec::new();
        while search.runs < most
            && let Some(at) = search.next_to_gate()
        {
            gated.push(at);
            search.learn(at, &verdict(at));
        }
        (search, gated)
    }

    fn failing_from(culprit: usize) -> impl Fn(usize) -> Judged {
        move |at| {
            if at < culprit {
                Judged::Pass
            } else {
                Judged::Fail {
                    exit: Some(1),
                    why: String::from("exit 1"),
                }
            }
        }
    }

    #[test]
    fn any_culprit_is_found_in_as_many_runs_as_the_commits_halve() {
        for commits in 1..=33_usize {
            for culprit in 0..commits {
                let (search, gated) = searched(commits, u32::MAX, failing_from(culprit));
                assert_eq!((search.oldest, search.newest), (culprit, culprit));
                assert!(
                    gated.len() <= commits.next_power_of_two().ilog2() as usize,
                    "{commits} commits took {gated:?}"
                );
            }
        }
    }

    #[test]
    fn commits_with_no_verdict_stay_in_doubt_and_are_gated_once() {
        let culprit = 5;
        for unjudged in 0..8 {
            let (search, gated) = searched(8, u32::MAX, |at| {
                if at == unjudged {
                    Judged::NoVerdict {
                        why: String::from("signal 9"),
                    }
                } else {
                    failing_from(culprit)(at)
                }
            });
            assert!((search.oldest..=search.newest).contains(&culprit));
            let in_doubt = search.newest - search.oldest + 1;
            let next_to_the_change = unjudged == culprit || unjudged + 1 == culprit;
            assert_eq!(
                in_doubt,
                if next_to_the_change { 2 } else { 1 },
                "{unjudged}"
            );
            assert_eq!(gated.iter().collect::<BTreeSet<_>>().len(), gated.len());
        }
    }

    #[test]
    fn only_a_merge_with_a_title_is_named_as_a_pull_request() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let subject = "Merge pull request #12 from o/branch";
        let title = Some("Say hello");
        assert_eq!(name(commit, "a b", subject, title), "Say hello (#12)");
        for (parents, subject, body) in [
            ("a", subject, title),
            ("a b", subject, None),
            ("a b", "Merge pull request #x from o/branch", title),
            ("a b", "Merge branch 'other'", title),
        ] {
            assert_eq!(
                name(commit, parents, subject, body),
                format!("{subject} (0123456789ab)")
            );
        }
    }
}
