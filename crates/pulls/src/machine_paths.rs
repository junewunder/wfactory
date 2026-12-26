use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use wf::Checkout;

const NOBODYS_HOME: [&str; 5] = ["me", "runner", "user", "username", "you"];
const ON_EVERY_MACHINE: [&str; 12] = [
    "bin", "boot", "dev", "etc", "lib", "lib64", "opt", "proc", "run", "sbin", "sys", "usr",
];

static PATH: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:^|file://|[^\w./~:@-])((?:/[\w.@+~%-]+)+|[A-Za-z]:\\+Users\\+[\w.-]+)").ok()
});

pub struct MachinePaths {
    roots: Vec<String>,
}

fn spelled(path: &Path) -> impl Iterator<Item = String> {
    [std::path::absolute(path), path.canonicalize()]
        .into_iter()
        .filter_map(Result::ok)
        .map(|path| path.to_string_lossy().trim_end_matches('/').to_owned())
        .filter(|path| path.matches('/').count() > 1)
}

impl MachinePaths {
    pub fn of(checkout: &Checkout<'_>) -> MachinePaths {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let roots = [
            checkout.root.to_path_buf(),
            checkout.state_dir.to_path_buf(),
        ]
        .into_iter()
        .chain(home)
        .flat_map(|root| spelled(&root).collect::<Vec<_>>())
        .collect();
        MachinePaths { roots }
    }

    fn root_in(&self, line: &str) -> Option<&str> {
        let is_whole = |(at, root): (usize, &str)| {
            !line[..at].ends_with(char::is_alphanumeric)
                && !line[at + root.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '-')
        };
        self.roots
            .iter()
            .find(|root| line.match_indices(root.as_str()).any(is_whole))
            .map(String::as_str)
    }

    fn in_line(&self, line: &str) -> Option<String> {
        let paths = PATH.as_ref()?.captures_iter(line);
        paths
            .filter_map(|found| found.get(1))
            .map(|path| path.as_str().trim_end_matches('.'))
            .find(|path| self.root_in(path).is_some() || is_of_a_machine(path))
            .or_else(|| self.root_in(line))
            .map(str::to_owned)
    }

    pub fn first_in(&self, text: &str) -> Option<(usize, String)> {
        text.lines()
            .enumerate()
            .find_map(|(at, line)| Some((at + 1, self.in_line(line)?)))
    }
}

fn is_of_a_machine(path: &str) -> bool {
    if !path.starts_with('/') {
        return true;
    }
    let mut folders = path.split('/').filter(|folder| !folder.is_empty());
    let (first, second) = match (folders.next(), folders.next(), folders.next()) {
        (Some("var"), Some("home"), Some(name)) => ("home", Some(name)),
        (Some(first), second, _) => (first, second),
        (None, ..) => return false,
    };
    match (first, second) {
        ("home" | "Users", Some(name)) => !NOBODYS_HOME.contains(&name),
        (_, None) => false,
        (first, Some(_)) => !ON_EVERY_MACHINE.contains(&first) && Path::new(path).exists(),
    }
}

#[cfg(test)]
mod tests {
    use super::MachinePaths;

    #[test]
    fn a_path_of_a_machine_is_told_from_one_that_says_nothing_of_it() {
        let paths = MachinePaths {
            roots: vec![String::from("/work of ada/lamp")],
        };
        for line in [
            "see /home/ada/lamp/src/a.rs.",
            "(`/Users/ada/lamp`)",
            "file:///var/home/ada/a.log",
            r"C:\Users\ada\lamp",
            "--dir=/home/ada",
            "in /work of ada/lamp/src",
        ] {
            assert!(paths.first_in(line).is_some(), "{line}");
        }
        for line in [
            "https://example.com/home/ada/lamp",
            "src/home/ada.rs",
            "/usr/bin/env sh",
            "GET /lamps/7/state",
            "~/.config/lamp",
            "/home/user/lamp",
            "/work of ada/lamp-post",
        ] {
            assert_eq!(paths.first_in(line), None, "{line}");
        }
    }
}
