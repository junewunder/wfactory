use std::path::{Path, PathBuf};
use std::process::Command;

const BEFORE_A_TESTS_NAME: &str = "::";
const MOST_NEAREST: usize = 5;

pub struct Asked<'t> {
    pub path: &'t str,
    pub test: Option<&'t str>,
}

pub fn asked(target: &str) -> Result<Asked<'_>, String> {
    if target.contains(char::is_control) {
        return Err(format!(
            "{target:?} holds a line feed or another control character: name one target, on one line"
        ));
    }
    if target.starts_with('-') {
        return Err(starts_with_a_dash(target));
    }
    let (path, test) = match target.split_once(BEFORE_A_TESTS_NAME) {
        Some((path, test)) => (path, Some(test)),
        None => (target, None),
    };
    if path.is_empty() {
        return Err(format!("{target:?} names no path: start with one"));
    }
    if test.is_some_and(|test| test.trim().is_empty()) {
        return Err(format!(
            "{target:?} names no test after {BEFORE_A_TESTS_NAME}: add its name, or leave {BEFORE_A_TESTS_NAME} out"
        ));
    }
    Ok(Asked { path, test })
}

fn starts_with_a_dash(path: &str) -> String {
    format!("{path:?} starts with a dash, so the test runner would read it as an option")
}

pub struct Checkout {
    top: PathBuf,
}

impl Checkout {
    pub fn at(root: &Path) -> Result<Checkout, String> {
        let top = root
            .canonicalize()
            .map_err(|error| format!("cannot find the checkout {}: {error}", root.display()))?;
        Ok(Checkout { top })
    }

    pub fn within(&self, path: &str) -> Result<Option<String>, String> {
        let Ok(real) = self.top.join(path).canonicalize() else {
            return Ok(None);
        };
        let inside = real.strip_prefix(&self.top).map_err(|_| {
            format!("{path:?} leads out of the checkout: name a path that stays in it")
        })?;
        let inside = inside
            .to_str()
            .filter(|inside| !inside.contains(char::is_control))
            .ok_or_else(|| {
                format!("{path:?} leads to a name with characters no target can hold")
            })?;
        if inside.starts_with('-') {
            return Err(starts_with_a_dash(inside));
        }
        Ok(Some(inside.to_owned()))
    }

    pub fn is_file(&self, inside: &str) -> bool {
        self.top.join(inside).is_file()
    }

    pub fn folder(&self, inside: &str) -> PathBuf {
        self.top.join(inside)
    }

    pub fn test_file(
        &self,
        path: &str,
        is_a_test_file: fn(&Path) -> bool,
    ) -> Result<String, String> {
        let why = match self.within(path)? {
            Some(file) if self.is_file(&file) => {
                if is_a_test_file(Path::new(&file)) {
                    return Ok(file);
                }
                "is not named as a test file is"
            }
            Some(_) => "is no file",
            None => "does not exist, seen from the top of the checkout",
        };
        let files = self.files(is_a_test_file)?;
        Err(format!(
            "{path:?} {why}: {}",
            nearest(path, &files, "test files")
        ))
    }

    pub fn files(&self, is_wanted: fn(&Path) -> bool) -> Result<Vec<String>, String> {
        let listed = Command::new("git")
            .current_dir(&self.top)
            .args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .output()
            .map_err(|error| format!("cannot run git ls-files: {error}"))?;
        if !listed.status.success() {
            return Err(format!(
                "git ls-files cannot list the test files: {}",
                String::from_utf8_lossy(&listed.stderr).trim()
            ));
        }
        Ok(listed
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|file| std::str::from_utf8(file).ok())
            .filter(|file| is_wanted(Path::new(file)) && self.is_file(file))
            .map(String::from)
            .collect())
    }
}

pub fn nearest(asked: &str, offered: &[String], what: &str) -> String {
    if offered.is_empty() {
        return format!("there are no {what} to name");
    }
    let asked = asked.trim_start_matches("./");
    let last = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    let mut ranked: Vec<&String> = offered.iter().collect();
    ranked.sort_by_cached_key(|one| {
        (
            !Path::new(one).ends_with(asked),
            strsim::levenshtein(&last(one), &last(asked)),
            strsim::levenshtein(one, asked),
            (*one).clone(),
        )
    });
    ranked.truncate(MOST_NEAREST);
    let named: Vec<&str> = ranked.into_iter().map(String::as_str).collect();
    format!("the nearest {what} are {}", named.join(", "))
}

pub fn as_a_pattern(literal: &str) -> String {
    literal
        .chars()
        .flat_map(|one| {
            let escape = r"\^$.*+?()[]{}|".contains(one).then_some('\\');
            escape.into_iter().chain([one])
        })
        .collect()
}
