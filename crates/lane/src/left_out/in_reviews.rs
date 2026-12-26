use crate::gather::{GATHER_STEP, GatherInput, Gathered};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

use super::{BY_A_RESOLVER, LeftOutUnread, MergeToRead, SettledBefore, settled_by_resolvers};

pub const LEFT_OUT_OF_MERGES: &str = "left-out-of-merges.md";

impl Cx<'_> {
    pub fn reviews_read_what_merges_left_out(&mut self) {
        self.reviews_read_what_merges_left_out = true;
    }

    pub(crate) fn is_next_what_merges_left_out(&self) -> Result<bool, Stop> {
        let input = GatherInput {
            name: LEFT_OUT_OF_MERGES,
        };
        Ok(self.next_step_is(GATHER_STEP, &input)? == Some(true))
    }

    pub(crate) fn add_what_merges_left_out(
        &mut self,
        workspace: &Workspace,
        commit: &str,
        read_first: &mut Vec<Gathered>,
    ) -> Result<(), Stop> {
        if !self.reviews_read_what_merges_left_out {
            return Ok(());
        }
        let is_next = match self.next_step_kind()? {
            Some(_) => self.is_next_what_merges_left_out()?,
            None => !self.merges_no_review_read(workspace, commit)?.is_empty(),
        };
        if !is_next {
            return Ok(());
        }
        let input = self.gather_with(workspace, LEFT_OUT_OF_MERGES, |cx, tree| {
            let mut told = Vec::new();
            for merge in cx.merges_no_review_read(tree, commit)? {
                told.extend(cx.left_out_in_words(tree, &merge, commit));
            }
            Ok::<_, Error>(told.join("\n\n"))
        })?;
        if input.bytes() > 0 {
            read_first.push(input);
        }
        Ok(())
    }

    fn merges_no_review_read(
        &self,
        workspace: &Workspace,
        commit: &str,
    ) -> Result<Vec<String>, Error> {
        let began = format!("^{}", self.own_changes_start(&workspace.base, commit)?);
        let read = self
            .earlier_review(self.next_seq)?
            .map(|review| format!("^{}", review.commit()));
        let mut args = vec!["rev-list", "--merges", "--first-parent", commit, &began];
        args.extend(read.as_deref());
        let listed = self.git().run(&workspace.path, &args)?;
        Ok(listed.lines().map(str::to_owned).collect())
    }

    fn left_out_in_words(
        &self,
        workspace: &Workspace,
        merge: &str,
        commit: &str,
    ) -> Option<String> {
        let read = || -> Result<_, LeftOutUnread> {
            let read = MergeToRead::at(&workspace.path, merge)?;
            let settled = self
                .store
                .sql()
                .map_err(Error::from)
                .and_then(|conn| settled_by_resolvers(conn, read.sides()))
                .unwrap_or_else(|why| {
                    self.log_left_out_unread(merge, &why.to_string());
                    SettledBefore {
                        how: String::from(BY_A_RESOLVER),
                        ..SettledBefore::default()
                    }
                });
            read.left_out(Some(commit), &self.settings.resolvers, settled)
        };
        match read() {
            Ok(left_out) => (!left_out.is_empty()).then(|| left_out.to_text()),
            Err(why) => {
                let why = why.to_string();
                self.log_left_out_unread(merge, &why);
                Some(format!(
                    "What the settling of merge {merge} left out could not be read, which says nothing about the change: {why}"
                ))
            }
        }
    }

    fn log_left_out_unread(&self, merge: &str, why: &str) {
        tracing::warn!(
            name: "merge.left_out_unread",
            unit = self.unit.id.0,
            attempt = self.attempt,
            merge,
            why,
            "merge.left_out_unread"
        );
    }
}
