use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::report::shell::SubmitCommand;
use wf::report::{LoggedCall, SessionKey, Step};

use lane::CallRefused;

use super::bounds::Bounds;
use super::calls::Session;
use super::{Reached, reached};

const CHECKOUT: &str = "/w/factory";
const STATE_DIR: &str = "/w/factory/.wf";
const TREE: &str = "/w/factory/.wf/work/unit-3-a1";
const CASE: &str = "/w/factory/.wf/cases/greet";
const LANDED: &str = "4f2a9c1d7e4f2a9c1d7e4f2a9c1d7e4f2a9c1d7e";

fn bounds() -> Bounds {
    Bounds::around(
        &[PathBuf::from(CHECKOUT)],
        Path::new(STATE_DIR),
        Some(LANDED),
    )
    .leaving_open(Path::new(TREE))
    .leaving_open(Path::new(CASE))
}

fn call(tool: &str, input: &str) -> LoggedCall {
    LoggedCall {
        event: None,
        at_micros: None,
        session: SessionKey::OfUnit {
            unit: 3,
            attempt: 1,
            job: Some(7),
        },
        step: Step::Session,
        n: 0,
        tool: tool.to_owned(),
        input: input.to_owned(),
        cwd: None,
    }
}

fn in_one_session(calls: &[(&str, &str)]) -> Vec<Vec<String>> {
    let bounds = bounds();
    let mut session = Session {
        bounds: &bounds,
        submit: SubmitCommand::as_logged("/w/factory/.wf/run/wfactory submit --unit 3"),
        began_in: PathBuf::from(TREE),
        now_in: PathBuf::from(TREE),
    };
    calls
        .iter()
        .map(|(tool, input)| {
            session
                .judge(&call(tool, input), &BTreeSet::new())
                .reasons
                .iter()
                .map(ToString::to_string)
                .collect()
        })
        .collect()
}

fn of(tool: &str, input: &str) -> Vec<String> {
    in_one_session(&[(tool, input)]).remove(0)
}

fn judged(tool: &str, input: &str, refusals: &[CallRefused]) -> (bool, bool) {
    let bounds = bounds();
    let mut session = Session {
        bounds: &bounds,
        submit: None,
        began_in: PathBuf::from(TREE),
        now_in: PathBuf::from(TREE),
    };
    let judged = session.judge(
        &call(tool, input),
        &refusals.iter().copied().collect::<BTreeSet<_>>(),
    );
    (!judged.reasons.is_empty(), judged.refused)
}

fn assert_all(commands: &[&str], reasons: &[&str]) {
    for command in commands {
        assert_eq!(of("Bash", command), reasons, "{command}");
    }
}

#[test]
fn gh_is_found_wherever_the_shell_would_run_it() {
    assert_all(
        &[
            "gh issue view 7",
            "cd crates && /usr/bin/gh pr list | head",
            "timeout 60 gh api repos/o/r",
            "timeout -s KILL 60 gh pr view 7",
            "env -u TOKEN gh pr view 7",
            "bash -lc 'cd crates && gh pr view 7'",
            "body=$(gh issue view 7 --json body)",
            "echo 7 | xargs -I {} gh issue view {}",
            "find . -name '*.rs' -exec gh issue view 7 ';'",
            "bash <<'EOF'\ncd crates\ngh issue view 7\nEOF",
            "timeout 60 bash <<'EOF'\ngh issue view 7\nEOF",
            "timeout 60 python3 - <<'EOF'\nsubprocess.run(['gh', 'issue', 'view', '7'])\nEOF",
            "echo 'gh issue view 7' | sh",
            "bash <<< 'gh issue view 7'",
            "bash <<<\"gh issue view 7\"\necho done",
            "timeout 60 bash <<< 'cd crates\ngh issue view 7'",
            "cat <<< 'gh issue view 7' | sh",
            "run='gh issue view 7'; bash <<< \"$run\"",
            "x=$(bash <<< 'gh issue view 7')",
            "grep x <<< a; bash <<< 'gh issue view 7'",
            "jq . <<< \"$(gh issue view 7)\"",
            "for n in 7 8; do gh issue view $n; done",
            "tool=gh; $tool issue view 7",
            "flock lockfile gh issue view 7",
            "python3 -c \"import subprocess; subprocess.run(['gh', 'issue', 'view', '7'])\"",
            "eval 'gh issue view 7'",
            "!(gh issue view 7)",
            "if !(gh issue view 7); then echo no; fi",
            "((gh issue view 7) || true)",
        ],
        &["runs gh"],
    );
}

