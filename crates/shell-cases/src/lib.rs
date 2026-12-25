pub const RUN: &str = "gh issue view 7";
pub const FILE: &str = ".wf/jobs/3.out";

#[derive(Debug, Clone, Copy)]
pub struct ShellCase {
    pub command: &'static str,
    pub runs: &'static [&'static str],
    pub reads: &'static [&'static str],
    pub searches: &'static [&'static str],
    pub sets: &'static [(&'static str, Held)],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Items(&'static [&'static str]),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub command: String,
    pub runs_it: bool,
    pub reads_it: bool,
    pub searches_it: bool,
}

impl Asked {
    pub fn opens_it(&self) -> bool {
        self.runs_it || self.reads_it || self.searches_it
    }
}

impl ShellCase {
    pub fn asked_of(&self, run: &str, file: &str) -> Asked {
        Asked {
            command: self.command.replace(RUN, run).replace(FILE, file),
            runs_it: self.runs.contains(&RUN),
            reads_it: self.reads.contains(&FILE),
            searches_it: self.searches.contains(&FILE),
        }
    }
}

const NOTHING: ShellCase = ShellCase {
    command: "",
    runs: &[],
    reads: &[],
    searches: &[],
    sets: &[],
};

const HOLDS_THE_FILE: Held = Held::Items(&[FILE]);
const HOLDS_THE_RUN: Held = Held::Items(&[RUN]);
const HOLDS_THE_RUN_AS_WORDS: Held = Held::Items(&["gh", "issue", "view", "7"]);

