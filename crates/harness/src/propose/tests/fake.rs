use wf::Value;

use crate::propose::*;

const FAKE_GH: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]


def read(name):
    with open(os.path.join(here, name)) as file:
        return file.read()


def flag(name):
    return args[args.index(name) + 1]


with open(os.path.join(here, "calls"), "a") as calls:
    calls.write(json.dumps(args) + "\n")
issues = json.loads(read("issues"))
if args[:2] == ["api", "graphql"]:
    print(json.dumps({"data": {"viewer": {"login": "keeper"}, "repository": {"viewerPermission": "WRITE"}}}))
elif args[:2] == ["issue", "list"]:
    wanted = flag("--state").upper()
    print(json.dumps([i for i in issues if wanted in ("ALL", i["state"])]))
elif args[:2] == ["issue", "create"]:
    number = len(issues) + 1
    labels = [{"name": args[n + 1]} for n, arg in enumerate(args) if arg == "--label"]
    issues.append({
        "number": number,
        "title": flag("--title"),
        "body": flag("--body"),
        "state": "OPEN",
        "labels": labels,
        "createdAt": read("now"),
    })
    with open(os.path.join(here, "issues"), "w") as file:
        json.dump(issues, file)
    print(f"https://github.test/o/r/issues/{number}")
else:
    sys.exit(1)
"#;

pub struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    pub fn new() -> Fake {
        let fake = Fake {
            dir: tempfile::tempdir().unwrap(),
        };
        os::write_program(fake.at("gh"), FAKE_GH).unwrap();
        fake.holds(&json!([]));
        fake
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn holds(&self, issues: &Value) {
        std::fs::write(self.at("issues"), issues.to_string()).unwrap();
    }

    pub fn issues(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.at("issues")).unwrap()).unwrap()
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.at("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn creates(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| call[1] == "create")
            .count()
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn gh(&self, now: &str) -> Gh {
        std::fs::write(self.at("now"), now).unwrap();
        let mut gh = Gh {
            program: self.at("gh"),
            ..Gh::on(lane::VirtualClock::new(now.parse().unwrap()))
        };
        gh.backoff.file = Some(self.at("github.json"));
        gh
    }
}
