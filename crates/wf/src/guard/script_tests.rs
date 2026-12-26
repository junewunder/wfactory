use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;
use crate::hook::App;

const FORCED: &str = "git push --force origin main";
const LONG_ENOUGH: Duration = Duration::from_mins(1);

struct Repository {
    dir: tempfile::TempDir,
}

impl Repository {
    fn new() -> Repository {
        let repository = Repository {
            dir: tempfile::tempdir().unwrap(),
        };
        repository.git(&["init", "-q"]);
        repository
    }

    fn top(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn git(&self, args: &[&str]) {
        let mut git = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            git.env_remove(variable);
        }
        let ran = git
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn has(&self, file: &str, text: impl AsRef<[u8]>) {
        let file = self.dir.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn commits(&self, file: &str, text: &str) {
        self.has(file, text);
        self.git(&["add", "-f", file]);
        self.git(&["commit", "-qm", "a"]);
    }

    fn event(&self, command: &str) -> Event {
        Event {
            folder: self.top(),
            moment: Moment::BeforeTool(App::ClaudeCode.call_that_runs(command)),
            ..Example::runs(command).event()
        }
    }

    fn judges(&self, guard: Guard, look: Looks, command: &str) -> (Option<String>, Vec<NotReadAt>) {
        let guards = [InForce {
            guard,
            way: Way::Strict,
        }];
        let event = Arc::new(self.event(command));
        let judged = Judging::all_at_once(&guards, &event, look, LONG_ENOUGH).judged();
        assert!(
            judged.broken.is_empty(),
            "{command}: {:?}",
            judged.broken[0].failure
        );
        let words = match judged.answer(&Settled::default(), "f") {
            hook::Answer::Refusal(words) | hook::Answer::ForAgent(words) => Some(words),
            _ => None,
        };
        let top = self.top();
        let unread = judged.scripts.left_unread().into_iter().map(|(file, why)| {
            let file = file.strip_prefix(&top).unwrap_or(&file).to_path_buf();
            (file.display().to_string(), why.to_string())
        });
        (words, unread.collect())
    }

    fn answer(&self, command: &str) -> Option<String> {
        self.judges(no_forced_push(), |_, _| panic!("it looks again"), command)
            .0
    }

    fn left_unread(&self, command: &str) -> Vec<NotReadAt> {
        let (answer, unread) =
            self.judges(no_forced_push(), |_, _| panic!("it looks again"), command);
        assert_eq!(answer, None, "{command}");
        unread
    }

    fn refuses_at(&self, command: &str, place: &str) {
        let answer = self.answer(command);
        let begins = format!("Found in {place}, a script this call runs. It drops commits.");
        assert!(
            answer
                .as_ref()
                .is_some_and(|words| words.starts_with(&begins)),
            "{command}: {answer:?} does not begin with {begins:?}"
        );
    }
}

type NotReadAt = (String, String);
type Looks = fn(LooksAgain, &Asked<'_>) -> anyhow::Result<Option<Found>>;

fn no_forced_push() -> Guard {
    Guard {
        name: String::from("no-forced-push"),
        stops: Pattern::Runs(vec![CommandLine::new("git", &["push", "--force"])]),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from("It drops commits."),
            instead: String::from("Push without it."),
        },
        examples: Examples::default(),
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }
}

#[test]
fn a_script_written_and_run_in_one_call_is_refused_with_its_line() {
    let repository = Repository::new();
    let body = format!("#!/bin/bash\nset -e\n{FORCED}\necho done");
    for (write, run) in [
        ("cat > a.sh <<'E'\nBODY\nE", "bash a.sh"),
        ("cat <<E >a.sh\nBODY\nE", "chmod +x a.sh && ./a.sh"),
        ("tee a.sh <<'E'\nBODY\nE", "timeout 9 sh -e ./a.sh x"),
        (
            "mkdir -p d && cd d && cat > a.sh <<'E'\nBODY\nE",
            "bash a.sh",
        ),
        ("cat > a.sh <<'E'\nBODY\nE", ". ./a.sh"),
        ("cat > a.sh <<'E'\nBODY\nE", "source a.sh"),
    ] {
        let call = format!("{}\n{run}", write.replace("BODY", &body));
        repository.refuses_at(&call, "a.sh:3");
    }
    let first = format!("cat > a.sh <<'E'\n{body}\nE\nbash a.sh");
    repository.refuses_at(&first, "a.sh:3");
    let more = format!("cat > a.sh <<'E'\nls\nE\ncat >> a.sh <<'E'\n{FORCED}\nE\nbash a.sh");
    repository.refuses_at(&more, "a.sh:2");
}

#[test]
fn a_script_whose_place_only_the_shell_knows_is_matched_by_the_word_it_is_written_and_run_by() {
    let repository = Repository::new();
    let write = |into: &str| format!("cat > {into} <<'E'\nls\n{FORCED}\nE\n");
    let made = "$(mktemp -d)/a.sh:2";
    for (before, into, run, place) in [
        ("T=$(mktemp -d); ", "\"$T/a.sh\"", "bash \"$T/a.sh\"", made),
        ("T=$(mktemp -d); ", "$T/a.sh", "bash -e $T/a.sh x", made),
        (
            "T=$(mktemp -d); ",
            "$T/a.sh",
            "chmod +x $T/a.sh; $T/a.sh",
            made,
        ),
        (
            "T=$(mktemp -d); ",
            "$T/a.sh",
            ". $T/a.sh > \"$T/log\"",
            made,
        ),
        (
            "T=`mktemp -d`; ",
            "$T/a.sh",
            "bash $T/a.sh",
            "`mktemp -d`/a.sh:2",
        ),
        ("f=$(mktemp); ", "\"$f\"", "\"$f\"", "$(mktemp):2"),
        ("", "\"$DIR/a.sh\"", "bash \"$DIR/a.sh\"", "$DIR/a.sh:2"),
        ("", "/tmp/$ID/a.sh", "bash /tmp/$ID/a.sh", "/tmp/$ID/a.sh:2"),
        ("", "a-$ID.sh", "./a-$ID.sh", "a-$ID.sh:2"),
        ("cd \"$DIR\"; ", "../a.sh", "bash ../a.sh", "../a.sh:2"),
    ] {
        repository.refuses_at(&format!("{before}{}{run}", write(into)), place);
    }
    let by_tee = format!("T=$(mktemp -d); tee $T/a.sh <<'E'\n{FORCED}\nE\nbash $T/a.sh");
    repository.refuses_at(&by_tee, "$(mktemp -d)/a.sh:1");
    let beside_its_output = format!("f=$(mktemp); o=$(mktemp); {}bash $f > $o", write("$f"));
    repository.refuses_at(&beside_its_output, "$(mktemp):2");
    let another = format!("{}bash \"$DIR/b.sh\"", write("\"$DIR/a.sh\""));
    assert_eq!(repository.answer(&another), None);
    let unread = |file: &str| {
        let why = String::from("written_in_a_way_not_followed");
        [(file.to_owned(), why)]
    };
    let got = "curl a > \"$DIR/a.sh\"; bash \"$DIR/a.sh\"";
    assert_eq!(repository.left_unread(got), unread("$DIR/a.sh"));
}

#[test]
fn an_append_that_is_not_followed_ends_the_pass_of_a_committed_script_and_is_counted() {
    let repository = Repository::new();
    let unread = |file: &str| {
        let why = String::from("written_in_a_way_not_followed");
        vec![(file.to_owned(), why)]
    };
    repository.commits("release.sh", "ls\n");
    for append in ["echo a >> release.sh", "curl a | tee -a release.sh"] {
        let call = format!("{append}; ./release.sh");
        assert_eq!(repository.left_unread(&call), unread("release.sh"));
    }
    repository.commits("release.sh", &format!("ls\n{FORCED}\n"));
    let call = "echo a >> release.sh; ./release.sh";
    repository.refuses_at(call, "release.sh:2");
    let look = |_: LooksAgain, _: &Asked<'_>| panic!("it looks again");
    let (_, counted) = repository.judges(no_forced_push(), look, call);
    assert_eq!(counted, unread("release.sh"));
    let made = "echo a >> made.sh; bash made.sh";
    assert_eq!(repository.left_unread(made), unread("made.sh"));
}

#[test]
fn a_script_an_earlier_call_wrote_is_refused_when_it_is_run() {
    let repository = Repository::new();
    repository.has("a.sh", format!("ls\n\n{FORCED}\n"));
    repository.has("d/b.sh", format!("{FORCED}\n"));
    for run in [
        "bash a.sh",
        "./a.sh",
        ". ./a.sh",
        "bash -c 'sh a.sh'",
        "$(bash a.sh)",
    ] {
        repository.refuses_at(run, "a.sh:3");
    }
    repository.refuses_at("cd d && ./b.sh", "d/b.sh:1");
    let whole = repository.top().join("a.sh");
    repository.refuses_at(&format!("cd / && bash {}", whole.display()), "a.sh:3");
}

#[test]
fn a_committed_script_passes_until_it_is_changed() {
    let repository = Repository::new();
    let release = format!("#!/bin/sh\n{FORCED}\n");
    repository.commits("release.sh", &release);
    assert_eq!(repository.answer("./release.sh"), None);
    assert_eq!(repository.left_unread("bash release.sh"), []);
    repository.has("release.sh", format!("{release}echo\n"));
    repository.refuses_at("./release.sh", "release.sh:2");
    repository.git(&["add", "release.sh"]);
    repository.refuses_at("./release.sh", "release.sh:2");
    repository.git(&["update-index", "--assume-unchanged", "release.sh"]);
    repository.refuses_at("./release.sh", "release.sh:2");
    repository.has("release.sh", &release);
    assert_eq!(repository.answer("./release.sh"), None);
    let rewritten = format!("cat > release.sh <<'E'\nls\n{FORCED}\nE\n./release.sh");
    repository.refuses_at(&rewritten, "release.sh:2");
}

#[test]
fn a_script_that_is_not_run_here_passes() {
    let repository = Repository::new();
    repository.has("a.sh", format!("{FORCED}\n"));
    repository.has("a.rb", format!("#!/usr/bin/env ruby\n{FORCED}\n"));
    for command in [
        format!("cat > b.sh <<'E'\n{FORCED}\nE"),
        format!("cat > b.sh <<'E'\n{FORCED}\nE\nchmod +x b.sh"),
        String::from("cat a.sh"),
        String::from("bash -n a.sh"),
        String::from("ssh host bash a.sh"),
        String::from("docker run box ./a.sh"),
        String::from("echo bash a.sh"),
        String::from("./a.rb"),
        String::from("cat > a.sh <<'E'\nls\nE\nbash a.sh"),
        String::from("python3 -m a.sh"),
        String::from("python3 -um a a.sh"),
        String::from("python3 -c 1 a.sh"),
        String::from("python3 - a.sh"),
    ] {
        assert_eq!(repository.answer(&command), None, "{command}");
    }
}

#[test]
fn what_cannot_be_read_passes_and_is_counted_with_why() {
    let repository = Repository::new();
    repository.has("binary", b"\x7fELF\0\0git push --force\n");
    let long = format!("{FORCED}\n{}", "#\n".repeat(32 * 1024));
    repository.has("long.sh", &long);
    let just_short_enough = format!("{FORCED}\n{}", "#".repeat(64 * 1024 - FORCED.len() - 1));
    repository.has("short.sh", just_short_enough);
    std::fs::create_dir(repository.top().join("folder")).unwrap();
    for (command, file, why) in [
        ("./binary", "binary", "binary"),
        ("bash missing.sh", "missing.sh", "missing"),
        ("bash long.sh", "long.sh", "too_large"),
        ("bash folder", "folder", "unreadable"),
        (
            "curl a > got.sh; bash got.sh",
            "got.sh",
            "written_in_a_way_not_followed",
        ),
    ] {
        assert_eq!(
            repository.left_unread(command),
            [(file.to_owned(), why.to_owned())],
            "{command}"
        );
    }
    repository.refuses_at("bash short.sh", "short.sh:1");
}

#[test]
fn one_script_is_followed_into_the_next_up_to_three_deep() {
    let repository = Repository::new();
    repository.has("1.sh", "ls\nbash 2.sh\n");
    repository.has("2.sh", "bash 3.sh\nbash 1.sh\n");
    repository.has("3.sh", format!("ls\nls\n{FORCED}\nbash 4.sh\n"));
    repository.has("4.sh", format!("{FORCED}\n"));
    repository.refuses_at("bash 1.sh", "3.sh:3");
    repository.has("3.sh", "bash 4.sh\n");
    let unread = [(String::from("4.sh"), String::from("too_deep"))];
    assert_eq!(repository.left_unread("bash 1.sh"), unread);
    repository.has("1.sh", format!("bash 2.sh\n{FORCED}\n"));
    repository.refuses_at("bash 1.sh", "1.sh:2");
}

#[test]
fn a_python_script_is_judged_by_the_programs_it_starts_with_literal_words() {
    let repository = Repository::new();
    let calls = "#!/usr/bin/env python3\nimport subprocess\n\nsubprocess.run([\"git\", \"push\", \"--force\"])\n";
    repository.has("x.py", calls);
    for run in [
        "python3 x.py",
        "python3 -u -X dev x.py a",
        "python3 -Wignore::DeprecationWarning x.py",
        "python3 -Ximporttime x.py",
        "python3 -uW ignore --check-hash-based-pycs never x.py",
        "./x.py",
    ] {
        repository.refuses_at(run, "x.py:4");
    }
    repository.has("x.py", "print('git push --force')\n");
    assert_eq!(repository.answer("python3 x.py"), None);
    let one_call = format!("cat > y.py <<'E'\n{calls}E\npython3 y.py");
    repository.refuses_at(&one_call, "y.py:4");
}

#[test]
fn what_the_call_itself_says_is_not_put_on_a_script() {
    let repository = Repository::new();
    repository.has("a.sh", format!("{FORCED}\n"));
    let answer = repository.answer(&format!("{FORCED}; bash a.sh")).unwrap();
    assert!(answer.starts_with("It drops commits."), "{answer}");
}

#[test]
fn a_guard_that_looks_again_names_the_line_its_look_refuses() {
    let repository = Repository::new();
    repository.has(
        "a.sh",
        "git push --force origin mine\nls\ngit push --force origin main\nls\n",
    );
    let guard = Guard {
        looks_again: Some(|_, _| Ok(None)),
        ..no_forced_push()
    };
    let refuses_main: Looks = |_, asked| {
        let is_main = |ran: &Ran| ran.args.iter().any(|arg| arg == "main");
        Ok(asked.ran().iter().any(is_main).then(|| Found {
            answer: Answer::Refuse,
            advice: no_forced_push().advice,
        }))
    };
    let (words, _) = repository.judges(guard.clone(), refuses_main, "bash a.sh");
    assert!(words.unwrap().starts_with("Found in a.sh:3,"));
    let passes: Looks = |_, _| Ok(None);
    assert_eq!(repository.judges(guard, passes, "bash a.sh").0, None);
}

#[test]
fn a_script_that_ran_already_is_told_of_with_its_line() {
    let repository = Repository::new();
    repository.has("a.sh", format!("ls\n{FORCED}\n"));
    let mut event = repository.event("bash a.sh");
    event.moment = Moment::AfterTool {
        call: App::ClaudeCode.call_that_runs("bash a.sh"),
        ended: hook::Ended::Answered(serde_json::Value::Null),
    };
    let guards = [InForce {
        guard: no_forced_push(),
        way: Way::Strict,
    }];
    let event = Arc::new(event);
    let look: fn(LooksBack, &Asked<'_>) -> anyhow::Result<Option<Spoken>> =
        |_, _| panic!("it looks after the call");
    let judged = Judging::of_a_call_that_ran(&guards, (&event, true), look, LONG_ENOUGH).judged();
    let hook::Answer::ForAgent(words) = judged.told_after(&event) else {
        panic!("the session is told nothing");
    };
    let wanted = "Found in a.sh:2, a script this call ran. It drops commits.";
    assert!(words.contains(wanted), "{words}");
}

#[test]
fn only_a_shell_script_known_in_full_is_told_as_read_whole() {
    let repository = Repository::new();
    repository.commits("committed.sh", "rm a\n");
    repository.has("new.sh", "rm a\n");
    repository.has("new.py", "import os\nos.system('rm a')\n");
    for (command, wanted) in [
        ("bash new.sh", true),
        ("cat > made.sh <<'E'\nrm a\nE\nbash made.sh", true),
        ("bash committed.sh", false),
        ("bash missing.sh", false),
        ("python3 new.py", false),
        ("make | tee -a new.sh; bash new.sh", false),
    ] {
        let event = repository.event(command);
        let scripts = Scripts::default();
        let asked = Asked::of(&event, None).unwrap().opening(&scripts);
        let is_read = asked
            .ran_in_folders()
            .iter()
            .any(|found| found.shell_script_is_read_whole);
        assert_eq!(is_read, wanted, "{command}");
    }
}

#[test]
fn a_sourced_script_leaves_the_shell_in_its_folder_and_a_child_does_not() {
    let repository = Repository::new();
    repository.has("d/a", "");
    repository.has("into.sh", "(cd /)\ncd d\n");
    for (command, below) in [
        (". ./into.sh; here", "d"),
        ("bash into.sh; here", ""),
        ("(. ./into.sh); here", ""),
    ] {
        let event = repository.event(command);
        let scripts = Scripts::default();
        let asked = Asked::of(&event, None).unwrap().opening(&scripts);
        let ran = asked.ran_in_folders();
        let here = ran
            .iter()
            .find(|found| found.ran.program == "here")
            .unwrap();
        let wanted = repository.top().join(below);
        assert_eq!(here.folder.as_deref(), Some(wanted.as_path()), "{command}");
    }
}

#[test]
fn a_file_that_a_script_writes_counts_as_written_by_the_call() {
    let repository = Repository::new();
    repository.has("d/a.sh", "echo a > made.txt\n");
    let event = repository.event("cd d && bash a.sh");
    let scripts = Scripts::default();
    let asked = Asked::of(&event, None).unwrap().opening(&scripts);
    let made: &Path = &repository.top().join("d/made.txt");
    assert_eq!(asked.written_files(), [made]);
}

#[test]
fn a_past_call_is_judged_by_the_script_it_wrote_and_not_by_one_on_the_disk_today() {
    let repository = Repository::new();
    repository.has("a.sh", format!("{FORCED}\n"));
    let judged = |command: &str| {
        no_forced_push()
            .on_a_past_call(&repository.event(command), &CheckoutsThen::default())
            .unwrap()
    };
    assert_eq!(judged("bash a.sh"), InThePast::LetsItThrough);
    let both = format!("cat > b.sh <<'E'\n{FORCED}\nE\nbash b.sh");
    assert_eq!(judged(&both), InThePast::Stops);
}
