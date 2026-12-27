#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/signing.rs"]
mod signing;

use std::path::{Path, PathBuf};
use std::time::Duration;

use lane::{AUTHOR, BaseBroughtIn, BaseMerge, BroughtIn, Git, LeftFile, Resolver, Side};

const GIT: Git = Git::limited_to(Duration::from_secs(60));
const LAMP: &str = "src/lamp.rs";
const LIST: &str = "list.txt";
const LOCK: &str = "all.lock";

fn git(dir: &Path, args: &[&str]) -> String {
    GIT.run(dir, args).unwrap()
}

fn commit(dir: &Path, files: &[(&str, &str)], message: &str) {
    for (file, text) in files {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(dir, &["add", "-A"]);
    let commit = ["commit", "-q", "-m", message];
    git(dir, &[&AUTHOR[..], &commit].concat());
}

struct World {
    dir: tempfile::TempDir,
    resolvers: Vec<Resolver>,
}

fn both_lines(tree: &Path, conflicted: &[String]) -> Result<(), String> {
    for file in conflicted {
        let path = tree.join(file);
        let text = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
        let kept: Vec<&str> = text
            .lines()
            .filter(|line| {
                !["<<<", "===", ">>>"]
                    .iter()
                    .any(|mark| line.starts_with(mark))
            })
            .collect();
        std::fs::write(&path, kept.join("\n") + "\n").map_err(|error| error.to_string())?;
        GIT.run(tree, &["add", file])
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

impl World {
    fn of(files: &[(&str, &str)]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin");
        std::fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        commit(&origin, files, "Before they parted");
        git(dir.path(), &["clone", "-q", "origin", "here"]);
        let world = World {
            dir,
            resolvers: Vec::new(),
        };
        let here = world.here();
        git(&here, &["config", "user.name", "ada"]);
        git(&here, &["config", "user.email", "ada@example.com"]);
        git(&here, &["switch", "-q", "-c", "fix-lamp"]);
        world
    }

    fn with(mut self, resolver: Resolver) -> World {
        self.resolvers.push(resolver);
        self
    }

    fn settling_the_list(self) -> World {
        self.with(Resolver::new("list", [LIST], both_lines).unwrap())
    }

    fn here(&self) -> PathBuf {
        self.dir.path().join("here")
    }

    fn base_has(&self, files: &[(&str, &str)], message: &str) {
        commit(&self.dir.path().join("origin"), files, message);
    }

    fn branch_has(&self, files: &[(&str, &str)]) {
        commit(&self.here(), files, "On the branch");
    }

    fn writes(&self, file: &str, text: &str) {
        std::fs::write(self.here().join(file), text).unwrap();
    }

    fn reads(&self, file: &str) -> String {
        std::fs::read_to_string(self.here().join(file)).unwrap()
    }

    fn head(&self) -> String {
        GIT.head(&self.here()).unwrap()
    }

    fn call(&self) -> Result<BaseBroughtIn, String> {
        let here = self.here();
        let merge = BaseMerge::in_checkout(&here, &self.resolvers);
        if merge.is_under_way().unwrap() {
            merge.finishes(None)
        } else {
            merge.brings_in("origin", "main")
        }
        .map_err(|error| error.to_string())
    }

    fn undo(&self) -> Result<String, String> {
        BaseMerge::in_checkout(&self.here(), &self.resolvers)
            .undoes()
            .map(|undone| undone.commit)
            .map_err(|error| error.to_string())
    }

    fn is_merged(&self, before: &str) {
        let here = self.here();
        let base = git(&self.dir.path().join("origin"), &["rev-parse", "main"]);
        assert_eq!(git(&here, &["rev-parse", "HEAD^1"]), before);
        assert_eq!(git(&here, &["rev-parse", "HEAD^2"]), base);
        assert_eq!(git(&here, &["status", "--porcelain"]), "");
    }
}

#[test]
fn the_operator_signs_the_merge_that_brings_the_base_into_a_branch() {
    let world = World::of(&[(LIST, "first")]);
    world.branch_has(&[("branch", "new")]);
    world.base_has(&[("base", "new")], "base");
    let root = world.here();
    let commits = signing::configured(&root);
    BaseMerge::in_checkout(&root, &[])
        .with_commits(&commits)
        .brings_in("origin", "main")
        .unwrap();
    signing::verified(&root, "HEAD", "configured");
}

fn left(brought: &BaseBroughtIn) -> &[LeftFile] {
    match &brought.now {
        BroughtIn::Left { files, .. } => files,
        other => panic!("{other:?}"),
    }
}

fn names(left: &[LeftFile]) -> Vec<&str> {
    left.iter().map(|left| left.file.as_str()).collect()
}

fn looks(brought: &BaseBroughtIn) -> Vec<&str> {
    let looks = brought.look_at.iter();
    looks.map(|look| look.file.as_str()).collect()
}

fn conflicting_in_both() -> World {
    let world = World::of(&[(LIST, "one\n"), (LAMP, "dark\n")]).settling_the_list();
    world.base_has(
        &[(LIST, "one\nbase\n"), (LAMP, "bright\n")],
        "Make the lamp bright\n\nPeople could not see it.",
    );
    world.branch_has(&[(LIST, "one\nbranch\n"), (LAMP, "dim\n")]);
    world
}

#[test]
fn a_file_with_a_resolver_is_settled_and_the_other_is_left_alone_with_the_bases_commits() {
    let world = conflicting_in_both();
    let before = world.head();
    let brought = world.call().unwrap();
    assert_eq!(world.head(), before);
    assert_eq!(names(left(&brought)), [LAMP]);
    assert_eq!(brought.settled.len(), 1);
    assert_eq!(brought.settled[0].file, LIST);
    assert_eq!(world.reads(LIST), "one\nbranch\nbase\n");
    assert!(world.reads(LAMP).contains("<<<<<<<"));
    let commits = left(&brought)[0].base_commits.as_ref().unwrap();
    assert_eq!(commits.newest.len(), 1);
    assert_eq!(commits.newest[0].subject, "Make the lamp bright");
    assert_eq!(commits.newest[0].body, "People could not see it.");

    world.writes(LAMP, "bright, then dim\n");
    let finished = world.call().unwrap();
    assert!(matches!(finished.now, BroughtIn::Merged { .. }));
    world.is_merged(&before);
    assert_eq!(world.reads(LAMP), "bright, then dim\n");
    assert_eq!(git(&world.here(), &["log", "-1", "--format=%an"]), "ada");
}

#[test]
fn uncommitted_changes_of_any_kind_start_nothing_and_are_named() {
    let world = conflicting_in_both();
    git(
        &world.here(),
        &["config", "status.showUntrackedFiles", "no"],
    );
    world.writes(LIST, "one\nbranch\nmore\n");
    world.writes("note é.txt", "mine");
    let refused = world.call().unwrap_err();
    assert!(refused.contains("- list.txt"), "{refused}");
    assert!(refused.contains("- note é.txt"), "{refused}");
    assert_eq!(world.reads("note é.txt"), "mine");
    assert_eq!(world.reads(LIST), "one\nbranch\nmore\n");
    assert!(!world.here().join(".git/MERGE_HEAD").exists());
}

#[test]
fn markers_that_remain_are_refused_by_line_even_when_staged() {
    let world = conflicting_in_both();
    let before = world.head();
    world.call().unwrap();
    for staged in [false, true] {
        if staged {
            git(&world.here(), &["add", "-A"]);
        }
        let refused = world.call().unwrap_err();
        assert!(
            refused.contains("src/lamp.rs: conflict markers at lines 1, 3, 5"),
            "{refused}"
        );
        assert_eq!(world.head(), before);
    }
    world.writes(LAMP, "dim\n>>>>>>> origin/main\n");
    let refused = world.call().unwrap_err();
    assert!(refused.contains("conflict markers at line 2"), "{refused}");
    world.writes(LAMP, "dim\n");
    world.call().unwrap();
    world.is_merged(&before);
}

#[test]
fn a_heading_underlined_like_a_marker_does_not_hold_the_merge_up() {
    let page = |text: &str| format!("Lamps 7\n=======\n{text}\n");
    let world = World::of(&[("lamps.rst", &page("dark"))]);
    world.base_has(&[("lamps.rst", &page("bright"))], "Bright");
    world.branch_has(&[("lamps.rst", &page("dim"))]);
    let before = world.head();
    assert!(left(&world.call().unwrap())[0].has_markers);
    world.writes("lamps.rst", &page("both"));
    world.call().unwrap();
    world.is_merged(&before);
}

#[test]
fn a_file_git_could_put_no_markers_in_is_settled_only_by_staging_it() {
    let world = World::of(&[(LAMP, "dark\n"), (LIST, "one\n")]);
    let origin = world.dir.path().join("origin");
    git(&origin, &["rm", "-q", LAMP]);
    world.base_has(&[], "Take the lamp away");
    world.branch_has(&[(LAMP, "dim\n")]);
    let before = world.head();
    let brought = world.call().unwrap();
    assert_eq!(names(left(&brought)), [LAMP]);
    assert!(!left(&brought)[0].has_markers);
    let refused = world.call().unwrap_err();
    assert!(refused.contains("git rm it"), "{refused}");
    git(&world.here(), &["rm", "-q", LAMP]);
    world.call().unwrap();
    world.is_merged(&before);
    assert!(!world.here().join(LAMP).exists());
}

#[test]
fn a_function_renamed_on_the_base_and_newly_called_on_the_branch_is_to_be_looked_at() {
    let world = World::of(&[
        (LAMP, "fn light() {}\n\nfn dim() {}\n"),
        ("src/house.rs", "fn enter() {}\n"),
    ]);
    world.base_has(
        &[
            (LAMP, "fn kindle() {}\n\nfn dim() {}\n"),
            ("notes.txt", "kindle was called light before\n"),
        ],
        "Call it kindle",
    );
    world.branch_has(&[(
        "src/house.rs",
        "fn enter() {\n    light();\n    dim();\n}\n",
    )]);
    let brought = world.call().unwrap();
    assert!(matches!(brought.now, BroughtIn::Merged { .. }));
    assert_eq!(looks(&brought), ["src/house.rs"]);
    let look = &brought.look_at[0];
    assert!(!look.changed_on_both_sides);
    assert_eq!(look.names_gone.len(), 1);
    assert_eq!(look.names_gone[0].name, "light");
    assert_eq!(look.names_gone[0].taken_out_by, Side::Base);
    assert_eq!(look.names_gone[0].was_in, LAMP);
}

#[test]
fn a_name_the_branch_took_out_and_the_base_newly_uses_is_found_the_same_way() {
    let world = World::of(&[(LAMP, "int light(void);\n"), ("house.c", "\n")]);
    world.base_has(&[("house.c", "light();\n")], "Light the house");
    world.branch_has(&[(LAMP, "int kindle(void);\n")]);
    let brought = world.call().unwrap();
    assert_eq!(looks(&brought), ["house.c"]);
    assert_eq!(brought.look_at[0].names_gone[0].taken_out_by, Side::Branch);
}

#[test]
fn a_name_still_declared_elsewhere_is_not_told_as_gone() {
    let world = World::of(&[
        (LAMP, "fn new() {}\n"),
        ("src/house.rs", "fn new() {}\n"),
        ("src/main.rs", "\n"),
    ]);
    world.base_has(&[(LAMP, "fn unlit() {}\n")], "Rename one");
    world.branch_has(&[("src/main.rs", "House::new();\n")]);
    assert_eq!(world.call().unwrap().look_at, []);
}

#[test]
fn a_file_both_sides_changed_without_a_conflict_is_listed_by_the_name_it_has_now() {
    let lines = |first: &str, last: &str| format!("{first}\nb\nc\nd\ne\nf\ng\nh\n{last}\n");
    let world = World::of(&[(LAMP, &lines("a", "i")), (LIST, "one\n")]);
    world.base_has(&[(LAMP, &lines("a", "base"))], "Change the end");
    git(&world.here(), &["mv", LAMP, "src/lantern.rs"]);
    world.branch_has(&[("src/lantern.rs", &lines("branch", "i")), (LIST, "two\n")]);
    let brought = world.call().unwrap();
    assert!(matches!(brought.now, BroughtIn::Merged { .. }));
    assert_eq!(looks(&brought), ["src/lantern.rs"]);
    assert!(brought.look_at[0].changed_on_both_sides);
    assert_eq!(world.reads("src/lantern.rs"), lines("branch", "base"));
}

#[test]
fn a_file_with_a_resolver_that_git_merged_by_itself_is_to_be_looked_at_too() {
    let lines = |first: &str, last: &str| format!("{first}\nb\nc\nd\ne\nf\ng\nh\n{last}\n");
    let world = World::of(&[
        (LIST, &lines("a", "i")),
        (LOCK, &lines("a", "i")),
        (LAMP, "fn light() {}\n"),
    ])
    .settling_the_list()
    .with(Resolver::writes_again("lock", LOCK, "true", [""; 0]));
    let base = lines("a", "base");
    world.base_has(
        &[(LIST, &base), (LOCK, &base), (LAMP, "fn kindle() {}\n")],
        "Change the end",
    );
    let branch = lines("light();", "i");
    world.branch_has(&[(LIST, &branch), (LOCK, &branch)]);
    let brought = world.call().unwrap();
    assert!(matches!(brought.now, BroughtIn::Merged { .. }));
    assert_eq!(brought.settled, []);
    assert_eq!(world.reads(LIST), lines("light();", "base"));
    assert_eq!(looks(&brought), [LIST]);
    assert!(brought.look_at[0].changed_on_both_sides);
    assert_eq!(brought.look_at[0].names_gone[0].name, "light");
}

fn with_a_submodule_the_base_moved() -> (World, String) {
    let world = World::of(&[(LAMP, "dark\n")]);
    let (origin, here) = (world.dir.path().join("origin"), world.here());
    let parts = world.dir.path().join("parts");
    std::fs::create_dir(&parts).unwrap();
    git(&parts, &["init", "-q", "-b", "main"]);
    commit(&parts, &[("bulb.txt", "old\n")], "Old");
    git(&origin, &["clone", "-q", "../parts", "sub"]);
    world.base_has(&[], "Take the parts in");
    git(&here, &["pull", "-q", "--ff-only", "origin", "main"]);
    git(&here, &["clone", "-q", "../parts", "sub"]);
    commit(&parts, &[("bulb.txt", "new\n")], "New");
    let moved_to = GIT.head(&parts).unwrap();
    git(&origin.join("sub"), &["pull", "-q", "--ff-only"]);
    world.base_has(&[(LAMP, "bright\n")], "Take the new parts");
    world.branch_has(&[(LAMP, "dim\n")]);
    (world, moved_to)
}

#[test]
fn a_submodule_the_base_moved_stays_moved_though_its_checkout_is_behind() {
    let (world, moved_to) = with_a_submodule_the_base_moved();
    assert_eq!(names(left(&world.call().unwrap())), [LAMP]);
    assert_ne!(GIT.head(&world.here().join("sub")).unwrap(), moved_to);
    world.writes(LAMP, "both\n");
    world.call().unwrap();
    let merged = git(&world.here(), &["rev-parse", "HEAD:sub"]);
    assert_eq!(merged, moved_to);
}

#[test]
fn a_submodule_the_session_moved_itself_joins_the_merge_where_it_stands() {
    let (world, moved_to) = with_a_submodule_the_base_moved();
    world.call().unwrap();
    let sub = world.here().join("sub");
    commit(&sub, &[("bulb.txt", "mended\n")], "Mend");
    let mended = GIT.head(&sub).unwrap();
    assert_ne!(mended, moved_to);
    world.writes(LAMP, "both\n");
    world.call().unwrap();
    assert_eq!(git(&world.here(), &["rev-parse", "HEAD:sub"]), mended);
}

#[test]
fn a_merge_is_undone_under_way_and_once_finished_and_not_after_later_commits() {
    let world = conflicting_in_both();
    let before = world.head();
    assert!(world.undo().unwrap_err().contains("no merge of the base"));
    world.call().unwrap();
    world.writes(LAMP, "half settled\n");
    assert_eq!(world.undo().unwrap(), before);
    assert_eq!(world.head(), before);
    assert_eq!(world.reads(LAMP), "dim\n");
    assert_eq!(git(&world.here(), &["status", "--porcelain"]), "");

    let finishes = || {
        world.call().unwrap();
        world.writes(LAMP, "both\n");
        world.call().unwrap();
    };
    finishes();
    assert_eq!(world.undo().unwrap(), before);
    assert_eq!(world.head(), before);
    assert!(world.undo().is_err());

    finishes();
    world.branch_has(&[("later.txt", "later\n")]);
    let later = world.head();
    let refused = world.undo().unwrap_err();
    assert!(refused.contains("git revert -m 1"), "{refused}");
    assert_eq!(world.head(), later);
}

#[test]
fn the_remotes_base_is_merged_and_the_local_one_stays_behind() {
    let world = World::of(&[(LAMP, "dark\n"), (LIST, "one\n")]);
    let behind = git(&world.here(), &["rev-parse", "main"]);
    world.branch_has(&[(LIST, "two\n")]);
    world.base_has(&[(LAMP, "bright\n")], "Bright");
    let before = world.head();
    world.call().unwrap();
    world.is_merged(&before);
    assert_eq!(world.reads(LAMP), "bright\n");
    assert_eq!(git(&world.here(), &["rev-parse", "main"]), behind);
    let again = world.call().unwrap();
    assert_eq!(again.now, BroughtIn::AlreadyThere);
}

#[test]
fn a_branch_with_no_commit_of_its_own_moves_forward_and_can_go_back() {
    let world = World::of(&[(LAMP, "dark\n")]);
    let before = world.head();
    world.base_has(&[(LAMP, "bright\n")], "Bright");
    world.call().unwrap();
    assert_eq!(
        world.head(),
        git(&world.here(), &["rev-parse", "origin/main"])
    );
    assert_eq!(world.undo().unwrap(), before);
}

fn with_a_written_lock(script: &str) -> World {
    let world = World::of(&[(LAMP, "dark\n"), (LOCK, "dark\n")]).with(Resolver::writes_again(
        "lock",
        LOCK,
        "sh",
        ["-c", script],
    ));
    world.base_has(&[(LAMP, "bright\n"), (LOCK, "bright\n")], "Bright");
    world.branch_has(&[(LAMP, "dim\n"), (LOCK, "dim\n")]);
    world
}

#[test]
fn a_file_the_factory_writes_waits_for_the_others_and_is_written_when_the_merge_ends() {
    let world = with_a_written_lock("cp src/lamp.rs all.lock");
    let before = world.head();
    let brought = world.call().unwrap();
    let BroughtIn::Left {
        files,
        written_at_the_end,
        why_not_settled,
    } = &brought.now
    else {
        panic!("{brought:?}")
    };
    assert_eq!(names(files), [LAMP]);
    assert_eq!(written_at_the_end, &[LOCK]);
    assert_eq!(why_not_settled, &[""; 0]);
    world.writes(LAMP, "both\n");
    let finished = world.call().unwrap();
    assert_eq!(finished.settled[0].file, LOCK);
    world.is_merged(&before);
    assert_eq!(world.reads(LOCK), "both\n");
}

#[test]
fn a_merge_is_not_committed_while_a_file_the_factory_writes_cannot_be_written() {
    let world = with_a_written_lock("grep -q both src/lamp.rs && cp src/lamp.rs all.lock");
    let before = world.head();
    world.call().unwrap();
    world.writes(LAMP, "other\n");
    for _ in 0..2 {
        let refused = world.call().unwrap_err();
        assert!(refused.contains("which writes all.lock again"), "{refused}");
        assert_eq!(world.head(), before);
    }
    world.writes(LAMP, "both\n");
    world.call().unwrap();
    world.is_merged(&before);
}

#[test]
fn a_new_file_the_session_left_unstaged_is_named_and_an_edit_elsewhere_joins_the_merge() {
    let world = conflicting_in_both();
    let before = world.head();
    world.call().unwrap();
    world.writes(LAMP, "both\n");
    world.writes(LIST, "one\nbranch\nbase\nsession\n");
    world.writes("scratch.txt", "mine");
    let refused = world.call().unwrap_err();
    assert!(refused.contains("scratch.txt: a new file"), "{refused}");
    std::fs::remove_file(world.here().join("scratch.txt")).unwrap();
    world.call().unwrap();
    world.is_merged(&before);
    assert_eq!(world.reads(LIST), "one\nbranch\nbase\nsession\n");
}

#[test]
fn a_merge_someone_began_or_ended_by_hand_is_seen_for_what_it_is() {
    let world = conflicting_in_both();
    let here = world.here();
    let before = world.head();
    git(&here, &["fetch", "-q"]);
    let by_hand = GIT.ran(&here, &["merge", "-q", "origin/main"]).unwrap();
    assert_eq!(by_hand.code, Some(1));
    assert!(world.call().unwrap_err().contains("begun another way"));
    git(&here, &["merge", "--abort"]);

    world.call().unwrap();
    git(&here, &["merge", "--abort"]);
    assert!(world.undo().unwrap_err().contains("no merge of the base"));
    assert_eq!(names(left(&world.call().unwrap())), [LAMP]);
    world.writes(LAMP, "both\n");
    git(&here, &["commit", "-q", "-a", "-m", "by hand"]);
    assert_eq!(world.call().unwrap().now, BroughtIn::AlreadyThere);
    assert_eq!(world.undo().unwrap(), before);
}

#[test]
fn a_commit_a_hook_refuses_leaves_the_merge_to_be_finished() {
    let world = World::of(&[(LAMP, "dark\n"), (LIST, "one\n")]);
    world.base_has(&[(LAMP, "bright\n")], "Bright");
    world.branch_has(&[(LIST, "two\n")]);
    let before = world.head();
    let hook = world.here().join(".git/hooks/pre-commit");
    os::write_program(&hook, "#!/bin/sh\necho not yet >&2\nexit 1\n").unwrap();
    assert!(world.call().unwrap_err().contains("not yet"));
    std::fs::remove_file(hook).unwrap();
    world.call().unwrap();
    world.is_merged(&before);
}

#[test]
fn keep_files_saved_during_the_fetch_before_a_diverged_merge() {
    let world = World::of(&[(LAMP, "dark\n"), (LIST, "one\n")]);
    world.branch_has(&[(LIST, "two\n")]);
    world.base_has(&[(LAMP, "bright\n")], "Bright");
    let hook = world.here().join(".git/hooks/reference-transaction");
    os::write_program(&hook, "#!/bin/sh\nif [ \"$1\" = committed ] && grep -q refs/remotes/origin/main; then echo saved > list.txt; echo draft > draft; fi\n").unwrap();
    let before = world.head();
    let result = world.call();
    assert_eq!(
        world.reads(LIST),
        "saved\n",
        "keep edits made while fetching"
    );
    assert_eq!(world.reads("draft"), "draft\n");
    assert!(result.unwrap_err().contains(LIST));
    assert_eq!(world.head(), before);
}

#[test]
fn keep_ignored_files_saved_during_the_fetch() {
    for diverged in [true, false] {
        let world = World::of(&[(LIST, "one\n")]);
        if diverged {
            world.branch_has(&[(LIST, "two\n")]);
        }
        world.base_has(&[("draft", "tracked")], "Add draft");
        world.writes(".git/info/exclude", "draft\n");
        let hook = world.here().join(".git/hooks/reference-transaction");
        os::write_program(&hook, "#!/bin/sh\nif [ \"$1\" = committed ] && grep -q refs/remotes/origin/main; then echo saved > draft; fi\n").unwrap();
        let before = world.head();
        let result = world.call();
        assert_eq!(
            world.reads("draft"),
            "saved\n",
            "keep ignored files saved during the fetch"
        );
        assert!(result.unwrap_err().contains("draft"));
        assert_eq!(world.head(), before);
    }
}
