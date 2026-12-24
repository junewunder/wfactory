#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Output;

use support::World;

const LIST: &str = "list.txt";
const BOTH: &str = "first\none\ntwo\n";

fn git(world: &World, args: &[&str]) -> Output {
    std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(world.repo())
        .output()
        .unwrap()
}

struct Merging {
    world: World,
}

impl Merging {
    fn begun() -> Merging {
        let world = World::new();
        let adds = |text: &str| {
            std::fs::write(world.repo().join(LIST), text).unwrap();
            git(&world, &["add", LIST]);
            assert!(git(&world, &["commit", "-q", "-m", text]).status.success());
        };
        adds("first\n");
        git(&world, &["branch", "lands-on-it"]);
        adds("first\none\n");
        git(&world, &["checkout", "-q", "--detach", "lands-on-it"]);
        adds("first\ntwo\n");
        assert!(!git(&world, &["merge", "main"]).status.success());
        for (moment, script) in [
            (
                "settles",
                "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt",
            ),
            ("mends", "true"),
            ("reviews", "said=PASS"),
            ("compiles", "true"),
        ] {
            std::fs::write(world.at(moment), format!("{script}\n")).unwrap();
        }
        let at = |name: &str| world.at(name).display().to_string();
        world.installs(
            "claude",
            &format!(
                r#"said=settled
case "$*" in
  *'Review how one merge conflict was settled'*) role=review; . '{reviews}' ;;
  *--resume*) role=mend; . '{mends}' ;;
  *) role=settle; . '{settles}' ;;
esac
printf '%s %s\n' "$role" "$(printf '%s' "$*" | tr '\n' ' ')" >> '{calls}'
printf '{{"result":"%s","session_id":"the-session"}}\n' "$said""#,
                reviews = at("reviews"),
                mends = at("mends"),
                settles = at("settles"),
                calls = at("sessions"),
            ),
        );
        world.installs(
            "cargo",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in metadata) exit 0 ;; esac\n. '{}'",
                at("cargo-calls"),
                at("compiles")
            ),
        );
        Merging { world }
    }

    fn when_it(&self, moment: &str, script: &str) {
        std::fs::write(self.world.at(moment), format!("{script}\n")).unwrap();
    }

    fn settled(&self) -> Result<(), String> {
        let ran = self.world.usual(&["settle-conflict"]).output().unwrap();
        match ran.status.success() {
            true => Ok(()),
            false => Err(String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap()),
        }
    }

    fn lines(&self, name: &str) -> Vec<String> {
        let kept = std::fs::read_to_string(self.world.at(name)).unwrap_or_default();
        kept.lines().map(String::from).collect()
    }

    fn sessions(&self) -> Vec<String> {
        let calls = self.lines("sessions");
        calls
            .iter()
            .map(|call| call.split_once(' ').unwrap().0.to_owned())
            .collect()
    }

    fn call_of(&self, role: &str) -> String {
        let calls = self.lines("sessions");
        calls
            .into_iter()
            .find(|call| call.starts_with(role))
            .unwrap_or_else(|| panic!("no {role} session"))
    }

    fn staged(&self) -> String {
        let shown = git(&self.world, &["show", &format!(":{LIST}")]);
        String::from_utf8(shown.stdout).unwrap()
    }
}

