const CACHE_ANSWERS: [&str; 3] = ["cache hit", "cache miss", "cache bypass"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Prefix {
    text: String,
    package: String,
}

#[derive(Clone, Default)]
pub struct Packages(Vec<Prefix>);

impl Packages {
    pub fn split<'l>(&mut self, line: &'l str) -> Option<(usize, &'l str)> {
        let known = self
            .0
            .iter()
            .enumerate()
            .find_map(|(at, prefix)| Some((at, prefix.taken_from(line)?)));
        known.or_else(|| {
            let prefix = turbo(line).or_else(|| pnpm(line))?;
            let after = prefix.taken_from(line).unwrap_or("");
            self.0.push(prefix);
            Some((self.0.len() - 1, after))
        })
    }

    pub fn names(self) -> impl Iterator<Item = String> {
        self.0.into_iter().map(|prefix| prefix.package)
    }
}

impl Prefix {
    fn taken_from<'l>(&self, line: &'l str) -> Option<&'l str> {
        line.strip_prefix(&self.text)
            .or_else(|| (line == self.text.trim_end()).then_some(""))
    }
}

fn is_a_word(text: &str) -> bool {
    !text.is_empty() && !text.contains(char::is_whitespace)
}

fn turbo(line: &str) -> Option<Prefix> {
    let (named, after) = line.split_once(": ")?;
    let (package, task) = named.split_once(':')?;
    let announces =
        after.trim().is_empty() || CACHE_ANSWERS.iter().any(|answer| after.starts_with(answer));
    let begins_as_a_task = task.starts_with(|c: char| c.is_alphabetic() || c == '_');
    (announces && begins_as_a_task && is_a_word(package) && is_a_word(task)).then(|| Prefix {
        text: format!("{named}: "),
        package: package.to_owned(),
    })
}

fn pnpm(line: &str) -> Option<Prefix> {
    let (named, _command) = line.split_once("$ ")?;
    let (package, script) = named.split_once(' ')?;
    (is_a_word(package) && is_a_word(script)).then(|| Prefix {
        text: format!("{named}: "),
        package: package.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::Packages;

    #[test]
    fn only_a_prefix_a_workspace_runner_announced_is_taken_off() {
        let mut packages = Packages::default();
        for (line, split) in [
            ("@w/a:test: too early", None),
            ("src/a.py:1:7: ", None),
            ("crate::module: ", None),
            (
                "@w/a:test: cache miss, executing 0f",
                Some((0, "cache miss, executing 0f")),
            ),
            ("@w/a:test:   indented", Some((0, "  indented"))),
            ("@w/a:test:", Some((0, ""))),
            ("//:lint: ", Some((1, ""))),
            ("packages/b test:unit$ vitest run", Some((2, ""))),
            ("packages/b test:unit:  FAIL  x", Some((2, " FAIL  x"))),
            ("AssertionError: no", None),
        ] {
            assert_eq!(packages.split(line), split, "{line}");
        }
        assert_eq!(
            packages.names().collect::<Vec<_>>(),
            ["@w/a", "//", "packages/b"]
        );
    }
}
