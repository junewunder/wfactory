use super::{
    Answer, Base, FAILURES_BELIEVED_ALONE, Finished, Gated, Stack, StackGate, StackLander, numbers,
    pass_by,
};
use crate::{EarlierPasses, Error, ToGate};

pub(super) struct FailedTests {
    pub(super) names: Vec<String>,
    files: String,
}

impl FailedTests {
    pub(super) fn failed_on(&self, stack: &Stack) -> bool {
        self.files == stack.files
    }
}

pub(super) struct FailedAlone {
    base: String,
    files: String,
    tests: Vec<String>,
    by: StackGate,
}

impl FailedAlone {
    pub(super) fn new(stack: &Stack, tests: &[String], by: StackGate) -> FailedAlone {
        FailedAlone {
            base: stack.base.clone(),
            files: stack.files.clone(),
            tests: tests.to_vec(),
            by,
        }
    }

    fn is_of(&self, stack: &Stack, tests: &[String]) -> bool {
        self.base == stack.base && self.files == stack.files && self.tests == tests
    }
}

pub(super) enum Split {
    Sort(Option<FailedTests>),
    CheckWholeAgain,
    Halve,
    StartOver,
    NoVerdict { why: String },
}

pub(super) struct TestsPassed {
    commit: String,
    names: Vec<String>,
}

impl StackLander {
    pub fn sorts_by_named_tests(mut self, sorts: bool) -> StackLander {
        self.sorts_by_named_tests = sorts;
        self
    }

    pub fn is_sorting_by_named_tests(&self) -> bool {
        self.sorts_by_named_tests
    }

