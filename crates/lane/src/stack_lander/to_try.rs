use std::collections::VecDeque;

use super::{Finished, Purpose, Sorted};

pub(super) struct Group {
    pub(super) asked: Vec<Finished>,
    pub(super) purpose: Purpose,
}

pub(super) struct ToTry {
    groups_last_first: Vec<Group>,
    wait_for_the_groups: Vec<Finished>,
    each_alone_at_the_end: VecDeque<Finished>,
}

impl ToTry {
    pub(super) fn new(first: Vec<Finished>, wait_for_it: Vec<Finished>) -> ToTry {
        ToTry {
            groups_last_first: vec![Group {
                asked: first,
                purpose: Purpose::ToLand,
            }],
            wait_for_the_groups: wait_for_it,
            each_alone_at_the_end: VecDeque::new(),
        }
    }

    pub(super) fn next(&mut self) -> Option<Group> {
        if let Some(group) = self.groups_last_first.pop() {
            return Some(group);
        }
        if !self.wait_for_the_groups.is_empty() {
            return Some(Group {
                asked: std::mem::take(&mut self.wait_for_the_groups),
                purpose: Purpose::ToLand,
            });
        }
        self.each_alone_at_the_end.pop_front().map(judged_alone)
    }

    pub(super) fn try_next(&mut self, asked: Vec<Finished>, purpose: Purpose) {
        self.groups_last_first.push(Group { asked, purpose });
    }

    pub(super) fn try_each_alone_at_the_end(&mut self, these: Vec<Finished>) {
        self.each_alone_at_the_end.extend(these);
    }

    pub(super) fn try_sorted(&mut self, sorted: Sorted) {
        self.try_each_alone_at_the_end(sorted.judged_alone);
        if sorted.pass_together.is_empty() {
            let each_alone = sorted.left_out.into_iter().rev().map(judged_alone);
            self.groups_last_first.extend(each_alone);
        } else {
            self.wait_for_the_groups.extend(sorted.left_out);
            self.try_next(sorted.pass_together, Purpose::ToLand);
        }
    }

    pub(super) fn try_the_groups_as_one(&mut self) {
        let groups = self.groups_last_first.drain(..).rev();
        let mut rest: Vec<Finished> = groups.flat_map(|group| group.asked).collect();
        if self.wait_for_the_groups.is_empty() {
            rest.extend(self.each_alone_at_the_end.drain(..));
        }
        self.try_next(rest, Purpose::ToLand);
    }
}

fn judged_alone(one: Finished) -> Group {
    Group {
        asked: vec![one],
        purpose: Purpose::FindsACulprit,
    }
}