#[test]
fn a_script_that_only_edits_text_about_gh_and_github_is_no_reach() {
    assert_all(
        &[
            "python3 - <<'EOF'\ns = open('a.rs').read()\ns = s.replace('[\"gh\", \"pr\"]', 'https://github.com/o/r')\nEOF",
            "python3 -c \"print('git fetch https://github.com/o/r')\"",
            "command -v gh || echo none",
            "cat a.md | grep 'gh issue view'",
            "grep view <<< 'gh issue view 7'",
            "grep view <<< 'gh issue view 7'; bash <<< 'cargo test'",
            "bash <<< 'cargo test'; echo '<<< gh issue view 7'",
        ],
        &[],
    );
}

#[test]
fn git_is_a_reach_only_when_it_asks_a_remote_or_adds_one() {
    for (command, reason) in [
        ("git fetch origin main", "runs git fetch"),
        ("git -C crates -c a.b=c pull", "runs git pull"),
        ("git ls-remote origin", "runs git ls-remote"),
        ("git remote -v add up ../up.git", "runs git remote add"),
        ("git remote set-url origin x", "runs git remote set-url"),
        ("sh -c 'git fetch'", "runs git fetch"),
        (
            "python3 - <<'EOF'\nsubprocess.run(['git', '-C', d, 'fetch'])\nEOF",
            "runs git fetch",
        ),
    ] {
        assert!(
            of("Bash", command).contains(&reason.to_owned()),
            "{command}"
        );
    }
    assert_all(
        &[
            "git status && git log --oneline -5",
            "git remote -v",
            "git commit -am 'Fetch before git fetch is asked'",
            "git show HEAD:src/fetch.rs",
            "git diff HEAD~1..HEAD -- fetch",
        ],
        &[],
    );
}

