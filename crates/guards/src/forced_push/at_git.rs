use wf::guard::{Advice, Answer, Found, GitAct, InGit, RefSent};
use wf::shell_join;

use super::clone::{BRANCHES, CloneHere};
use super::judged::{Refuses, TAGS, deletes_the_default, named};

const GIT: &str = "git";
const A_REMOTE_WITH_NO_NAME: &str = "the remote";

pub fn judged(in_git: &InGit, refuses: Refuses) -> anyhow::Result<Option<Found>> {
    let GitAct::Push { remote, refs } = &in_git.act else {
        return Ok(None);
    };
    let clone = CloneHere {
        folder: &in_git.folder,
    };
    let name = clone.remotes_at(remote)?.into_iter().next();
    let defaults = clone.default_branches(name.as_deref().unwrap_or(remote))?;
    let pushing = Pushing {
        clone,
        remote: name.as_deref().unwrap_or(A_REMOTE_WITH_NO_NAME),
        defaults,
        refuses,
    };
    for sent in refs {
        if let Some(advice) = pushing.judged(sent)? {
            return Ok(Some(Found {
                answer: Answer::Refuse,
                advice,
            }));
        }
    }
    Ok(None)
}

struct Pushing<'a> {
    clone: CloneHere<'a>,
    remote: &'a str,
    defaults: Vec<String>,
    refuses: Refuses,
}

impl Pushing<'_> {
    fn judged(&self, sent: &RefSent) -> anyhow::Result<Option<Advice>> {
        let RefSent {
            local,
            remote: there,
            remote_name,
            ..
        } = sent;
        let branch = remote_name.strip_prefix(BRANCHES);
        let Some(local) = local else {
            return Ok(branch
                .filter(|branch| self.defaults.iter().any(|default| default == branch))
                .map(|branch| deletes_the_default(branch, self.remote)));
        };
        let Some(there) = there.as_ref().filter(|there| *there != local) else {
            return Ok(None);
        };
        let Some(branch) = branch else {
            let moves_a_tag =
                self.refuses == Refuses::EveryForcedPush && remote_name.starts_with(TAGS);
            return Ok(moves_a_tag.then(|| Advice {
                reason: format!(
                    "This push would move {remote_name} on {}, and this repository allows no forced push.",
                    self.remote
                ),
                instead: String::from("Leave the tag where it is, and make a new one."),
            }));
        };
        let what_goes = if self.clone.commit(there)?.is_none() {
            format!("it is at {there}, a commit this clone has never fetched")
        } else {
            let dropped = self.clone.commits(there, std::slice::from_ref(local))?;
            if dropped.is_empty() {
                return Ok(None);
            }
            format!("these would go: {}", named(&dropped))
        };
        Ok(Some(Advice {
            reason: format!(
                "This push would drop commits that {branch} has on {}: {what_goes}.",
                self.remote
            ),
            instead: self.how_to_merge(branch),
        }))
    }

    fn how_to_merge(&self, branch: &str) -> String {
        let git = |does: &[&str]| {
            let words: Vec<String> = [&[GIT], does]
                .concat()
                .into_iter()
                .map(str::to_owned)
                .collect();
            shell_join(&words)
        };
        let remote = if self.remote == A_REMOTE_WITH_NO_NAME {
            "ADDRESS"
        } else {
            self.remote
        };
        format!(
            "On the branch you push, bring in what the remote has with a merge, `{}` and then `{}`, and push without force. To replace pushed commits, push the new ones to a branch of another name.",
            git(&["fetch", remote, branch]),
            git(&["merge", "FETCH_HEAD"])
        )
    }
}
