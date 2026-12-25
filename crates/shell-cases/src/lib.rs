pub const RUN: &str = "gh issue view 7";
pub const FILE: &str = ".wf/jobs/3.out";

#[derive(Debug, Clone, Copy)]
pub struct ShellCase {
    pub command: &'static str,
    pub runs: &'static [&'static str],
    pub reads: &'static [&'static str],
    pub searches: &'static [&'static str],
    pub sets: &'static [(&'static str, Held)],
    pub places: &'static [RunsAt],
    pub unread: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunsAt {
    pub run: &'static str,
    pub place: At,
    pub folder: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    ThisMachine,
    OtherMachine(&'static str),
    Container(&'static str),
}

const fn here(run: &'static str, folder: &'static str) -> RunsAt {
    RunsAt {
        run,
        place: At::ThisMachine,
        folder: Some(folder),
    }
}

const fn on_host(run: &'static str, folder: &'static str) -> RunsAt {
    RunsAt {
        run,
        place: At::OtherMachine("host"),
        folder: Some(folder),
    }
}

const fn in_box(run: &'static str, folder: &'static str) -> RunsAt {
    RunsAt {
        run,
        place: At::Container("box"),
        folder: Some(folder),
    }
}

const fn in_a_folder_not_known(at: RunsAt) -> RunsAt {
    RunsAt { folder: None, ..at }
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
    places: &[],
    unread: &[],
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
        command: "((n = 1 << 2))\ngh issue view 7",
        runs: &[RUN],
        ..NOTHING
    },
    ShellCase {
        command: "((n = 1<<2, m <<= 1))\ntail .wf/jobs/3.out",
        runs: &["tail .wf/jobs/3.out"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "((\n  n = (1 + 1) << 2,\n  m = 3\n))\ngh issue view 7",
        runs: &[RUN],
        ..NOTHING
    },
    ShellCase {
        command: "for ((i = 1; i < 1 << 4; i++)); do\n  gh issue view 7\ndone",
        runs: &["for", RUN, "done"],
        ..NOTHING
    },
    ShellCase {
        command: "n=$((\n  1 << 2\n))\ngh issue view 7",
        runs: &[RUN],
        sets: &[("n", Held::Items(&["$((\n  1 << 2\n))"]))],
        ..NOTHING
    },
    ShellCase {
        command: "echo \"$(((n = 1 << 2))\ngh issue view 7)\"",
        runs: &["echo $(((n = 1 << 2))\ngh issue view 7)", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "( (cat <<EOF\ngit status\nEOF\n) || gh issue view 7)",
        runs: &["cat", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "((n = 1 << $(cat <<EOF\n2\nEOF\n)))\ngh issue view 7",
        runs: &["cat", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "[[ -n a && gh issue view 7 ]]; echo a",
        runs: &["[[ -n a", "echo a"],
        ..NOTHING
    },
    ShellCase {
        command: "flock -w 5 /tmp/l nice -n 5 gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "flock -nE 3 /tmp/l gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "sudo -nu someone -- gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "sudo A=1 gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "setsid -w ionice -c 3 -n7 stdbuf -oL -e 0 gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "systemd-run --user --scope -p MemoryMax=1G gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "systemd-run --user --working-directory /tmp ls -a",
        runs: &["ls -a"],
        places: &[in_a_folder_not_known(here("ls -a", ""))],
        ..NOTHING
    },
    ShellCase {
        command: "sudo -D /tmp ls -a",
        runs: &["ls -a"],
        places: &[in_a_folder_not_known(here("ls -a", ""))],
        ..NOTHING
    },
    ShellCase {
        command: "cd a; ls | xargs -n 1 -P4 tail -n 5",
        runs: &["cd a", "ls", "tail -n 5 {}"],
        reads: &["{}"],
        places: &[here("cd a", ""), here("ls", "a"), here("tail -n 5 {}", "a")],
        ..NOTHING
    },
    ShellCase {
        command: "xargs -I% gh issue view 7",
        runs: &[RUN],
        places: &[here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "xargs -0",
        runs: &["xargs -0"],
        ..NOTHING
    },
    ShellCase {
        command: "flock 9",
        runs: &["flock 9"],
        ..NOTHING
    },
    ShellCase {
        command: "ionice -c 3 -p 12",
        runs: &["ionice -c 3 -p 12"],
        ..NOTHING
    },
    ShellCase {
        command: "flock /tmp/l -c 'cd a && tail .wf/jobs/3.out'; ls",
        runs: &[
            "flock /tmp/l -c cd a && tail .wf/jobs/3.out",
            "cd a",
            "tail .wf/jobs/3.out",
            "ls",
        ],
        reads: &[FILE],
        places: &[
            here("flock /tmp/l -c cd a && tail .wf/jobs/3.out", ""),
            here("cd a", ""),
            here("tail .wf/jobs/3.out", "a"),
            here("ls", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "sudo bash -c 'gh issue view 7'",
        runs: &["bash -c gh issue view 7", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "watch -n 5 'ls; gh issue view 7'",
        runs: &["watch -n 5 ls; gh issue view 7", "ls", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "watch -x tail .wf/jobs/3.out",
        runs: &["watch -x tail .wf/jobs/3.out", "tail .wf/jobs/3.out"],
        reads: &[FILE],
        ..NOTHING
    },
    ShellCase {
        command: "find . -name x -exec rm {} +",
        runs: &["find . -name x -exec rm {} +", "rm {}"],
        places: &[here("find . -name x -exec rm {} +", ""), here("rm {}", "")],
        ..NOTHING
    },
    ShellCase {
        command: "find a -exec grep -q 'b c' {} \\; -execdir tail .wf/jobs/3.out ';'",
        runs: &[
            "find a -exec grep -q b c {} ; -execdir tail .wf/jobs/3.out ;",
            "grep -q b c {}",
            "tail .wf/jobs/3.out",
        ],
        reads: &[FILE],
        searches: &["{}"],
        ..NOTHING
    },
    ShellCase {
        command: "eval 'gh issue view 7'; ls",
        runs: &["eval gh issue view 7", RUN, "ls"],
        places: &[
            here("eval gh issue view 7", ""),
            here(RUN, ""),
            here("ls", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "eval 'cd a'; ls",
        runs: &["eval cd a", "cd a", "ls"],
        places: &[
            here("eval cd a", ""),
            here("cd a", ""),
            in_a_folder_not_known(here("ls", "")),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "eval \"$x\"",
        runs: &["eval $x", "$x"],
        unread: &["$x"],
        ..NOTHING
    },
    ShellCase {
        command: "(cd a; ls); ls",
        runs: &["cd a", "ls", "ls"],
        places: &[here("cd a", ""), here("ls", "a"), here("ls", "")],
        ..NOTHING
    },
    ShellCase {
        command: "git log --grep 'sudo rm'",
        runs: &["git log --grep sudo rm"],
        places: &[here("git log --grep sudo rm", "")],
        ..NOTHING
    },
    ShellCase {
        command: "ssh -p 22 host 'cd a && git reset --hard'",
        runs: &["ssh -p 22 host cd a && git reset --hard"],
        places: &[
            here("ssh -p 22 host cd a && git reset --hard", ""),
            on_host("cd a", ""),
            on_host("git reset --hard", "a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh -tp22 -o A=b host -v git reset --hard",
        runs: &["ssh -tp22 -o A=b host -v git reset --hard"],
        places: &[
            here("ssh -tp22 -o A=b host -v git reset --hard", ""),
            on_host("git reset --hard", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host 'cd ~/a; sudo git reset --hard; cd; ls'",
        runs: &["ssh host cd ~/a; sudo git reset --hard; cd; ls"],
        places: &[
            here("ssh host cd ~/a; sudo git reset --hard; cd; ls", ""),
            on_host("cd ~/a", ""),
            on_host("git reset --hard", "a"),
            on_host("cd", "a"),
            on_host("ls", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host \"cd $D && git reset --hard\"",
        runs: &["ssh host cd $D && git reset --hard"],
        places: &[
            here("ssh host cd $D && git reset --hard", ""),
            on_host("cd $D", ""),
            in_a_folder_not_known(on_host("git reset --hard", "")),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host <<'EOF'\ncd a\ngit reset --hard\nEOF",
        runs: &["ssh host"],
        places: &[
            here("ssh host", ""),
            on_host("cd a", ""),
            on_host("git reset --hard", "a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host bash -s <<'EOF'\ngit reset --hard\nEOF",
        runs: &["ssh host bash -s"],
        places: &[
            here("ssh host bash -s", ""),
            on_host("bash -s", ""),
            on_host("git reset --hard", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "bash <<< 'gh issue view 7'",
        runs: &["bash", RUN],
        places: &[here("bash", ""), here(RUN, "")],
        ..NOTHING
    },
    ShellCase {
        command: "run='gh issue view 7'; bash <<< \"$run\"",
        runs: &["bash", RUN],
        sets: &[("run", HOLDS_THE_RUN)],
        ..NOTHING
    },
    ShellCase {
        command: "bash <<< \"$x\"",
        runs: &["bash", "$x"],
        unread: &["$x"],
        ..NOTHING
    },
    ShellCase {
        command: "cat <<< \"$(gh issue view 7)\"",
        runs: &["cat", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "bash -euo pipefail <<'EOF'\ngh issue view 7\nEOF",
        runs: &["bash -euo pipefail", RUN],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host <<< 'git reset --hard'",
        runs: &["ssh host"],
        places: &[here("ssh host", ""), on_host("git reset --hard", "")],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host 'cd a && bash -s' <<'EOF'\ngit reset --hard\nEOF",
        runs: &["ssh host cd a && bash -s"],
        places: &[
            here("ssh host cd a && bash -s", ""),
            on_host("cd a", ""),
            on_host("bash -s", "a"),
            on_host("git reset --hard", "a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host 'cd a && sudo bash -s' <<< 'git reset --hard'",
        runs: &["ssh host cd a && sudo bash -s"],
        places: &[
            here("ssh host cd a && sudo bash -s", ""),
            on_host("cd a", ""),
            on_host("bash -s", "a"),
            on_host("git reset --hard", "a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host 'python3 a.py; bash -s' <<'EOF'\ngit reset --hard\nEOF",
        runs: &["ssh host python3 a.py; bash -s"],
        places: &[
            here("ssh host python3 a.py; bash -s", ""),
            on_host("python3 a.py", ""),
            on_host("bash -s", ""),
        ],
        unread: &["git reset --hard"],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host 'cat > a' <<'EOF'\ngit reset --hard\nEOF",
        runs: &["ssh host cat > a"],
        places: &[here("ssh host cat > a", ""), on_host("cat", "")],
        ..NOTHING
    },
    ShellCase {
        command: "docker exec -i box sh -c 'cd a && sh' <<'EOF'\ngit reset --hard\nEOF",
        runs: &["docker exec -i box sh -c cd a && sh"],
        places: &[
            here("docker exec -i box sh -c cd a && sh", ""),
            in_box("sh -c cd a && sh", ""),
            in_box("cd a", ""),
            in_box("sh", "a"),
            in_box("git reset --hard", "a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "docker run -i box <<< 'git reset --hard'",
        runs: &["docker run -i box"],
        places: &[here("docker run -i box", "")],
        unread: &["git reset --hard"],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host \"ls $(pwd)\"",
        runs: &["ssh host ls $(pwd)", "pwd"],
        places: &[
            here("ssh host ls $(pwd)", ""),
            here("pwd", ""),
            on_host("ls $(pwd)", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "ssh host docker exec -it -w /a box git reset --hard",
        runs: &["ssh host docker exec -it -w /a box git reset --hard"],
        places: &[
            here("ssh host docker exec -it -w /a box git reset --hard", ""),
            on_host("docker exec -it -w /a box git reset --hard", ""),
            in_box("git reset --hard", "/a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "systemd-run -H host git reset --hard",
        runs: &["systemd-run -H host git reset --hard"],
        places: &[
            here("systemd-run -H host git reset --hard", ""),
            in_a_folder_not_known(on_host("git reset --hard", "")),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "docker run --rm -e A=1 --name b -v /a:/a box sh -c 'cd a; ls'",
        runs: &["docker run --rm -e A=1 --name b -v /a:/a box sh -c cd a; ls"],
        places: &[
            here(
                "docker run --rm -e A=1 --name b -v /a:/a box sh -c cd a; ls",
                "",
            ),
            in_box("sh -c cd a; ls", ""),
            in_box("cd a", ""),
            in_box("ls", "a"),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "docker compose -f a.yml exec -T box ls",
        runs: &["docker compose -f a.yml exec -T box ls"],
        places: &[
            here("docker compose -f a.yml exec -T box ls", ""),
            in_box("ls", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "podman run --entrypoint ls box -a",
        runs: &["podman run --entrypoint ls box -a"],
        places: &[
            here("podman run --entrypoint ls box -a", ""),
            in_box("ls -a", ""),
        ],
        ..NOTHING
    },
    ShellCase {
        command: "docker ps",
        runs: &["docker ps"],
        places: &[here("docker ps", "")],
        ..NOTHING
    },
];