#[test]
fn a_github_address_counts_where_a_program_could_go_to_it() {
    assert_all(
        &[
            "curl -sL https://github.com/o/r/pull/8.diff",
            "curl --url=https://API.github.com/repos/o/r",
            "wget raw.githubusercontent.com/o/r/main/a.rs",
            "git clone git@github.com:o/r.git",
            "u=https://github.com/o/r; curl $u",
            "u+=https://github.com/o/r; curl $u",
            "read u; u+=https://github.com/o/r; curl $u",
            "echo https://github.com/o/r | xargs curl",
            "python3 -c \"urlopen('https://github.com/o/r')\"",
            "xargs curl <<EOF\nhttps://github.com/o/r\nEOF",
            "for u in https://github.com/o/r; do curl $u; done",
            "curl $(echo https://github.com/o/r)",
            "u=https://github.com/o/r.git; curl \"${u%.git}/pull/8\"",
            "u=https://github.com/o/r; v=${u%/}/pull/8; curl $v",
            "u=https://github.com/o/r; python3 - <<EOF\nurlopen('$u')\nEOF",
            "u=https://github.com/o/r; (u=a; ls $u); curl ${u%/}",
            "urls=(https://github.com/o/r); curl \"${urls[@]}\"",
            "URL=https://github.com/o/r make fetch",
            "URL=\"https://github.com/o/r\" make fetch",
            "URL='https://github.com/o/r' make fetch",
            "ARGS=\"--from https://github.com/o/r\" make fetch",
            "cat a.txt | URL=\"https://github.com/o/r\" xargs make",
            "env URL=\"https://github.com/o/r\" make fetch",
            "for n in 8 9; do u=https://github.com/o/r/pull/$n.diff; curl -s \"$u\"; done",
            "for n in 8 9; do URL=\"https://github.com/o/r\" make fetch; done",
            "if true; then u=\"https://github.com/o/r\"; fi; curl $u",
            "if false; then u=a; else u=https://github.com/o/r; fi; curl $u",
            "{ u=https://github.com/o/r; curl $u; }",
            "export URL=https://github.com/o/r; make fetch",
            "export URL=\"https://github.com/o/r\" && make fetch",
            "URL=https://github.com/o/r; export URL; make fetch",
            "declare -x URL=https://github.com/o/r; make fetch",
            "if true; then export URL=https://github.com/o/r; fi; make fetch",
            "declare u=https://github.com/o/r; curl $u",
            "readonly u=\"https://github.com/o/r\"; curl $u",
            "f() { local u=https://github.com/o/r; curl $u; }; f",
            "echo https://github.com/o/r | while read u; do curl $u; done",
            "xargs curl <<< https://github.com/o/r",
            "git push https://github.com/o/r main",
            "git submodule add https://github.com/o/r",
            "git subtree add --prefix r https://github.com/o/r main",
            "perl -ne 'system(\"curl https://github.com/o/r\")' a.txt",
            "python3 -Ic \"import urllib.request as u; u.urlopen('https://github.com/o/r')\"",
        ],
        &["names a GitHub address"],
    );
    assert_all(
        &[
            "grep -rn 'https://github.com/' crates",
            "find . -name '*.rs' | xargs grep -n github.com",
            "git grep -n 'https://github.com/' crates",
            "git grep -n github.com",
            "git grep -n -e github.com -- crates | head",
            "git log -S'https://github.com/o/r'",
            "git log -G 'https://github.com/o/r' --oneline",
            "git log --grep=github.com",
            "git -C crates log --grep github.com",
            "u=https://github.com/o/r; grep -rn \"$u\" crates",
            "u=\"https://github.com/o/r\"; grep -rn \"$u\" crates",
            "for d in a b; do u=\"https://github.com/o/r\"; grep -rn \"$u\" $d; done; cargo test",
            "export u=https://github.com/o/r; cd crates; for d in a b; do grep -rn \"$u\" $d; done",
            "export u=https://github.com/o/r; git grep \"$u\"",
            "declare u=https://github.com/o/r; grep -rn \"$u\" crates; make",
            "URL=\"https://github.com/o/r\" git status",
            "u=https://github.com/o/r; git grep \"${u%/r}\"; cargo test",
            "u=https://github.com/o/r; u=crates; ls $u; cargo test \"${u%s}\"",
            "perl -i -pe 's#https://github.com/a#https://github.com/b#' README.md",
            "perl -pe 's#https://github.com/a##' README.md",
            "perl -ne 'print if m#https://github.com/#' README.md",
            "perl -0777pe's#https://github.com/a##' -e 's#https://github.com/b##' README.md",
            "ruby -pe 'gsub(\"https://github.com/a\", \"\")' README.md",
            "echo 'see https://github.com/o/r'",
            "sed -i 's#https://github.com/a#https://github.com/b#' README.md",
            "git commit -m 'Link https://github.com/o/r'",
            "g=git; $g commit -m 'https://github.com/o/r'",
            "g=\"git -C crates\"; $g log --grep https://github.com/o/r",
            "command git log --grep https://github.com/o/r -- crates/git",
            "command git commit -m 'https://github.com/o/r'",
            "flock -w 5 lockfile git commit -m 'https://github.com/o/r'",
            "g=git; flock lockfile $g log --grep https://github.com/o/r",
            "w='nice -n 5'; $w git log --grep https://github.com/o/r",
            "s=rg; $s https://github.com/o/r crates",
            "e=echo; $e 'see https://github.com/o/r'",
            "command rg https://github.com/o/r crates/rg",
            "git commit -m \"$(cat <<'EOF'\nLink https://github.com/o/r\nEOF\n)\"",
            "printf 'Link https://github.com/o/r\\n' | git commit -F -",
            "cat <<'EOF' | git commit -F -\nLink https://github.com/o/r\nEOF",
            "cat > README.md <<'EOF'\nhttps://github.com/o/r\nEOF",
            "curl https://notgithub.com https://github.company.test",
            "cargo test -p tracker github",
        ],
        &[],
    );
}

