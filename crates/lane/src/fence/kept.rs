use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;

use super::{CLAIM_TRAILER, Site, gh_answer};
use crate::{Error, Setup};

const KEPT: &str = "refs/wf/takeovers/";
const TRAILER: &str = "Wf-Kept-Tip";
const KEEP_AFTER_CLOSE: SignedDuration = SignedDuration::from_hours(30 * 24);

fn name(repo: &str, issue: u64, tip: &str) -> String {
    format!("{KEPT}{repo}/{issue}/{tip}")
}

fn is_oid(tip: &str) -> bool {
    matches!(tip.len(), 40 | 64) && tip.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn issue_of<'a>(git_ref: &'a str, tip: &str) -> Option<(&'a str, u64)> {
    let (path, held) = git_ref.strip_prefix(KEPT)?.rsplit_once('/')?;
    let (repo, number) = path.rsplit_once('/')?;
    let issue = number.parse().ok()?;
    (held == tip
        && is_oid(tip)
        && crate::references::is_repository_name(repo)
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        && git_ref == name(repo, issue, tip))
    .then_some((repo, issue))
}

impl Site<'_> {
    fn work_dropped(&self, key: &str, tip: &str, kept_by: &[&str]) -> Result<usize, Error> {
        let format =
            format!("--format=%T %P%x09%(trailers:key={CLAIM_TRAILER},valueonly,separator=%x2c)");
        let mut args = vec!["log", "-z", &format, tip, "--not"];
        args.extend_from_slice(kept_by);
        let listed = self.git.run(self.dir(), &args)?;
        let mut count = 0;
        for record in listed.split_terminator('\0') {
            if let Some((trees, claimed)) = record.split_once('\t')
                && claimed.eq_ignore_ascii_case(key)
                && let Some((tree, parent)) = trees.split_once(' ')
                && is_oid(parent)
                && self
                    .git
                    .run(self.dir(), &["rev-parse", &format!("{parent}^{{tree}}")])?
                    == tree
            {
                continue;
            }
            count += 1;
        }
        Ok(count)
    }

    pub(crate) fn keep_tip(
        &self,
        key: &str,
        repo: &str,
        issue: u64,
        tip: &str,
        kept_by: &[&str],
    ) -> Result<Option<String>, Error> {
        let count = self.work_dropped(key, tip, kept_by)?;
        if count == 0 {
            return Ok(None);
        }
        let git_ref = name(repo, issue, tip);
        let lease = format!("--force-with-lease={git_ref}:");
        let refspec = format!("{tip}:{git_ref}");
        self.git.run(
            self.dir(),
            &["push", "-q", &lease, self.pushes_to(), &refspec],
        )?;
        tracing::info!(name: "fence.kept_tip", key, git_ref, count, "fence.kept_tip");
        Ok(Some(format!("{TRAILER}: {tip} {count}")))
    }

    pub(super) fn note_kept_tip(
        &self,
        body: &mut String,
        repo: &str,
        issue: u64,
        claim: &str,
    ) -> Result<(), Error> {
        let format = format!("--format=%(trailers:key={TRAILER},valueonly)");
        let kept = self.git.run(self.dir(), &["log", "-1", &format, claim])?;
        if let Some((tip, count)) = kept.split_once(' ')
            && is_oid(tip)
            && let Ok(count) = count.parse::<usize>()
        {
            let git_ref = name(repo, issue, tip);
            let remote = self.pushes_to();
            let commits = if count == 1 { "commit" } else { "commits" };
            body.push_str(&format!("\n\nThe previous branch had {count} {commits} beyond the base and empty claims. Fetch the saved tip with `git fetch {remote} {git_ref}`."));
        }
        Ok(())
    }

    fn expires_at(&self, repo: &str, issue: u64) -> Result<Option<Timestamp>, Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Closure {
            state: String,
            closed_at: Option<Timestamp>,
        }
        let number = issue.to_string();
        let args = [
            "issue",
            "view",
            &number,
            "--repo",
            repo,
            "--json",
            "state,closedAt",
        ];
        let shown = self.gh.run(self.dir(), &args)?;
        let closure: Closure = serde_json::from_str(&shown)
            .map_err(|error| gh_answer(&args.join(" "), "issue omitted", error))?;
        Ok(closure
            .closed_at
            .filter(|_| closure.state.eq_ignore_ascii_case("closed"))
            .and_then(|at| at.checked_add(KEEP_AFTER_CLOSE).ok()))
    }

    fn tidy_kept_tips(&self, next: &mut Timestamp) -> Result<(), Error> {
        let remote = self.pushes_to();
        let listed = self.git.run(
            self.dir(),
            &["ls-remote", "--refs", remote, &format!("{KEPT}*")],
        )?;
        let mut by_issue = BTreeMap::new();
        for line in listed.lines() {
            if let Some((tip, git_ref)) = line.split_once('\t')
                && let Some(issue) = issue_of(git_ref, tip)
            {
                by_issue
                    .entry(issue)
                    .or_insert_with(Vec::new)
                    .push((tip, git_ref));
            }
        }
        for ((repo, issue), refs) in by_issue {
            let span = tracing::info_span!("tidy.kept_tips", remote, repo, issue);
            let _entered = span.enter();
            match self.expires_at(repo, issue) {
                Ok(Some(at)) if at > self.now => {
                    *next = at.min(*next);
                    continue;
                }
                Ok(Some(_)) => {}
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(name: "tidy.kept_tips_failed", why = %error, "tidy.kept_tips_failed");
                    continue;
                }
            }
            for (tip, git_ref) in refs {
                let lease = format!("--force-with-lease={git_ref}:{tip}");
                if let Err(error) = self.git.run(
                    self.dir(),
                    &["push", "-q", &lease, remote, &format!(":{git_ref}")],
                ) {
                    tracing::warn!(name: "tidy.kept_tips_failed", git_ref, why = %error, "tidy.kept_tips_failed");
                    continue;
                }
                tracing::info!(name: "tidy.deleted_kept_tip", repo, issue, git_ref, "tidy.deleted_kept_tip");
            }
        }
        Ok(())
    }
}

