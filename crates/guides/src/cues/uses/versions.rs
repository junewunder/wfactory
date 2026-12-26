use std::cmp::Ordering;

const FORM: &str = "write a package, such as streams or @scope/streams, and after an @ the version it is about where that matters, such as streams@3, streams@3.1 or streams@>=3 <5. Where the code imports a package under another name than manifests and lock files have, write both, such as yaml from pyyaml@6";
const BETWEEN_THE_NAMES: &str = " from ";

pub struct Package<'w> {
    pub written: &'w str,
    pub imported_as: &'w str,
    pub name: &'w str,
    bounds: Vec<Bound>,
}

type Allows = fn(Ordering) -> bool;

struct Bound {
    allows: Allows,
    numbers: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Yes,
    No,
    NotKnown,
}

impl<'w> Package<'w> {
    pub fn read(written: &'w str) -> Result<Package<'w>, String> {
        let wrong = || format!("{written:?} names no package this can look for: {FORM}");
        let (imported_as, installed) = match written.split_once(BETWEEN_THE_NAMES) {
            Some((imported_as, installed)) => (Some(imported_as), installed),
            None => (None, written),
        };
        let version_begins = installed
            .char_indices()
            .skip(1)
            .find_map(|(at, letter)| (letter == '@').then_some(at));
        let (name, range) = match version_begins {
            Some(at) => (&installed[..at], Some(&installed[at + 1..])),
            None => (installed, None),
        };
        let imported_as = imported_as.unwrap_or(name);
        if !is_a_package(name) || !is_a_package(imported_as) {
            return Err(wrong());
        }
        let bounds = match range {
            None => Vec::new(),
            Some(range) => {
                let bounds: Option<Vec<Bound>> = range
                    .split([' ', ','])
                    .filter(|part| !part.is_empty())
                    .map(Bound::read)
                    .collect();
                bounds
                    .filter(|bounds| !bounds.is_empty())
                    .ok_or_else(wrong)?
            }
        };
        Ok(Package {
            written,
            imported_as,
            name,
            bounds,
        })
    }

    pub fn has_a_version(&self) -> bool {
        !self.bounds.is_empty()
    }

    pub fn fits(&self, there: &[String]) -> Fit {
        if !self.has_a_version() {
            return Fit::Yes;
        }
        let (all, fitting) = self.count(there);
        match fitting {
            _ if all == 0 => Fit::NotKnown,
            0 => Fit::No,
            fitting if fitting == all => Fit::Yes,
            _ => Fit::NotKnown,
        }
    }

    pub fn fits_one_of(&self, there: &[String]) -> Fit {
        match self.count(there) {
            (0, _) => Fit::NotKnown,
            (_, 0) => Fit::No,
            _ => Fit::Yes,
        }
    }

    fn count(&self, there: &[String]) -> (usize, usize) {
        let known: Vec<Vec<u64>> = there.iter().filter_map(|it| numbers_of(it)).collect();
        let fits = |version: &&Vec<u64>| self.bounds.iter().all(|bound| bound.holds(version));
        (known.len(), known.iter().filter(fits).count())
    }
}

fn is_a_package(name: &str) -> bool {
    let is_plain = |part: &str| {
        part.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '_')
            && part
                .chars()
                .all(|it| it.is_ascii_alphanumeric() || matches!(it, '-' | '_' | '.'))
    };
    match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, name)| is_plain(scope) && is_plain(name)),
        None => is_plain(name),
    }
}

impl Bound {
    fn read(written: &str) -> Option<Bound> {
        let ways: [(&str, Allows); 6] = [
            (">=", Ordering::is_ge),
            ("<=", Ordering::is_le),
            (">", Ordering::is_gt),
            ("<", Ordering::is_lt),
            ("=", Ordering::is_eq),
            ("", Ordering::is_eq),
        ];
        let (allows, numbers) = ways
            .into_iter()
            .find_map(|(sign, allows)| Some((allows, written.strip_prefix(sign)?)))?;
        let numbers: Result<Vec<u64>, _> = numbers.split('.').map(str::parse).collect();
        Some(Bound {
            allows,
            numbers: numbers.ok()?,
        })
    }

