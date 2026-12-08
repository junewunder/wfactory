use std::path::{Path, PathBuf};
use std::process::Command;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub struct Function {
    pub name: &'static str,
    pub description: &'static str,
    pub signature: &'static str,
    pub probe: &'static str,
    pub tests: &'static str,
}

pub const FUNCTIONS: [Function; 5] = [
    Function {
        name: "slugify",
        description: "Lowercase the text, join each run of letters and digits with a single dash, and drop everything else.",
        signature: "text",
        probe: "\"probe\"",
        tests: r#"    def test_words_join_with_dashes(self):
        self.assertEqual(slugify("Hello, World!"), "hello-world")

    def test_spaces_and_dashes_at_the_ends_go(self):
        self.assertEqual(slugify("  -a  b- "), "a-b")

    def test_nothing_left_is_empty(self):
        self.assertEqual(slugify("!!"), "")
"#,
    },
    Function {
        name: "clamp",
        description: "Return value limited to the range from low to high, both included.",
        signature: "value, low, high",
        probe: "0, 0, 1",
        tests: r#"    def test_inside_stays(self):
        self.assertEqual(clamp(5, 1, 9), 5)

    def test_outside_moves_to_the_nearest_end(self):
        self.assertEqual(clamp(-3, 1, 9), 1)
        self.assertEqual(clamp(30, 1, 9), 9)
"#,
    },
    Function {
        name: "chunks",
        description: "Split a list into lists of size items, the last one shorter if needed; a size below 1 raises ValueError.",
        signature: "items, size",
        probe: "[], 1",
        tests: r#"    def test_the_last_chunk_is_shorter(self):
        self.assertEqual(chunks([1, 2, 3, 4, 5], 2), [[1, 2], [3, 4], [5]])

    def test_an_empty_list_has_no_chunks(self):
        self.assertEqual(chunks([], 3), [])

    def test_a_size_below_one_is_refused(self):
        with self.assertRaises(ValueError):
            chunks([1], 0)
"#,
    },
    Function {
        name: "is_palindrome",
        description: "Say whether the text reads the same backwards, counting only letters and digits and ignoring case.",
        signature: "text",
        probe: "\"\"",
        tests: r#"    def test_case_and_punctuation_do_not_count(self):
        self.assertTrue(is_palindrome("A man, a plan, a canal: Panama"))

    def test_a_plain_word(self):
        self.assertFalse(is_palindrome("palindrome"))
"#,
    },
    Function {
        name: "roman",
        description: "Write a whole number from 1 to 3999 in Roman numerals, using subtractive pairs such as IV and CM.",
        signature: "number",
        probe: "1",
        tests: r#"    def test_small_numbers(self):
        self.assertEqual(roman(4), "IV")
        self.assertEqual(roman(9), "IX")

    def test_a_large_number(self):
        self.assertEqual(roman(1994), "MCMXCIV")
"#,
    },
];

impl Function {
    pub fn stub(&self) -> String {
        format!(
            "def {}({}):\n    raise NotImplementedError(\"{}\")\n",
            self.name, self.signature, self.name
        )
    }

    pub fn test_file(&self) -> String {
        let class: String = self
            .name
            .split('_')
            .map(|word| {
                let mut letters = word.chars();
                letters.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(letters).collect()
                })
            })
            .collect();
        format!(
            r#"import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src"))

from toy.{name} import {name}

NAMED_ON_ITS_OWN = __name__ == "__main__" or __name__ in sys.argv[1:]


def written():
    try:
        {name}({probe})
    except NotImplementedError:
        return False
    except Exception:
        return True
    return True


@unittest.skipUnless(NAMED_ON_ITS_OWN or written(), "{name} is not written yet")
class Test{class}(unittest.TestCase):
{tests}

if __name__ == "__main__":
    unittest.main()
"#,
            name = self.name,
            probe = self.probe,
            tests = self.tests,
        )
    }
}

pub const NOT_WRITTEN: &str = "raise NotImplementedError";

pub fn inputs_for(name: &str, work_tree: &Path) -> Result<String, Error> {
    let test_file = format!("tests/test_{name}.py");
    let tests = std::fs::read_to_string(work_tree.join(&test_file))
        .map_err(|error| format!("{test_file}: {error}"))?;
    let mut others = Vec::new();
    for entry in std::fs::read_dir(work_tree.join("src").join("toy"))? {
        let path = entry?.path();
        let Some(other) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if path.extension().is_none_or(|extension| extension != "py")
            || other == name
            || other.starts_with('_')
        {
            continue;
        }
        let code = std::fs::read_to_string(&path)?;
        others.push(if code.contains(NOT_WRITTEN) {
            format!("- `{other}`: not written yet")
        } else {
            format!("- `{other}`, written:\n\n```python\n{}```", code)
        });
    }
    others.sort();
    let others = if others.is_empty() {
        String::from("None.")
    } else {
        others.join("\n")
    };
    Ok(format!(
        "# Inputs for `{name}`\n\n## Its tests, {test_file}\n\n```python\n{tests}```\n\nRun them with `python3 -m unittest -q tests.test_{name}`.\n\n## The other functions in src/toy/\n\n{others}\n"
    ))
}

pub struct Seeded {
    pub origin: PathBuf,
    pub repo: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<(), Error> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=toy-seed",
            "-c",
            "user.email=toy-seed@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

pub fn seed(dir: &Path, names: &[&str]) -> Result<Seeded, Error> {
    let chosen: Vec<&Function> = FUNCTIONS
        .iter()
        .filter(|function| names.contains(&function.name))
        .collect();
    if chosen.len() != names.len() {
        let known: Vec<&str> = FUNCTIONS.iter().map(|function| function.name).collect();
        return Err(format!("{names:?} are not all among {known:?}").into());
    }
    std::fs::create_dir_all(dir)?;
    let origin = dir.join("origin.git");
    let repo = dir.join("repo");
    git(dir, &["init", "-q", "--bare", "-b", "main", "origin.git"])?;
    git(dir, &["clone", "-q", "origin.git", "repo"])?;
    std::fs::create_dir_all(repo.join("src").join("toy"))?;
    std::fs::create_dir_all(repo.join("tests"))?;
    std::fs::write(repo.join(".gitignore"), ".wf/\n__pycache__/\n")?;
    std::fs::write(repo.join("src").join("toy").join("__init__.py"), "")?;
    for function in &chosen {
        std::fs::write(
            repo.join("src")
                .join("toy")
                .join(format!("{}.py", function.name)),
            function.stub(),
        )?;
        std::fs::write(
            repo.join("tests")
                .join(format!("test_{}.py", function.name)),
            function.test_file(),
        )?;
    }
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-q", "-m", "seed the toy functions"])?;
    git(&repo, &["push", "-q", "origin", "main"])?;
    let state_dir = repo.join(".wf");
    for function in &chosen {
        wf::add_task(&state_dir, function.name, function.description, "task")?;
    }
    Ok(Seeded { origin, repo })
}