    pub(super) fn how_to_split<E: From<Error>>(
        &mut self,
        stack: &Stack,
        Answer { by, gated }: &Answer,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Split, E> {
        if *by == StackGate::Quick {
            return Ok(match self.passes_alone(&stack.base, *by, gate)? {
                Base::Passes => Split::Sort(None),
                Base::Fails => Split::Halve,
                Base::Moved => Split::StartOver,
                Base::NoVerdict { why } => Split::NoVerdict { why },
            });
        }
        let names = match gated {
            Gated::Failed { failed_tests, .. } if self.sorts_by_named_tests => failed_tests,
            _ => return Ok(Split::Halve),
        };
        if names.is_empty() {
            return Ok(Split::Halve);
        }
        self.git
            .restore(&self.tree(), &stack.commit)
            .map_err(Error::from)?;
        match self.tests_gated(stack, names, gate)? {
            Gated::Failed { .. } => {}
            Gated::Passed { .. } | Gated::PassedBefore { .. } => {
                return Ok(self.they_fail_only_sometimes(stack, names));
            }
            Gated::Stopped { why } => return Ok(Split::NoVerdict { why }),
            Gated::DiskFull { .. } => return Ok(Split::CheckWholeAgain),
            Gated::NoVerdict { .. } => return Ok(Split::Halve),
        }
        Ok(match self.branch_passes_tests(&stack.base, names, gate)? {
            Base::Passes => Split::Sort(Some(FailedTests {
                names: names.clone(),
                files: stack.files.clone(),
            })),
            Base::Moved => Split::StartOver,
            Base::Fails | Base::NoVerdict { .. } => Split::Halve,
        })
    }

    fn they_fail_only_sometimes(&mut self, stack: &Stack, tests: &[String]) -> Split {
        let checked_again = self.checked_whole_again.insert(stack.files.clone());
        say_they_fail_only_sometimes(stack, tests, checked_again);
        if !checked_again {
            return Split::Halve;
        }
        self.failed.remove(&(StackGate::Full, stack.files.clone()));
        Split::CheckWholeAgain
    }

    pub(super) fn confirmed_by_its_tests<E: From<Error>>(
        &mut self,
        stack: &Stack,
        by: StackGate,
        failed: &Gated,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Option<Gated>, E> {
        let tests = match failed {
            Gated::Failed { failed_tests, .. }
                if self.sorts_by_named_tests && by == StackGate::Full =>
            {
                failed_tests
            }
            _ => return Ok(None),
        };
        self.look_at_the_toolchain();
        let key = (by, stack.files.clone());
        let failed_once = self
            .failed
            .get(&key)
            .is_some_and(|known| known.times < FAILURES_BELIEVED_ALONE);
        if tests.is_empty() || !failed_once || self.any_left_before_the_next_check(stack) {
            return Ok(None);
        }
        let again = self.tests_gated(stack, tests, gate)?;
        match &again {
            Gated::Failed { .. } => {
                if let Some(known) = self.failed.get_mut(&key) {
                    known.times = FAILURES_BELIEVED_ALONE;
                }
                return Ok(Some(failed.clone()));
            }
            Gated::Stopped { .. } => return Ok(Some(again)),
            Gated::Passed { .. } | Gated::PassedBefore { .. } => {
                say_they_fail_only_sometimes(stack, tests, true);
            }
            Gated::NoVerdict { .. } | Gated::DiskFull { .. } => {}
        }
        self.git
            .restore(&self.tree(), &stack.commit)
            .map_err(Error::from)?;
        Ok(None)
    }

    pub(super) fn sorting_gated<E: From<Error>>(
        &mut self,
        stack: &Stack,
        tests: &[String],
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Answer, E> {
        Ok(if tests.is_empty() {
            let by = StackGate::Quick;
            let gated = self.gated(stack, by, gate)?;
            Answer { by, gated }
        } else {
            let by = StackGate::NamedTests;
            let gated = self.tests_gated(stack, tests, gate)?;
            Answer { by, gated }
        })
    }

    pub(super) fn branch_passes_what_sorts<E: From<Error>>(
        &mut self,
        base: &str,
        by: StackGate,
        tests: &[String],
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Base, E> {
        match by {
            StackGate::NamedTests => self.branch_passes_tests(base, tests, gate),
            StackGate::Quick | StackGate::Full => self.passes_alone(base, by, gate),
        }
    }

    fn branch_passes_tests<E: From<Error>>(
        &mut self,
        base: &str,
        tests: &[String],
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Base, E> {
        self.look_at_the_toolchain();
        let known = self.branch_passed_tests.as_ref().is_some_and(|passed| {
            passed.commit == base && tests.iter().all(|test| passed.names.contains(test))
        });
        if known || pass_by(&self.passed_this_round, base, StackGate::Full).is_some() {
            return Ok(Base::Passes);
        }
        let alone = self.branch_alone()?;
        if alone.base != base {
            return Ok(Base::Moved);
        }
        let base = Base::of(self.tests_gated(&alone, tests, gate)?);
        if matches!(base, Base::Passes) {
            self.branch_passed_tests = Some(TestsPassed {
                commit: alone.base,
                names: tests.to_vec(),
            });
        }
        Ok(base)
    }

    fn tests_gated<E: From<Error>>(
        &mut self,
        stack: &Stack,
        tests: &[String],
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Gated, E> {
        self.look_at_the_toolchain();
        self.gated_anew(
            stack,
            StackGate::NamedTests,
            tests,
            EarlierPasses::NotCounted,
            gate,
        )
    }

    pub(super) fn failed_alone_by(&self, stack: &Stack, tests: &[String]) -> Option<StackGate> {
        let [one] = stack.on.as_slice() else {
            return None;
        };
        let failed = self.failed_alone_in_the_sort.get(&one.key())?;
        failed.is_of(stack, tests).then_some(failed.by)
    }

    pub(super) fn is_left_out_and_not_judged(&self, one: &Finished) -> bool {
        self.left_out_and_not_judged.contains_key(&one.key())
    }

    pub(super) fn tests_that_left_out(&self, one: &Finished) -> Vec<String> {
        self.left_out_and_not_judged
            .get(&one.key())
            .cloned()
            .unwrap_or_default()
    }
}

fn say_they_fail_only_sometimes(stack: &Stack, tests: &[String], checked_again: bool) {
    tracing::warn!(name: "stack_lander.tests_fail_only_sometimes", pull_requests = ?numbers(&stack.on), commit = stack.commit, tests = ?tests, checked_again, "stack_lander.tests_fail_only_sometimes");
}