    fn holds(&self, version: &[u64]) -> bool {
        let as_far_as_said = version
            .iter()
            .copied()
            .chain(std::iter::repeat(0))
            .take(self.numbers.len());
        (self.allows)(as_far_as_said.cmp(self.numbers.iter().copied()))
    }
}

fn numbers_of(version: &str) -> Option<Vec<u64>> {
    let without_an_epoch = version.split_once('!').map_or(version, |(_, rest)| rest);
    let mut numbers = Vec::new();
    for part in without_an_epoch.split('.') {
        let digits = part.len()
            - part
                .trim_start_matches(|it: char| it.is_ascii_digit())
                .len();
        let Ok(number) = part[..digits].parse() else {
            break;
        };
        numbers.push(number);
        if digits < part.len() {
            break;
        }
    }
    (!numbers.is_empty()).then_some(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(written: &str, there: &[&str]) -> Fit {
        let there: Vec<String> = there.iter().map(|it| (*it).to_owned()).collect();
        Package::read(written).unwrap().fits(&there)
    }

    #[test]
    fn a_version_is_compared_as_far_as_the_cue_says_it() {
        for (written, version, fit) in [
            ("a@1", "1.9.3", Fit::Yes),
            ("a@1", "10.0.0", Fit::No),
            ("a@1.2", "1.2.9", Fit::Yes),
            ("a@1.2", "1.3.0", Fit::No),
            ("a@1.2.0", "1.2", Fit::Yes),
            ("@s/a@=2", "2.0.0-rc.1", Fit::Yes),
            ("a@<2", "2.0.0-rc.1", Fit::No),
            ("a@>=1.2 <3", "2.9.9", Fit::Yes),
            ("a@>=1.2,<3", "3.0.0", Fit::No),
            ("a@>1.2", "1.2.9", Fit::No),
            ("a@<=1.2", "1.2.9", Fit::Yes),
            ("a@2", "2rc1", Fit::Yes),
            ("a@2", "1!2.0", Fit::Yes),
            ("a@2", "2.0.0(b@1.0.0)", Fit::Yes),
            ("a@2", "link:../a", Fit::NotKnown),
            ("a", "9", Fit::Yes),
        ] {
            assert_eq!(fits(written, &[version]), fit, "{written} {version}");
        }
        assert_eq!(fits("a@1", &[]), Fit::NotKnown);
        assert_eq!(fits("a@1", &["1.0.0", "2.0.0"]), Fit::NotKnown);
    }

    #[test]
    fn a_package_has_the_name_it_is_imported_by_and_the_one_it_is_installed_by() {
        for (written, imported_as, name) in [
            ("yaml from pyyaml@6", "yaml", "pyyaml"),
            ("@s/a@1", "@s/a", "@s/a"),
        ] {
            let package = Package::read(written).unwrap();
            assert_eq!((package.imported_as, package.name), (imported_as, name));
        }
        assert_eq!(fits("yaml from pyyaml@6", &["5.4.1"]), Fit::No);
    }

    #[test]
    fn what_names_no_package_or_no_version_is_a_fault() {
        for written in [
            "a",
            "a-b_c.d",
            "@s/a",
            "@s/a@1.2",
            "a@>=1 <2",
            "a from b-c@>=1 <2",
        ] {
            assert!(Package::read(written).is_ok(), "{written}");
        }
        for written in [
            "",
            " ",
            "a b",
            "a/b",
            "@s",
            "@s/a/b",
            "./a",
            "a@",
            "a@ ",
            "a@^1",
            "a@latest",
            "a@1.x",
            "a@>= 1",
            "é",
            "a from",
            "a from ",
            "a@1 from b",
            "a from b from c",
            "a/b from c",
        ] {
            assert!(Package::read(written).is_err(), "{written}");
        }
    }
}
