use std::collections::VecDeque;

use super::{Finished, Sorted};

pub(super) struct ToTry {
    groups_last_first: Vec<Vec<Finished>>,
    wait_for_the_groups: Vec<Finished>,
    each_alone_at_the_end: VecDeque<Finished>,
}

impl ToTry {
    pub(super) fn new(first: Vec<Finished>, wait_for_it: Vec<Finished>) -> ToTry {
        ToTry {
            groups_last_first: vec![first],
            wait_for_the_groups: wait_for_it,
            each_alone_at_the_end: VecDeque::new(),
        }
    }

    pub(super) fn next(&mut self) -> Option<Vec<Finished>> {
        if let Some(group) = self.groups_last_first.pop() {
            return Some(group);
        }
        if !self.wait_for_the_groups.is_empty() {
            return Some(std::mem::take(&mut self.wait_for_the_groups));
        }
        self.each_alone_at_the_end.pop_front().map(|one| vec![one])
    }

    pub(super) fn try_next(&mut self, group: Vec<Finished>) {
        self.groups_last_first.push(group);
    }

    pub(super) fn try_each_alone_at_the_end(&mut self, these: Vec<Finished>) {
        self.each_alone_at_the_end.extend(these);
    }

    pub(super) fn try_sorted(&mut self, sorted: Sorted) {
        self.try_each_alone_at_the_end(sorted.judged_alone);
        if sorted.pass_together.is_empty() {
            let each_alone = sorted.left_out.into_iter().rev().map(|one| vec![one]);
            self.groups_last_first.extend(each_alone);
        } else {
            self.wait_for_the_groups.extend(sorted.left_out);
            self.try_next(sorted.pass_together);
        }
    }

    pub(super) fn try_the_groups_as_one(&mut self) {
        let mut rest: Vec<Finished> = self.groups_last_first.drain(..).rev().flatten().collect();
        if self.wait_for_the_groups.is_empty() {
            rest.extend(self.each_alone_at_the_end.drain(..));
        }
        self.try_next(rest);
    }
}
