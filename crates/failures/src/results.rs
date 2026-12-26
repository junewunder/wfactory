#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundIn {
    Test { binary: Option<String> },
    Build { file: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub found_in: FoundIn,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Results {
    pub failed: Vec<Named>,
    pub passed: Vec<Named>,
    pub ignored: Vec<Named>,
    pub binaries_run: Vec<String>,
    pub ran_every_test: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllThatFailed {
    pub failed: Vec<Named>,
    pub not_finished: Vec<Named>,
    pub without_a_name: u64,
}

impl AllThatFailed {
    pub fn is_empty(&self) -> bool {
        self.failed.is_empty() && self.not_finished.is_empty() && self.without_a_name == 0
    }

    pub fn and(mut self, other: AllThatFailed) -> AllThatFailed {
        self.failed.extend(other.failed);
        self.not_finished.extend(other.not_finished);
        self.without_a_name += other.without_a_name;
        self
    }

    pub fn not_in(&self, other: &AllThatFailed) -> AllThatFailed {
        let missing = |ours: &[Named], theirs: &[Named]| {
            ours.iter()
                .filter(|one| !theirs.iter().any(|other| one.may_be(other)))
                .cloned()
                .collect()
        };
        AllThatFailed {
            failed: missing(&self.failed, &other.failed),
            not_finished: missing(&self.not_finished, &other.not_finished),
            without_a_name: self.without_a_name,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Before<'r> {
    Passed,
    Failed(&'r Results),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Earlier,
    New,
    NoResultBefore,
    SeveralOfThatName,
}

fn without_its_line(name: &str) -> &str {
    name.strip_suffix(')')
        .and_then(|name| name.rsplit_once(" (line "))
        .filter(|(_, line)| line.parse::<u32>().is_ok())
        .map_or(name, |(name, _)| name)
}

impl Named {
    pub fn is_a_test(&self) -> bool {
        matches!(self.found_in, FoundIn::Test { .. })
    }

    pub fn may_be(&self, other: &Named) -> bool {
        let same = |one: &Option<String>, other: &Option<String>| match (one, other) {
            (Some(one), Some(other)) => one == other,
            _ => true,
        };
        without_its_line(&self.name) == without_its_line(&other.name)
            && match (&self.found_in, &other.found_in) {
                (FoundIn::Test { binary: one }, FoundIn::Test { binary: other })
                | (FoundIn::Build { file: one }, FoundIn::Build { file: other }) => {
                    same(one, other)
                }
                _ => false,
            }
    }

    fn times_in(&self, among: &[Named]) -> usize {
        among.iter().filter(|other| self.may_be(other)).count()
    }
}

impl Results {
    pub fn told_beside(&self, before: Before<'_>) -> Vec<(&str, Told)> {
        self.failed
            .iter()
            .map(|failure| {
                let told = match before {
                    Before::Passed => Told::New,
                    Before::Failed(before) => self.told_of(failure, before),
                };
                (failure.name.as_str(), told)
            })
            .collect()
    }

    fn told_of(&self, failure: &Named, before: &Results) -> Told {
        let failed_before = failure.times_in(&before.failed);
        let passed_before = failure.times_in(&before.passed);
        if failed_before > 0 {
            let as_often = failed_before >= failure.times_in(&self.failed);
            return match as_often && passed_before == 0 {
                true => Told::Earlier,
                false => Told::SeveralOfThatName,
            };
        }
        if passed_before > 0 {
            let results_now = failure.times_in(&self.failed) + failure.times_in(&self.passed);
            return match passed_before >= results_now {
                true => Told::New,
                false => Told::SeveralOfThatName,
            };
        }
        match self.was_absent_from(before, failure) {
            true => Told::New,
            false => Told::NoResultBefore,
        }
    }

    fn was_absent_from(&self, before: &Results, failure: &Named) -> bool {
        let FoundIn::Test {
            binary: Some(binary),
        } = &failure.found_in
        else {
            return false;
        };
        let times = |among: &[String]| among.iter().filter(|other| *other == binary).count();
        let ran_whole = times(&before.ran_every_test);
        ran_whole > 0
            && ran_whole >= times(&self.binaries_run)
            && failure.times_in(&before.ignored) == 0
    }
}
