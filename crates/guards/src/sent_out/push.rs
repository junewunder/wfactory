use std::path::Path;

use wf::report::shell::git::{Act, Does, Push, RefChange};

use super::Sending;
use super::added_lines::{AS_THIS_READS_IT, AddedLines, MARKS_A_COMMIT};
use super::commit::{Tree, revision};
use crate::git::{Git, HowFar};

const HEAD: &str = "HEAD";
const URLS_OF_REMOTES: &str = r"^remote\..*\.url$";

impl Sending<'_> {
    pub(super) fn push(&mut self, does: Does, top: &Path, tree: &Tree) -> anyhow::Result<()> {
        let pushes: Vec<Push> = match does {
            Does::OnlyReads => return Ok(()),
            Does::Acts(acts) => acts
                .into_iter()
                .filter_map(|act| match act {
                    Act::Pushes(push) => Some(push),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        if tree.rewrites {
            self.leaves_out(
                "a git command before the push in this call changes which commits it sends, and a push in a call of its own is read",
            );
            return Ok(());
        }
        if pushes.is_empty() {
            self.leaves_out("what it pushes is known only when it runs, so only HEAD was read");
            return self.commits(top, &[String::from(HEAD)], Lacks::EveryRemote, tree);
        }
        for push in pushes {
            let sources: Vec<String> = push
                .refs
                .into_iter()
                .filter_map(|pushed| match pushed.change {
                    RefChange::Updates { from, .. } => Some(from),
                    _ => None,
                })
                .collect();
            let sources = match &sources[..] {
                [] => continue,
                [only] if revision(top, only)?.is_none() => vec![String::from(HEAD)],
                _ => sources,
            };
            let lacks = remote_at(top, &push.remote)?.map_or(Lacks::Nothing, Lacks::Remote);
            self.commits(top, &sources, lacks, tree)?;
        }
        Ok(())
    }

    fn commits(
        &mut self,
        top: &Path,
        sources: &[String],
        lacks: Lacks,
        tree: &Tree,
    ) -> anyhow::Result<()> {
        let left_out = match lacks {
            Lacks::Nothing => None,
            Lacks::EveryRemote => Some(String::from("--remotes")),
            Lacks::Remote(name) => Some(format!("--remotes={name}")),
        };
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "-c",
            "log.showRoot=true",
            "log",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "--ignore-missing",
            "--cc",
            MARKS_A_COMMIT,
        ];
        args.extend(AS_THIS_READS_IT);
        args.extend(sources.iter().map(String::as_str));
        if let Some(left_out) = &left_out {
            args.extend(["--not", left_out]);
        }
        args.push("--");
        let mut lines = AddedLines::of(self.take, &|_| true, tree.amends.as_deref());
        let how_far =
            Git::new(top, &args).each_line(self.call.stops_by, |line| lines.line(line))?;
        lines.tell();
        let whole = lines.commits.saturating_sub(1);
        if how_far == HowFar::UntilTheTimeWasUp {
            self.leaves_out(&format!(
                "the time was up after the newest {whole} of the commits it would push"
            ));
        }
        Ok(())
    }
}

enum Lacks {
    Nothing,
    EveryRemote,
    Remote(String),
}

fn remote_at(top: &Path, named: &str) -> anyhow::Result<Option<String>> {
    let urls = Git::new(top, &["config", "--get-regexp", URLS_OF_REMOTES])
        .bytes_or_none_at_exit_1()?
        .unwrap_or_default();
    let urls = String::from_utf8_lossy(&urls);
    let remotes = urls.lines().filter_map(|line| {
        let (key, url) = line.split_once(' ')?;
        let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
        Some((name, url))
    });
    let mut remotes = remotes.filter(|(name, url)| *name == named || *url == named);
    Ok(remotes.next().map(|(name, _)| name.to_owned()))
}