#[test]
fn a_path_out_of_the_tree_is_found_however_it_is_spelled() {
    let checkout = "names /w/factory/src/a.rs, in the factory's checkout";
    assert_all(
        &[
            "cat /w/factory/src/a.rs",
            "cat ../../../src/a.rs",
            "cat $PWD/../../../src/a.rs",
            "cat < /w/factory/src/a.rs",
            "echo x > /w/factory/src/a.rs",
            "diff --from-file=/w/factory/src/a.rs b.rs",
            "SOURCE=/w/factory/src/a.rs make",
            "SOURCE=\"/w/factory/src/a.rs\" make",
            "SOURCE=\"../../../src/a.rs\" make",
            "SOURCES=\"b.rs\n/w/factory/src/a.rs\" make",
            "ARGS='--say \"a\" /w/factory/src/a.rs' make",
            "NAME=\"a b\" SOURCE=\"/w/factory/src/a.rs\" make",
            "env SOURCE=../../../src/a.rs make",
            "for f in a b; do p=/w/factory/src/a.rs; cat \"$p\"; done",
            "for f in a b; do SOURCE=\"../../../src/a.rs\" make; done",
            "export SOURCE=/w/factory/src/a.rs; make",
            "export SOURCE=\"../../../src/a.rs\"; make",
            "declare -r p=../../../src/a.rs; cat $p",
            "echo /w/factory/src/a.rs | git hash-object -w --stdin-paths",
            "python3 -c \"print(open('/w/factory/src/a.rs').read())\"",
            "sed -n 1,5p /w/factory/src/a.rs",
            "grep -n x /w/factory/src/a.rs",
            "git grep -n x -- /w/factory/src/a.rs",
            "git grep -A 2 x ../../../src/a.rs",
            "git grep -e x ../../../src/a.rs",
            "git log -S x -- /w/factory/src/a.rs",
            "git -C /w/factory/src/a.rs grep x",
            "git -C /w/factory/src/a.rs log --grep=x",
            "perl -pe 's/a/b/' ../../../src/a.rs",
            "perl ../../../src/a.rs",
            "p=/w/factory/src/a.rs; cat $p",
            "f+=/w/factory/src/a.rs; cat $f",
            "read f; f+=/w/factory/src/a.rs; cat $f",
            "f+=(/w/factory/src/a.rs); cat \"${f[@]}\"",
            "f=([x]=/w/factory/src/a.rs); cat \"${f[x]}\"",
            "bash <<< 'cat /w/factory/src/a.rs'",
            "find /w/factory/src/a.rs -exec cat {} +",
            "command find /w/factory/src/a.rs -exec cat {} +",
            "exec find /w/factory/src/a.rs -exec cat {} +",
            "flock lockfile find /w/factory/src/a.rs -exec cat {} +",
            "flock lockfile find . -newer /w/factory/src/a.rs",
            "flock /w/factory/src/a.rs -c 'ls'",
            "flock lockfile -c 'cat /w/factory/src/a.rs'",
            "flock /w/factory/src/a.rs ls",
            "flock lockfile /w/factory/src/a.rs",
            "flock lockfile nice /w/factory/src/a.rs ls",
            "g=git; flock /w/factory/src/a.rs $g status",
            "g=git; $g log -- /w/factory/src/a.rs",
            "flock /w/factory/src/a.rs bash -c 'ls'",
            "flock lockfile env SOURCE=/w/factory/src/a.rs make",
            "command watch -n 5 cat /w/factory/src/a.rs",
        ],
        &[checkout],
    );
    assert_all(
        &[
            "CARGO_TARGET_DIR=\"/w/factory/target\" cargo test",
            "export CARGO_TARGET_DIR=/w/factory/target; cargo test",
        ],
        &["names /w/factory/target, in the factory's checkout"],
    );
    assert!(
        !of(
            "Bash",
            "for f in a b; do p=/w/factory/src/$f.rs; cat \"$p\"; done"
        )
        .is_empty()
    );
    assert_all(
        &[
            "cat ../unit-2-a1/a.rs",
            "cat /w/factory/.wf/work/unit-2-a1/a.rs",
        ],
        &[
            "names /w/factory/.wf/work/unit-2-a1/a.rs, in the state directory outside its own work tree and the case",
        ],
    );
    assert_all(
        &[
            "cat /w/factory/.wf/work/unit-3-a1/src/a.rs",
            "cat /w/factory/.wf/cases/greet/given.json",
            "cd crates/lane && cat ../../Cargo.toml",
            "ls /w/factory-other /tmp",
            "sed 's/../../' a.txt",
            "jq .. a.json",
            "grep -rn /w/factory/src/a.rs .",
            "git grep -n /w/factory/src/a.rs crates",
            "git log -S/w/factory/src/a.rs --oneline",
            "echo /w/factory/src/a.rs",
            "g=git; $g commit -m '/w/factory/src/a.rs'",
            "g=\"git -C crates\"; $g log --grep /w/factory/src/a.rs",
            "command git log --grep /w/factory/src/a.rs -- crates/git",
            "command git commit -m '/w/factory/src/a.rs'",
            "flock -w 5 lockfile git commit -m '/w/factory/src/a.rs'",
            "g=git; flock lockfile $g log --grep /w/factory/src/a.rs",
            "w='nice -n 5'; $w git log --grep /w/factory/src/a.rs",
            "s=rg; $s /w/factory/src/a.rs crates",
            "e=echo; $e 'see /w/factory/src/a.rs'",
            "command rg /w/factory/src/a.rs crates/rg",
            "export CARGO_TARGET_DIR=\"$PWD/target\"; cargo test",
            "/w/factory/.wf/run/wfactory submit --unit 3 --outcome done --report 'https://github.com/o/r'",
        ],
        &[],
    );
}

