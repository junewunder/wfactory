use std::time::Instant;

use wf::guard::{GitAct, InGit, RefSent};

use super::push::remote_at;
use super::tree::{Content, Tree};
use super::{Call, Moment, Sending, Text};

pub fn each_text_git_sends(
    in_git: &InGit,
    stops_by: Option<Instant>,
    take: &mut dyn FnMut(Text),
) -> anyhow::Result<Vec<String>> {
    let index = match &in_git.act {
        GitAct::Commit { index } => index.clone(),
        GitAct::Push { .. } => None,
    };
    let call = Call {
        moment: Moment::BeforeItRuns,
        command: String::new(),
        its_scripts: String::new(),
        ran: Vec::new(),
        written: Vec::new(),
        something_not_named: false,
        index,
        stops_by,
    };
    let mut not_read = Vec::new();
    let mut sending = Sending {
        call: &call,
        take,
        not_read: &mut not_read,
        has_told_the_call: true,
    };
    match &in_git.act {
        GitAct::Commit { .. } => {
            let mut tree = Tree::at(in_git.folder.clone())?;
            tree.bases.extend(tree.merging.take());
            sending.added(&tree.top, &tree.bases, &Content::Index, None, &|_| true)?;
        }
        GitAct::Push { remote, refs } => sending.refs_sent(in_git, remote, refs)?,
    }
    Ok(not_read)
}

impl Sending<'_> {
    fn refs_sent(&mut self, in_git: &InGit, remote: &str, refs: &[RefSent]) -> anyhow::Result<()> {
        let top = &in_git.folder;
        let mut revisions: Vec<&str> = refs
            .iter()
            .filter_map(|sent| sent.local.as_deref())
            .collect();
        if revisions.is_empty() {
            return Ok(());
        }
        let tracked = remote_at(top, remote)?.map(|name| format!("--remotes={name}"));
        let there = refs.iter().filter_map(|sent| sent.remote.as_deref());
        let there: Vec<&str> = there.chain(tracked.as_deref()).collect();
        if !there.is_empty() {
            revisions.push("--not");
            revisions.extend(there);
        }
        self.log_of(top, &revisions, &|_| true)
    }
}