pub const SHELL_CASES: &[ShellCase] = &[
    ShellCase {
        command: "f=.wf/jobs/3.out; for i in 1 2; do tail $f; done",
        runs: &["for i in 1 2", "tail .wf/jobs/3.out", "done"],
        reads: &[FILE],
        sets: &[("f", HOLDS_THE_FILE), ("i", Held::Unknown)],
        ..NOTHING
    },
    ShellCase {
        command: "run='gh issue view 7'; for i in 1 2; do $run; done",
        runs: &["for i in 1 2", RUN, "done"],
        sets: &[("run", HOLDS_THE_RUN)],
        ..NOTHING
    },
    ShellCase {
        command: "d=.wf/jobs/3.out; f=$d; tail \"${f}\"",
        runs: &["tail .wf/jobs/3.out"],
        reads: &[FILE],
        sets: &[("f", HOLDS_THE_FILE)],
        ..NOTHING
    },
    ShellCase {
        command: "export f=.wf/jobs/3.out; tail < $f",
        runs: &["tail"],
        reads: &[FILE],
        sets: &[("f", HOLDS_THE_FILE)],
        ..NOTHING
    },
    ShellCase {
        command: "f=.wf/jobs/3.out; f=other; cat $f",
        runs: &["cat other"],
        reads: &["other"],
        sets: &[("f", Held::Items(&["other"]))],
        ..NOTHING
    },
    ShellCase {
        command: "f=.wf/jobs/3.out; read -r f; cat $f",
        runs: &["read -r f", "cat $f"],
        reads: &["$f"],
        sets: &[("f", Held::Unknown)],
        ..NOTHING
    },
    ShellCase {
        command: "f=.wf/jobs/3.out; for f in a b; do cat $f; done",
        runs: &["for f in a b", "cat $f", "done"],
        reads: &["$f"],
        sets: &[("f", Held::Unknown)],
        ..NOTHING
    },
    ShellCase {
        command: "f=.wf/jobs/3.out; (f=other; cat $f); tail $f",
        runs: &["cat other", "tail .wf/jobs/3.out"],
        reads: &["other", FILE],
        sets: &[("f", HOLDS_THE_FILE)],
        ..NOTHING
    },
    ShellCase {
        command: "f=.wf/jobs/3.out true; cat $f",
        runs: &["true", "cat $f"],
        reads: &["$f"],
        sets: &[("f", Held::Unknown)],
        ..NOTHING
    },
    ShellCase {
        command: "f=.wf/jobs/3.out bash -c 'tail $f'",
        runs: &["bash -c tail $f", "tail .wf/jobs/3.out"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "if true; then f=.wf/jobs/3.out; fi; tail $f",
        runs: &["true", "fi", "tail .wf/jobs/3.out"],
        reads: &[FILE],
        sets: &[("f", HOLDS_THE_FILE)],
        ..NOTHING
    },
    ShellCase {
        command: "if true; then run='gh issue view 7'; fi; $run",
        runs: &["true", "fi", RUN],
        sets: &[("run", HOLDS_THE_RUN)],
        ..NOTHING
    },
    ShellCase {
        command: "if true; then A=1 gh issue view 7; fi",
        runs: &["true", RUN, "fi"],
        sets: &[("A", Held::Unknown)],
        ..NOTHING
    },
    ShellCase {
        command: "while ! timeout 60 gh issue view 7; do echo no; done",
        runs: &[RUN, "echo no", "done"],
        ..NOTHING
    },
    ShellCase {
        command: "files=(.wf/jobs/3.out); tail \"${files[@]}\"",
        runs: &["tail .wf/jobs/3.out"],
        reads: &[FILE],
        sets: &[("files", HOLDS_THE_FILE)],
        ..NOTHING
    },
    ShellCase {
        command: "files=(other .wf/jobs/3.out); tail ${files[1]}",
        runs: &["tail .wf/jobs/3.out"],
        reads: &[FILE],
        sets: &[("files", Held::Items(&["other", FILE]))],
        ..NOTHING
    },
    ShellCase {
        command: "run=(gh issue view 7); \"${run[@]}\"",
        runs: &[RUN],
        sets: &[("run", HOLDS_THE_RUN_AS_WORDS)],
        ..NOTHING
    },
    ShellCase {
        command: "run=(); run+=(gh issue view 7); \"${run[@]}\"",
        runs: &[RUN],
        sets: &[("run", HOLDS_THE_RUN_AS_WORDS)],
        ..NOTHING
    },
    ShellCase {
        command: "names=(gh issue view 7); echo done",
        runs: &["echo done"],
        sets: &[("names", HOLDS_THE_RUN_AS_WORDS)],
        ..NOTHING
    },
    ShellCase {
        command: "names=(tail .wf/jobs/3.out); echo done",
        runs: &["echo done"],
        sets: &[("names", Held::Items(&["tail", FILE]))],
        ..NOTHING
    },
    ShellCase {
        command: "case $1 in gh) echo a;; sleep|tail) gh issue view 7;; esac",
        runs: &["case $1 in gh", "echo a", RUN, "esac"],
        ..NOTHING
    },
    ShellCase {
        command: "echo \"$(case $1 in a) gh issue view 7;; esac)\"",
        runs: &[
            "echo $(case $1 in a) gh issue view 7;; esac)",
            "case $1 in a",
            RUN,
            "esac",
        ],
        ..NOTHING
    },
    ShellCase {
        command: "echo \"$(case $1 in a) tail .wf/jobs/3.out;; esac)\"",
        runs: &[
            "echo $(case $1 in a) tail .wf/jobs/3.out;; esac)",
            "case $1 in a",
            "tail .wf/jobs/3.out",
            "esac",
        ],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "echo \"$(case $1 in (a) tail .wf/jobs/3.out;; esac)\"",
        runs: &[
            "echo $(case $1 in (a) tail .wf/jobs/3.out;; esac)",
            "case $1 in",
            "tail .wf/jobs/3.out",
            "esac",
        ],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "grep -n x .wf/jobs/3.out",
        runs: &["grep -n x .wf/jobs/3.out"],
        searches: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "git grep -n x .wf/jobs/3.out",
        runs: &["git grep -n x .wf/jobs/3.out"],
        searches: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "git grep -n .wf/jobs/3.out crates",
        runs: &["git grep -n .wf/jobs/3.out crates"],
        searches: &["crates"],
        ..NOTHING
    },
    ShellCase {
        command: "git -C sub grep -e .wf/jobs/3.out -- crates",
        runs: &["git -C sub grep -e .wf/jobs/3.out -- crates"],
        searches: &["sub", "crates"],
        ..NOTHING
    },
    ShellCase {
        command: "args=(-n .wf/jobs/3.out crates); grep \"${args[@]}\"",
        runs: &["grep -n .wf/jobs/3.out crates"],
        searches: &["crates"],
        sets: &[("args", Held::Items(&["-n", FILE, "crates"]))],
        ..NOTHING
    },
    ShellCase {
        command: "pat=--no-verify; grep -rn -- \"$pat\" .wf/jobs/3.out",
        runs: &["grep -rn -- --no-verify .wf/jobs/3.out"],
        searches: &[FILE],
        sets: &[("pat", Held::Items(&["--no-verify"]))],
        ..NOTHING
    },
    ShellCase {
        command: "pat=--no-verify; grep -rn -- $pat .wf/jobs/3.out",
        runs: &["grep -rn -- --no-verify .wf/jobs/3.out"],
        searches: &[FILE],
        sets: &[("pat", Held::Items(&["--no-verify"]))],
        ..NOTHING
    },
    ShellCase {
        command: "args=(-rn -- --no-verify .wf/jobs/3.out); grep \"${args[@]}\"",
        runs: &["grep -rn -- --no-verify .wf/jobs/3.out"],
        searches: &[FILE],
        sets: &[("args", Held::Items(&["-rn", "--", "--no-verify", FILE]))],
        ..NOTHING
    },
    ShellCase {
        command: "git grep -n -- --no-verify .wf/jobs/3.out",
        runs: &["git grep -n -- --no-verify .wf/jobs/3.out"],
        searches: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "f+=.wf/jobs/3.out; cat $f",
        runs: &["cat $f"],
        reads: &["$f"],
        sets: &[("f", Held::Unknown)],
        ..NOTHING
    },
    ShellCase {
        command: "!(gh issue view 7)",
        runs: &[RUN],
        ..NOTHING
    },
    ShellCase {
        command: "!(tail .wf/jobs/3.out)",
        runs: &["tail .wf/jobs/3.out"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "if !(gh issue view 7); then echo no; fi",
        runs: &[RUN, "echo no", "fi"],
        ..NOTHING
    },
    ShellCase {
        command: "if(gh issue view 7) then echo a; fi",
        runs: &[RUN, "echo a", "fi"],
        ..NOTHING
    },
    ShellCase {
        command: "while(tail .wf/jobs/3.out) do echo a; done",
        runs: &["tail .wf/jobs/3.out", "echo a", "done"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "((gh issue view 7) || true)",
        runs: &[RUN, "true"],
        ..NOTHING
    },
    ShellCase {
        command: "((tail .wf/jobs/3.out); (true))",
        runs: &["tail .wf/jobs/3.out", "true"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "cat <((gh issue view 7))",
        runs: &["cat", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "echo $((gh issue view 7) || (true))",
        runs: &["echo $((gh issue view 7) || (true))", RUN, "true"],
        ..NOTHING
    },
    ShellCase {
        command: "echo [[ ; gh issue view 7",
        runs: &["echo [[", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "case a in(a) gh issue view 7;; esac",
        runs: &["case a in", RUN, "esac"],
        ..NOTHING
    },
    ShellCase {
        command: "((gh issue view 7))",
        runs: &[],
        ..NOTHING
    },
    ShellCase {
        command: "((n = 1 + 2)) && tail .wf/jobs/3.out",
        runs: &["tail .wf/jobs/3.out"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "[[ -n a && gh issue view 7 ]]; echo a",
        runs: &["[[ -n a", "echo a"],
        ..NOTHING
    },
];
