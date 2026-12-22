use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Fixture {
    pub dir: tempfile::TempDir,
}

impl Fixture {
    pub fn new(base: &[(&str, &str)], candidate: &[(&str, &str)]) -> Fixture {
        let fixture = Fixture {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(fixture.root()).unwrap();
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.commits("base", base);
        fixture.git(&["tag", "base"]);
        fixture.commits("candidate", candidate);
        fixture
    }

    pub fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    pub fn commits(&self, message: &str, files: &[(&str, &str)]) {
        self.git(&["rm", "-rq", "--ignore-unmatch", "."]);
        for (path, content) in files {
            self.writes(path, content);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    pub fn writes(&self, path: &str, content: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn everything(&self) -> BTreeMap<PathBuf, String> {
        let mut found = BTreeMap::new();
        let mut directories = vec![self.root()];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let shown = path.strip_prefix(self.root()).unwrap().to_path_buf();
                if shown == Path::new(".git") {
                    continue;
                }
                if path.is_dir() {
                    found.insert(shown, String::from("directory"));
                    directories.push(path);
                } else {
                    found.insert(shown, std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        found
    }

    pub fn state(&self) -> (BTreeMap<PathBuf, String>, String, String, String) {
        (
            self.everything(),
            self.git(&["ls-files", "-s", "-v"]),
            self.git(&["rev-parse", "HEAD"]),
            self.git(&["status", "--porcelain", "--untracked-files=all"]),
        )
    }
}