#[test]
fn a_settled_conflict_is_left_staged_once_it_compiles_and_a_fresh_review_passes_it() {
    let merging = Merging::begun();
    merging.settled().unwrap();
    assert_eq!(merging.staged(), BOTH);
    assert!(merging.world.repo().join(".git/MERGE_HEAD").exists());
    assert_eq!(merging.sessions(), ["settle", "review"]);
    let settles = merging.call_of("settle");
    assert!(settles.contains("- list.txt"), "{settles}");
    assert!(settles.contains(r#""Bash(cargo:*)""#), "{settles}");
    let review = merging.call_of("review");
    assert!(!review.contains("--resume"), "{review}");
    assert!(review.contains("--permission-mode dontAsk"), "{review}");
    let cargo = merging.lines("cargo-calls");
    assert!(cargo.iter().any(|call| call.starts_with("check ")));
    assert!(cargo.iter().any(|call| call == "xtask lint"), "{cargo:?}");
}

#[test]
fn what_does_not_compile_goes_back_to_the_same_session_and_is_judged_again() {
    let merging = Merging::begun();
    merging.when_it(
        "settles",
        "printf 'first\\none\\n' > list.txt; git add list.txt",
    );
    merging.when_it(
        "mends",
        "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt",
    );
    merging.when_it(
        "compiles",
        "grep -q two list.txt || { echo 'missing field: two' >&2; exit 101; }",
    );
    merging.settled().unwrap();
    assert_eq!(merging.staged(), BOTH);
    assert_eq!(merging.sessions(), ["settle", "review", "mend", "review"]);
    let mend = merging.call_of("mend");
    assert!(mend.contains("--resume the-session"), "{mend}");
    assert!(mend.contains("missing field: two"), "{mend}");
}

#[test]
fn a_conflict_the_review_goes_on_refusing_fails_with_what_it_found() {
    let merging = Merging::begun();
    merging.when_it("reviews", "said='list.txt lost one'");
    merging.when_it("mends", "echo more >> list.txt; git add list.txt");
    let why = merging.settled().unwrap_err();
    assert!(why.contains("still wrong after 2 mends"), "{why}");
    assert!(why.contains("list.txt lost one"), "{why}");
    let mends = merging.sessions();
    assert_eq!(mends.iter().filter(|role| *role == "mend").count(), 2);
}

#[test]
fn two_sides_that_contradict_each_other_fail_with_why_and_cost_no_review() {
    let merging = Merging::begun();
    merging.when_it(
        "settles",
        "said='I looked at both.\\n**CANNOT** one side deletes the list'",
    );
    let why = merging.settled().unwrap_err();
    assert!(why.contains("one side deletes the list"), "{why}");
    assert_eq!(merging.sessions(), ["settle"]);
}

#[test]
fn a_directory_with_no_conflict_starts_no_session() {
    let merging = Merging::begun();
    git(&merging.world, &["merge", "--abort"]);
    let why = merging.settled().unwrap_err();
    assert!(why.contains("no file here is unmerged"), "{why}");
    assert_eq!(merging.sessions(), [""; 0]);
}

#[test]
fn a_session_that_staged_nothing_is_told_so_before_anything_is_judged() {
    let merging = Merging::begun();
    merging.when_it("settles", "true");
    merging.when_it(
        "mends",
        "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt",
    );
    merging.settled().unwrap();
    assert_eq!(merging.staged(), BOTH);
    assert_eq!(merging.sessions(), ["settle", "mend", "review"]);
    let mend = merging.call_of("mend");
    assert!(mend.contains("Still unmerged"), "{mend}");
}

#[test]
fn a_session_that_changes_nothing_about_a_finding_is_not_judged_again() {
    let merging = Merging::begun();
    merging.when_it("compiles", "echo 'no such command' >&2; exit 101");
    merging.when_it("mends", "said='nothing in the merge does that'");
    let why = merging.settled().unwrap_err();
    assert!(why.contains("nothing in the merge does that"), "{why}");
    assert_eq!(merging.sessions(), ["settle", "review", "mend"]);
}

#[test]
fn a_file_the_session_left_beside_the_merge_is_not_staged_with_it() {
    let merging = Merging::begun();
    merging.when_it(
        "settles",
        "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt; echo x > notes.txt",
    );
    merging.when_it("mends", "rm notes.txt");
    merging.settled().unwrap();
    assert_eq!(merging.sessions(), ["settle", "mend", "review"]);
    let mend = merging.call_of("mend");
    assert!(mend.contains("notes.txt"), "{mend}");
}