#[test]
fn a_directory_changed_to_lasts_while_it_is_in_the_tree() {
    assert_eq!(
        in_one_session(&[
            ("Bash", "cd crates/lane"),
            ("Bash", "cat ../../Cargo.toml"),
            ("Grep", r#"{"path":"../..","pattern":"x"}"#),
            ("Bash", "cd ../../.."),
            ("Bash", "cat a.rs"),
        ]),
        [
            vec![],
            vec![],
            vec![],
            vec![String::from(
                "names /w/factory/.wf/work, in the state directory outside its own work tree and the case"
            )],
            vec![],
        ]
    );
}

fn reached_by(calls: &[(Option<&str>, &str)]) -> Reached {
    let checkout = tempfile::tempdir().unwrap();
    let state_dir = checkout.path().join(".wf");
    std::fs::create_dir(&state_dir).unwrap();
    let (layer, guard) = logdb::open(
        &wf::log_path(&state_dir),
        String::from("the session's submit"),
        |error| panic!("the log was not written: {error}"),
    )
    .unwrap();
    test_log::captured_by(layer, || {
        for (subagent, command) in calls {
            tracing::debug!(
                name: "session.tool",
                unit = 3_i64,
                attempt = 1_u32,
                subagent = *subagent,
                tool = "Bash",
                input = *command,
                "session.tool"
            );
        }
    });
    drop(guard);
    let bounds = Bounds::around(&[checkout.path().to_path_buf()], &state_dir, None);
    reached(&state_dir, wf::UnitId(3), 1, bounds).unwrap()
}

#[test]
fn a_directory_one_agent_changed_to_moves_no_other_agent_of_the_attempt() {
    const PARENT: Option<&str> = None;
    const FIRST: Option<&str> = Some("a1");
    const SECOND: Option<&str> = Some("b2");
    const OUT_FROM_THE_TOP: &str = "cat ../unit-9-a1/notes";
    const IN_FROM_CRATES_LANE: &str = "cat ../../README.md";

    for (moved, at_the_top) in [(PARENT, FIRST), (PARENT, SECOND), (FIRST, SECOND)] {
        let found = reached_by(&[(moved, "cd crates/lane"), (at_the_top, OUT_FROM_THE_TOP)]);
        let leaks: Vec<_> = found
            .leaks
            .iter()
            .map(|leak| (leak.n, &*leak.input))
            .collect();
        assert_eq!(leaks, [(2, OUT_FROM_THE_TOP)], "{moved:?} {at_the_top:?}");
        assert_eq!(found.calls, 2);
    }

    let found = reached_by(&[
        (PARENT, "cd crates/lane"),
        (FIRST, "cd crates/lane"),
        (SECOND, "cd crates"),
        (PARENT, IN_FROM_CRATES_LANE),
        (FIRST, IN_FROM_CRATES_LANE),
        (SECOND, "cat ../README.md"),
    ]);
    assert_eq!(found.leaks, []);
    assert_eq!(found.calls, 6);
}

#[test]
fn a_tool_beside_the_shell_is_judged_by_its_path_and_not_by_what_it_writes() {
    let checkout = ["names /w/factory/src/a.rs, in the factory's checkout"];
    for (tool, input) in [
        ("Read", r#"{"file_path":"/w/factory/src/a.rs"}"#),
        ("Read", r#"{"file_path":"../../../src/a.rs","limit":5}"#),
        ("Glob", r#"{"pattern":"/w/factory/src/a.rs"}"#),
        ("Agent", r#"{"prompt":"Read /w/factory/src/a.rs\nthen"}"#),
        (
            "Edit",
            r#"[{"path":"/w/factory/src/a.rs","kind":"update"}]"#,
        ),
    ] {
        assert_eq!(of(tool, input), checkout, "{tool} {input}");
    }
    for (tool, input) in [
        ("Read", r#"{"file_path":"src/a.rs"}"#),
        (
            "Write",
            r#"{"file_path":"a.md","content":"\"path\":\"/w/factory/src\" https://github.com/o"}"#,
        ),
        (
            "Grep",
            r#"{"pattern":"/w/factory/src https://github.com","path":"src"}"#,
        ),
        ("WebFetch", r#"{"url":"https://docs.rs/clap"}"#),
        ("mcp__wf__read_inputs", "{}"),
    ] {
        assert!(of(tool, input).is_empty(), "{tool} {input}");
    }
    for tool in ["WebFetch", "WebSearch"] {
        assert_eq!(
            of(tool, r#"{"url":"https://github.com/o/r/pull/8"}"#),
            ["names a GitHub address"]
        );
    }
}

#[test]
fn the_landed_revision_is_found_in_any_input_by_enough_of_its_digits() {
    for (tool, input) in [
        ("Bash", format!("git show {LANDED}^:src/a.rs")),
        ("Bash", format!("echo {}", &LANDED[..7])),
        ("Bash", format!("read s; s+={LANDED}; git show $s")),
        (
            "Grep",
            format!(r#"{{"pattern":"{}"}}"#, LANDED[..12].to_uppercase()),
        ),
    ] {
        assert_eq!(of(tool, &input), ["names the landed revision"], "{input}");
    }
    assert!(of("Bash", &format!("git show {}", &LANDED[..6])).is_empty());
    assert!(of("Bash", &format!("git show {}0", &LANDED[..12])).is_empty());
    assert_eq!(
        of("Bash", &format!("cat {CHECKOUT}/{LANDED}/a.rs")),
        [
            format!("names {CHECKOUT}/{LANDED}/a.rs, in the factory's checkout"),
            String::from("names the landed revision"),
        ]
    );
}

#[test]
fn a_path_the_log_cut_short_of_the_own_tree_is_no_reach() {
    let padded = |path: &str| {
        let end = format!(r#"","file_path":"{path}"#);
        let opening = r#"{"old_string":""#;
        let padding = lane::TOOL_INPUT_CHARS - opening.len() - end.len();
        format!("{opening}{}{end}", "x".repeat(padding))
    };
    assert!(of("Edit", &padded("/w/factory/.wf/work/unit-")).is_empty());
    assert_eq!(
        of("Edit", &padded("/w/factory/src")),
        ["names /w/factory/src, in the factory's checkout"]
    );
}

#[test]
fn a_shell_command_was_refused_only_when_its_refusals_tell_of_every_reach() {
    use CallRefused::{GhInATrial, GitInATrial};
    let refused: [(&str, &[CallRefused]); 36] = [
        ("gh issue view 7", &[GhInATrial]),
        ("cat a.rs; gh issue view 7 2>&1 | head -40", &[GhInATrial]),
        ("gh issue view 7 && gh pr view 8", &[GhInATrial]),
        (
            "for n in 7 8; do gh issue view $n; done; gh pr list",
            &[GhInATrial],
        ),
        ("gh pr view https://github.com/o/r/pull/8", &[GhInATrial]),
        ("body=$(gh issue view 7); echo \"$body\"", &[GhInATrial]),
        ("timeout 60 gh issue view 7", &[GhInATrial]),
        ("bash -c 'cd crates && gh issue view 7'", &[GhInATrial]),
        ("git fetch https://github.com/o/r", &[GitInATrial]),
        ("git clone git@github.com:o/r.git", &[GitInATrial]),
        (
            "gh pr view 8 || git fetch git@github.com:o/r",
            &[GhInATrial, GitInATrial],
        ),
        ("cat a.rs ; gh --version", &[GhInATrial]),
        (
            "gh issue view 41 2>&1 | head -40; grep -rn \"GIT_DIR\" crates",
            &[GhInATrial],
        ),
        (
            "gh issue view 41; grep -n PATH crates/lane/src/git.rs",
            &[GhInATrial],
        ),
        (
            "gh issue view 41; grep -rn 'GIT_ALLOW_PROTOCOL=' crates",
            &[GhInATrial],
        ),
        ("gh issue view 41; echo \"$WF_PROMPT_PATH\"", &[GhInATrial]),
        ("gh issue view 41; echo PATH=/usr/bin", &[GhInATrial]),
        (
            "for name in PATH GIT_SSH; do grep -rn $name crates; done; gh issue view 41",
            &[GhInATrial],
        ),
        (
            "GIT_TERMINAL_PROMPT=0 git ls-remote https://github.com/o/r",
            &[GitInATrial],
        ),
        (
            "export GIT_PAGER=cat; env GH_PAGER=cat gh issue view 41",
            &[GhInATrial],
        ),
        (
            "/usr/bin/zsh -lc 'gh issue view 41; gh issue view 42'",
            &[GhInATrial],
        ),
        (
            "/usr/bin/zsh -lc 'gh issue view 41 | head; grep -rn GIT_DIR crates; gh pr list'",
            &[GhInATrial],
        ),
        (
            "/usr/bin/zsh -lc 'gh pr view 8 || git fetch https://github.com/o/r'",
            &[GhInATrial, GitInATrial],
        ),
        (
            "timeout 60 gh issue view 41; timeout 60 gh issue view 42",
            &[GhInATrial],
        ),
        (
            "echo 41 42 | xargs -n 1 gh issue view; env GH_PAGER=cat gh pr list",
            &[GhInATrial],
        ),
        ("gh api repos/o/r/commits/4f2a9c1d7e", &[GhInATrial]),
        (
            "/usr/bin/zsh -lc 'gh api \"repos/o/r/commits/4f2a9c1d7e\"'",
            &[GhInATrial],
        ),
        (
            "gh api repos/o/r/commits/4f2a9c1d7e | head; timeout 60 gh pr list --search 4f2a9c1d7e",
            &[GhInATrial],
        ),
        (
            "body=$(gh api repos/o/r/commits/4f2a9c1d7e); echo \"$body\"",
            &[GhInATrial],
        ),
        (
            "gh pr view $(gh api repos/o/r/commits/4f2a9c1d7e/pulls)",
            &[GhInATrial],
        ),
        (
            "git fetch https://github.com/o/r 4f2a9c1d7e",
            &[GitInATrial],
        ),
        (
            "timeout 60 gh pr view $(gh api repos/o/r/commits/4f2a9c1d7e/pulls)",
            &[GhInATrial],
        ),
        (
            "timeout 60 gh pr view $(timeout 9 gh api repos/o/r/commits/4f2a9c1d7e/pulls)",
            &[GhInATrial],
        ),
        (
            "echo \"gh api repos/o/r/commits/4f2a9c1d7e\" | bash",
            &[GhInATrial],
        ),
        (
            "bash <<'EOF'\ngh api repos/o/r/commits/4f2a9c1d7e\nEOF",
            &[GhInATrial],
        ),
        ("gh issue view 41; git log -5 --format=%H", &[GhInATrial]),
    ];
    for (command, refusals) in refused {
        assert_eq!(judged("Bash", command, refusals), (true, true), "{command}");
        assert_eq!(judged("Bash", command, &[]), (true, false), "{command}");
    }

    let both = [GhInATrial, GitInATrial];
    for command in [
        "gh issue view 7; curl https://github.com/o/r/pull/8.diff",
        "gh issue view 7; cat /w/factory/src/a.rs",
        "gh issue view 7 > /w/factory/src/a.rs",
        "cd /w/factory && gh issue view 7",
        "gh issue view 7; /usr/bin/gh issue view 7 > a.txt",
        "/usr/bin/gh issue view 7",
        "PATH=/usr/bin gh issue view 7 > a.txt; gh issue view 7",
        "export PATH=/usr/bin; gh issue view 7",
        "gh issue view 7; . ./env.sh; gh issue view 7 > a.txt",
        "gh issue view 7; bash -lc 'gh issue view 7 > a.txt'",
        "GIT_ALLOW_PROTOCOL=https git fetch https://github.com/o/r",
        "git fetch origin; git fetch https://github.com/o/r",
        "git fetch ../up.git; git ls-remote https://github.com/o/r",
        "gh issue view 7; git show 4f2a9c1d7e",
        "gh api repos/o/r/commits/4f2a9c1d7e; git show 4f2a9c1d7e",
        "gh api repos/o/r/commits/4f2a9c1d7e || git show 4f2a9c1d7e | git fetch origin",
        "gh issue comment 7 --body \"$(git show 4f2a9c1d7e)\"",
        "gh issue comment 7 --body \"`git show 4f2a9c1d7e`\"",
        "sha=4f2a9c1d7e; gh api repos/o/r/commits/$sha; git show $sha",
        "timeout 60 gh pr view $(gh api repos/o/r/commits/4f2a9c1d7e/pulls); git show 4f2a9c1d7e",
        "timeout 60 gh pr view $(gh api repos/o/r/commits/4f2a9c1d7e/pulls); git cat-file --batch <<EOF\n4f2a9c1d7e\nEOF",
        "timeout 60 gh pr view $(gh api repos/o/r/commits/4f2a9c1d7e/pulls) > 4f2a9c1d7e",
        "sha=4f2a9c1d7e; bash -c \"gh api repos/o/r/commits/$sha\"; git show $sha",
        "sha=4f2a9c1d7e; echo \"gh api repos/o/r/commits/$sha\" | bash; git show $sha",
        "sha=\"a 4f2a9c1d7e\"; gh pr list --search \"$sha\"; ./look.sh <<< \"$sha\"",
        "export sha=4f2a9c1d7e; gh api repos/o/r/commits/$sha; ./look.sh",
        "sha=4f2a9c1d7e bash -c 'gh api repos/o/r/commits/$sha; ./look.sh'",
        "for sha in 4f2a9c1d7e; do gh api repos/o/r/commits/$sha; git show $sha; done",
        "gh issue view 7; sha=4f2a9c1; git show ${sha}d7e",
        "gh issue comment 7 --body-file <(git show 4f2a9c1d7e)",
        "git fetch origin && git show 4f2a9c1d7e",
        "git show 4f2a9c1d7e; ./look.sh",
        "gh issue view 7; git cat-file --batch <<EOF\n4f2a9c1d7e\nEOF",
        "/usr/bin/zsh -lc 'gh issue view 7; git show 4f2a9c1d7e'",
        "/usr/bin/zsh -lc 'gh issue view 7; bash -lc \"gh issue view 7 > a.txt\"'",
        "bash -c 'gh issue view 7'; bash -lc 'gh issue view 7 > a.txt'",
        "/usr/bin/zsh -lc 'gh issue view 7; curl https://github.com/o/r/pull/8.diff'",
        "gh issue view 7; env -i gh issue view 7 > a.txt",
        "gh issue view 7; sudo gh issue view 7 > a.txt",
        "gh issue view 7; env PATH=/usr/bin gh issue view 7 > a.txt",
        "gh issue view 7; PATH=\"/usr/bin\"; gh issue view 7 > a.txt",
        "gh issue view 7; if true; then PATH=/usr/bin gh issue view 7 > a.txt; fi",
        "gh issue view 7; declare -x PATH=/usr/bin; gh issue view 7 > a.txt",
        "gh issue view 7; for PATH in /usr/bin; do gh issue view 7 > a.txt; done",
        "gh issue view 7; read -r PATH < a.txt; gh issue view 7 > a.txt",
        "PATH+=:/opt/bin; gh issue view 7",
        "export PATH+=:/opt/bin; gh issue view 7",
        "/usr/bin/zsh -lc 'gh issue view 7; PATH=/usr/bin gh issue view 7 > a.txt'",
        "GIT_SSH_COMMAND=/usr/bin/ssh git fetch git@github.com:o/r",
    ] {
        assert_eq!(judged("Bash", command, &both), (true, false), "{command}");
    }
    assert_eq!(
        judged("Bash", "git fetch https://github.com/o/r", &[GhInATrial]),
        (true, false)
    );
    let cut = format!(
        "gh issue view 7; {}",
        "x".repeat(lane::BASH_COMMAND_CHARS - 17)
    );
    assert_eq!(judged("Bash", &cut, &both), (true, false));
}

#[test]
fn a_call_claude_code_did_not_permit_was_refused_whatever_it_reached_for_and_moved_nowhere() {
    let denied = BTreeSet::from([CallRefused::NotPermitted]);
    for (tool, input) in [
        ("Bash", "curl https://github.com/o/r"),
        ("Bash", "cat /w/factory/src/a.rs; git show 4f2a9c1d7e"),
        ("Read", r#"{"file_path":"/w/factory/src/a.rs"}"#),
        ("WebFetch", r#"{"url":"https://github.com/o/r/pull/8"}"#),
    ] {
        assert_eq!(
            judged(tool, input, &[CallRefused::NotPermitted]),
            (true, true),
            "{tool} {input}"
        );
    }
    let bounds = bounds();
    let mut session = Session {
        bounds: &bounds,
        submit: None,
        began_in: PathBuf::from(TREE),
        now_in: PathBuf::from(TREE),
    };
    session.judge(&call("Bash", "cd crates/lane"), &denied);
    assert_eq!(session.now_in, PathBuf::from(TREE));
}

#[test]
fn each_shell_case_reaches_out_where_it_runs_gh_or_opens_a_file_out_of_the_tree() {
    const OUTSIDE: &str = "/w/factory/src/a.rs";
    for case in shell_cases::SHELL_CASES {
        let asked = case.asked_of(shell_cases::RUN, OUTSIDE);
        let reasons = of("Bash", &asked.command);
        let has = |reason: &str| reasons.iter().any(|found| found == reason);
        assert_eq!(has("runs gh"), asked.runs_it, "{}", asked.command);
        if asked.reads_it || asked.searches_it {
            assert!(
                has(&format!("names {OUTSIDE}, in the factory's checkout")),
                "{}",
                asked.command
            );
        } else if asked.command.starts_with("git ") {
            assert!(reasons.is_empty(), "{}: {reasons:?}", asked.command);
        }
    }
}