pub(super) fn without_kept_tip(message: &str) -> String {
    let Some((before, trailers)) = message.rsplit_once("\n\n") else {
        return message.to_owned();
    };
    let others: Vec<&str> = trailers
        .lines()
        .filter(|line| line.split_once(": ").is_none_or(|(key, _)| key != TRAILER))
        .collect();
    format!("{before}\n\n{}", others.join("\n"))
}

pub(crate) fn tidy(setup: &mut Setup<'_>, now: Timestamp) -> Result<(), Error> {
    if setup
        .watched
        .check_kept_tips_at
        .is_some_and(|next| next > now)
        || tracker::Tracker::new(setup.store)
            .with_queue_cap(setup.settings.queue_cap)
            .landing_queue_full(now)?
            .is_some()
    {
        return Ok(());
    }
    let mut next = now
        .saturating_add(SignedDuration::from_hours(24))
        .unwrap_or(now);
    let site = Site {
        gh: &setup.settings.gh.impatient(),
        ..crate::run::fence_site(&setup.settings, &setup.repo, now)
    };
    if let Err(error) = site.tidy_kept_tips(&mut next) {
        tracing::warn!(name: "tidy.kept_tips_failed", why = %error, "tidy.kept_tips_failed");
    }
    setup.watched.check_kept_tips_at = Some(next);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::without_kept_tip;

    #[test]
    fn the_saved_tip_is_left_out_wherever_the_operators_trailers_put_it() {
        let claim = "Take it\n\nWf-Claim: a\nWf-Claimed-By: b";
        let signed = "\nWf-Model: m\nSigned-off-by: Operator <operator@example.test>";
        for after in ["", signed] {
            let kept = format!("{claim}\nWf-Kept-Tip: abc 1{after}");
            assert_eq!(without_kept_tip(&kept), format!("{claim}{after}"));
        }
    }
}
