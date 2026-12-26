use std::path::{Path, PathBuf};

use super::super::{SCRIPT_WRITES, writes_file};
use super::{
    FilesWritten, everything_ran_with_the_files_it_wrote, files_written, files_written_around,
};

const FOLDER: &str = "/w/-t";

fn told(command: &str) -> (Vec<String>, bool) {
    let FilesWritten {
        named,
        something_not_named,
        ..
    } = files_written(command, Path::new(FOLDER));
    let named = named
        .iter()
        .map(|path| path.strip_prefix(FOLDER).unwrap_or(path))
        .map(|path| path.display().to_string())
        .collect();
    (named, something_not_named)
}

#[track_caller]
fn names(command: &str, files: &[&str]) {
    let files = files.iter().map(|file| (*file).to_owned()).collect();
    assert_eq!(told(command), (files, false), "{command}");
}

#[track_caller]
fn names_some_of(command: &str, files: &[&str]) {
    let files = files.iter().map(|file| (*file).to_owned()).collect();
    assert_eq!(told(command), (files, true), "{command}");
}

fn python(code: &str) -> String {
    format!("python3 - <<'EOF'\n{code}\nEOF")
}

#[test]
fn a_redirect_names_its_target_wherever_it_stands() {
    for command in [
        "echo x > a",
        "echo x >> a",
        "echo x >| a",
        "make &> a",
        "make >& a",
        "make 2> a",
        "> a",
        "x=1 > a",
        "(echo x; echo y) > a",
        "{ echo x; } > a",
        "for i in 1 2; do echo $i; done > a",
        "f=a; echo x > \"$f\"",
        "echo $(echo x > a)",
        "bash -c 'echo x > a'",
        "echo x > ./b/../a",
        "echo x > \"$PWD/a\"",
        "make 2>&1 > a",
    ] {
        names(command, &["a"]);
    }
}

#[test]
fn what_only_looks_like_a_write_names_nothing() {
    for command in [
        "",
        "echo 'x > y'",
        "echo \"x > y\"",
        "echo x \\> y",
        "[[ a > b ]]",
        "(( a > b ))",
        "echo x > /dev/null 2>&1",
        "echo x >&2",
        "echo x >& $fd",
        "cat a < b",
        "sed -n 1,5p a",
        "sed s/i/j/ a",
        "perl -ne print a",
        "git status",
        "git rm --cached a",
        "git mv -n a b",
        "git apply --check a.patch",
        "patch --dry-run -p1 < a.patch",
        "install -d a",
        "cp --help",
        "echo tee a",
        "ssh host 'rm a'",
    ] {
        names(command, &[]);
    }
}

#[test]
fn each_program_that_changes_files_names_them() {
    for (command, files) in [
        ("echo x | tee -a a b", vec!["a", "b"]),
        ("echo x | sudo tee /etc/a", vec!["/etc/a"]),
        ("make | tee /dev/stderr", vec![]),
        ("sed -i s/a/b/ x y", vec!["x", "y"]),
        ("sed -i -e s/a/b/ -e s/c/d/ x", vec!["x"]),
        ("sed -i '' s/a/b/ x", vec!["x"]),
        ("sed -E --in-place s/a/b/ x", vec!["x"]),
        ("sed -i.bak s/a/b/ x", vec!["x", "x.bak"]),
        ("sed --in-place --zero-terminated s/a/b/ x", vec!["x"]),
        ("sed -Ei s/a/b/ x", vec!["x"]),
        ("sed --not-known -e s/i/j/ x", vec![]),
        ("perl -pi -e s/a/b/ x y", vec!["x", "y"]),
        ("perl -0777 -i -pe s/a/b/ x", vec!["x"]),
        ("perl -0pi.old -e s/a/b/ x", vec!["x", "x.old"]),
        ("rm -rf -- a -b", vec!["a", "-b"]),
        ("touch -d yesterday a", vec!["a"]),
        ("unlink a", vec!["a"]),
        ("truncate -s 0 a b", vec!["a", "b"]),
        ("truncate --size=0 a", vec!["a"]),
        ("git rm -r a b", vec!["a", "b"]),
        ("git -C sub rm a", vec!["sub/a"]),
        ("cd sub && sed -i s/a/b/ x", vec!["sub/x"]),
        ("(cd sub; rm a); rm b", vec!["sub/a", "b"]),
        ("cd /x; rm a", vec!["/x/a"]),
        ("cd \"$d\" && rm /a", vec!["/a"]),
        ("f=a; rm $f; f=b; rm $f", vec!["a", "b"]),
        ("for i in 1 2; do rm a; done", vec!["a"]),
    ] {
        names(command, &files);
    }
    let home = std::env::home_dir().unwrap().join("a");
    for command in ["rm ~/a", "rm \"$HOME/a\"", "rm ${HOME}/a", "cd ~; rm a"] {
        names(command, &[home.to_str().unwrap()]);
    }
}

#[test]
fn a_python_script_that_asks_for_the_home_folder_names_files_there() {
    let home = std::env::home_dir().unwrap().join("a/b");
    for code in [
        "open(os.path.expanduser('~/a/b'), 'a')",
        "(Path.home() / 'a' / 'b').write_text('x')",
        "p = pathlib.Path('~/a/b').expanduser()\np.write_text('x')",
        "Path('~/a/b').expanduser().write_text('x')",
    ] {
        names(&python(code), &[home.to_str().unwrap()]);
        let moved = format!("export HOME=/h\n{}", python(code));
        names(&moved, &["/h/a/b"]);
    }
    names(&python("open('~/a', 'w')"), &["~/a"]);
}

#[test]
fn a_home_folder_the_call_sets_is_the_one_its_files_are_in() {
    for command in [
        "HOME=/h; echo x > ~/a",
        "export HOME=/h && touch ~/a",
        "HOME=/h bash -c 'echo x >> ~/a'",
        "env HOME=/h sh -c 'rm $HOME/a'",
        "export HOME=/h; f=~/a; echo x >> $f",
        "export HOME=/h; export f=~/\"a\"; echo x >> \"$f\"",
        "export HOME=/h; echo x >> ~/\"a\"",
        "export HOME=/h; touch ~/'a'",
        "export HOME=/h; cd; echo x >> a",
        "export HOME=/h; cd ~; echo x >> a",
        "HOME=/h; cd && rm a",
    ] {
        names(command, &["/h/a"]);
    }
    names("export HOME=/h; echo x >> ~/\"a b\"", &["/h/a b"]);
    let home = std::env::home_dir().unwrap().join("a");
    names("HOME=/h touch ~/a", &[home.to_str().unwrap()]);
    names("f=~/a; HOME=/h; touch $f", &[home.to_str().unwrap()]);
    names("cd; touch a", &[home.to_str().unwrap()]);
    names_some_of("HOME=$(mktemp -d); echo x > ~/a", &[]);
    names_some_of("HOME=$(mktemp -d); cd; echo x > a", &[]);
    names_some_of("HOME=/g; x && HOME=/h; touch ~/a", &["/h/a"]);
}

#[test]
fn a_copy_names_the_files_it_makes_and_a_move_also_those_that_go() {
    for (command, files) in [
        ("cp a b", vec!["b"]),
        ("cp a b dir/", vec!["dir/a", "dir/b"]),
        ("cp a b dir", vec!["dir/a", "dir/b"]),
        ("cp x/a dir/", vec!["dir/a"]),
        ("cp x/a .", vec!["a"]),
        ("cp -t dir x/a b", vec!["dir/a", "dir/b"]),
        ("cp --parents x/a dir/", vec!["dir/x/a"]),
        ("mkdir -p dir && cp a dir", vec!["dir/a"]),
        ("cp \"$d/a\" dir/", vec!["dir/a"]),
        ("mkdir -p out/sub && cp a out", vec!["out/a"]),
        ("install -d out/sub && cp a out/sub", vec!["out/sub/a"]),
        ("install -d out/sub && cp a out", vec!["out/a"]),
        ("cp --no-preserve=mode a b", vec!["b"]),
        ("cp --preserve=mode a b", vec!["b"]),
        ("cp a /dev/null", vec![]),
        ("install -Dm 644 a dir/b", vec!["dir/b"]),
        ("mv a b", vec!["a", "b"]),
        ("mv a b dir/", vec!["a", "dir/a", "b", "dir/b"]),
        ("git mv -k a b", vec!["a", "b"]),
    ] {
        names(command, &files);
    }
    let there = tempfile::tempdir().unwrap();
    std::fs::create_dir(there.path().join("dir")).unwrap();
    let found = files_written("cp a dir", there.path());
    assert_eq!(found.named, [there.path().join("dir/a")]);
}

#[test]
fn a_file_that_is_only_taken_away_is_told_from_one_that_is_written() {
    let deletes = "--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-k";
    let deletes_an_empty_one = "diff --git a/gone b/gone\ndeleted file mode 100644\nindex e69de29..0000000\ndiff --git a/d b/d\nnew file mode 100644";
    let renames = "diff --git a/gone b/new\nrename from gone\nrename to new";
    let creates = "--- /dev/null\n+++ b/made\n@@ -0,0 +1 @@\n+k";
    let renames_and_edits = format!("{renames}\n--- a/gone\n+++ b/new\n@@ -1 +1 @@\n-k\n+l");
    let replaces = "*** Begin Patch\n*** Delete File: a\n*** Add File: a\n+x\n*** End Patch";
    let envelope =
        "*** Begin Patch\n*** Delete File: gone\n*** Update File: b\n@@\n-x\n+y\n*** End Patch";
    for (command, only_removed) in [
        (String::from("rm gone other"), vec!["gone", "other"]),
        (String::from("git rm gone"), vec!["gone"]),
        (String::from("mv gone new"), vec!["gone"]),
        (String::from("rm a && echo x > a"), vec![]),
        (String::from("echo x > a && rm a"), vec![]),
        (String::from("mv a b && mv c a"), vec!["c"]),
        (String::from("sed -i s/a/b/ a"), vec![]),
        (python("os.remove('gone')\nopen('a', 'w')"), vec!["gone"]),
        (format!("git apply <<'EOF'\n{deletes}\nEOF"), vec!["gone"]),
        (
            format!("git apply <<'EOF'\n{deletes_an_empty_one}\nEOF"),
            vec!["gone"],
        ),
        (format!("git apply <<'EOF'\n{renames}\nEOF"), vec!["gone"]),
        (format!("git apply -R <<'EOF'\n{deletes}\nEOF"), vec![]),
        (format!("patch -p1 -R <<'EOF'\n{deletes}\nEOF"), vec![]),
        (
            format!("git apply -R <<'EOF'\n{deletes_an_empty_one}\nEOF"),
            vec!["d"],
        ),
        (format!("git apply <<'EOF'\n{creates}\nEOF"), vec![]),
        (format!("patch -p1 <<'EOF'\n{creates}\nEOF"), vec![]),
        (
            format!("git apply --reverse <<'EOF'\n{creates}\nEOF"),
            vec!["made"],
        ),
        (
            format!("patch -p1 --reverse <<'EOF'\n{creates}\nEOF"),
            vec!["made"],
        ),
        (format!("git apply -R <<'EOF'\n{renames}\nEOF"), vec!["new"]),
        (
            format!("git apply <<'EOF'\n{renames_and_edits}\nEOF"),
            vec!["gone"],
        ),
        (
            format!("git apply -R <<'EOF'\n{renames_and_edits}\nEOF"),
            vec!["new"],
        ),
        (format!("apply_patch <<'EOF'\n{replaces}\nEOF"), vec![]),
        (String::from("rm a; > a"), vec![]),
        (String::from("rm a; x=1 > a"), vec![]),
        (String::from("rm a; > b"), vec!["a"]),
        (
            format!("apply_patch <<'EOF'\n{envelope}\nEOF"),
            vec!["gone"],
        ),
    ] {
        let found = files_written(&command, Path::new(FOLDER));
        let wanted: Vec<_> = only_removed
            .iter()
            .map(|file| Path::new(FOLDER).join(file))
            .collect();
        assert_eq!(found.only_removed, wanted, "{command}");
    }
}

#[test]
fn a_copy_applied_in_reverse_writes_its_source_and_keeps_the_copy() {
    let copies = "diff --git a/from b/to\ncopy from from\ncopy to to";
    for (applied, file) in [("git apply", "to"), ("git apply -R", "from")] {
        let found = files_written(
            &format!("{applied} <<'EOF'\n{copies}\nEOF"),
            Path::new(FOLDER),
        );
        assert_eq!(found.named, [Path::new(FOLDER).join(file)], "{applied}");
        assert!(found.only_removed.is_empty(), "{applied}: {found:?}");
    }
}

#[test]
fn what_cannot_be_named_is_told_beside_the_files_that_can() {
    for (command, files) in [
        ("rm \"$f\" a", vec!["a"]),
        ("rm $(ls) a", vec!["a"]),
        ("rm src/*.rs a", vec!["a"]),
        ("rm src/{a,b}.rs", vec![]),
        ("echo x > \"$f\"", vec![]),
        ("cp *.rs dir/", vec![]),
        ("cp -r a/. dir", vec!["dir"]),
        ("ls | xargs rm", vec![]),
        ("ls | xargs -I% rm %", vec![]),
        ("ls | xargs -I % cp % dir/", vec![]),
        ("find . -name a -exec rm {} +", vec![]),
        ("for f in a b; do sed -i s/a/b/ $f; done", vec![]),
        ("for f in a b; do echo x > out/$f.txt; done", vec![]),
        ("while read f; do rm $f; done < list", vec![]),
        ("p=a; while x; do p=$p/b; touch $p; done", vec!["a/b"]),
        ("if x; then f=a; else f=b; fi; rm $f", vec!["b"]),
        ("f=a; x && f=b; g=$f; rm $g", vec!["b"]),
        ("cd \"$d\" && rm a", vec![]),
        ("patch -p1 < a.patch", vec![]),
        ("git apply a.patch", vec![]),
        ("git rm --pathspec-from-file=list", vec![]),
        ("apply_patch \"$p\"", vec![]),
        ("docker run -v .:/w box rm /w/a", vec![]),
        ("rm --not-known a", vec![]),
        ("ls | xargs -I % sh -c 'sed -i s/a/b/ %'", vec![]),
        ("ls | xargs -I F sh -c 'mv F F.bak'", vec![]),
        ("ls | xargs -I % sh -c 'echo x > %'", vec![]),
        ("ls | xargs -I % sh -c 'cd % && rm a'", vec![]),
        ("ls | xargs -I % sh -c 'bash -c \"rm %\"'", vec![]),
        ("ls | xargs --replace=% rm %", vec![]),
        ("ls | xargs -I % python3 -c \"open('%', 'w')\"", vec![]),
        ("sed --in-place --not-known s/a/b/ x", vec![]),
        ("sed --in-pl --not-known s/a/b/ x", vec![]),
        ("sed -Ei --not-known s/a/b/ x", vec![]),
        ("sed -ni --not-known s/a/b/p x", vec![]),
        ("perl -pi --not-known -e s/a/b/ x", vec![]),
    ] {
        names_some_of(command, &files);
    }
}

#[test]
fn doubt_about_a_variable_reaches_what_a_command_holds() {
    for (command, files) in [
        ("f=a; x && f=b; bash -c \"echo x > $f\"", vec!["b"]),
        ("f=a; x && f=b; bash -c \"rm $f\"", vec!["b"]),
        ("f=a; x && f=b; r=$(rm $f)", vec!["b"]),
        ("f=a; x && f=b; r=$(echo x > $f)", vec!["b"]),
        ("f=a; r=$(x && f=b; rm $f)", vec!["b"]),
        ("f=a; x && { y; f=b; }; rm $f", vec!["b"]),
        ("p=a; while x; do p=$p/b; r=$(touch $p); done", vec!["a/b"]),
        (
            "p=a; while x; do r=$q; q=$p; p=$p/b; done; touch $q",
            vec!["a"],
        ),
    ] {
        names_some_of(command, &files);
    }
    names("f=a; r=$(rm $f)", &["a"]);
}

#[test]
fn a_folder_the_shell_may_not_be_in_leaves_a_relative_path_unsure() {
    for (command, files) in [
        ("cd sub || cd other; rm a", vec!["sub/other/a"]),
        ("cd sub || rm a", vec!["sub/a"]),
        ("[ -d sub ] && cd sub; rm a", vec!["sub/a"]),
        ("x && { cd sub; }; rm a", vec!["sub/a"]),
        ("if x; then cd sub; fi; rm a", vec!["sub/a"]),
        ("if x; then cd sub; else rm a; fi", vec!["sub/a"]),
        ("while x; do rm a; cd sub; done", vec!["a"]),
        ("until cd sub; do rm a; done", vec!["sub/a"]),
        ("for i in 1 2; do cd sub; done; rm a", vec!["sub/a"]),
        ("case $x in a) cd sub;; b) rm a;; esac", vec!["sub/a"]),
        ("f() { cd sub; }; rm a", vec!["sub/a"]),
        ("ls | { cd sub; rm a; }", vec!["a"]),
        ("{ cd sub; } | cat; rm a", vec!["sub/a"]),
        ("x && cd sub; r=$(rm a)", vec!["sub/a"]),
        ("x && cd sub; bash -c 'rm a'", vec!["sub/a"]),
        ("x && cd sub; echo x > a", vec!["sub/a"]),
        ("x && cd sub; git -C in rm a", vec!["sub/in/a"]),
        ("x && cd sub; rm \"$PWD/a\"", vec![]),
    ] {
        names_some_of(command, &files);
    }
    for (command, files) in [
        ("[ -d sub ] && cd sub && rm a", vec!["sub/a"]),
        ("[ -d sub ] &&\n cd sub &&\n rm a", vec!["sub/a"]),
        ("cd sub || exit 1; rm a", vec!["sub/a"]),
        ("cd sub && make; rm a", vec!["sub/a"]),
        ("if cd sub; then rm a; fi", vec!["sub/a"]),
        ("if x; then cd sub; rm a; fi", vec!["sub/a"]),
        ("x && { cd sub; rm a; }", vec!["sub/a"]),
        ("x && (cd sub; rm a); rm b", vec!["sub/a", "b"]),
        (
            "for i in 1 2; do (cd sub; rm a); done; rm b",
            vec!["sub/a", "b"],
        ),
        ("x && cd sub; rm /a", vec!["/a"]),
        ("x && cd sub; cd /in; rm a", vec!["/in/a"]),
        ("x && cd sub; git -C /in rm a", vec!["/in/a"]),
        ("cd sub; rm a; cd ..; rm b", vec!["sub/a", "b"]),
    ] {
        names(command, &files);
    }
}

#[test]
fn a_background_chain_changes_folder_only_for_its_own_commands() {
    names("cd server && npm start & rm a", &["a"]);
    names("cd base; cd sub && rm a & rm b", &["base/sub/a", "base/b"]);
    names("x || cd sub && make &\nrm a", &["a"]);
    names("cd sub && (make) & rm a", &["a"]);
    names(
        "(cd base; cd sub && rm a & rm b); rm c",
        &["base/sub/a", "base/b", "c"],
    );
    names("cd sub && { rm a; rm b; } & rm c", &["sub/a", "sub/b", "c"]);
    names("{ cd sub && rm a & rm b; } > c", &["c", "sub/a", "b"]);
    names("for i in 1 2; do cd sub && make & done; rm a", &["a"]);
    names("out=a; out=b && cd sub & rm $out", &["a"]);
    names_some_of("x && cd sub; cd /in && make & rm a", &["sub/a"]);
}

#[test]
fn nested_groups_that_open_together_keep_their_folder_and_variables_for_each_redirect() {
    names("{ { cd sub; } > a; } > b", &["a", "b"]);
    names("out=b; { { out=c; } > a; } > $out", &["a", "b"]);
}

#[test]
fn a_redirect_on_a_group_is_opened_before_the_group_runs() {
    for command in [
        "{ cd sub && make; } > a",
        "for i in 1; do cd sub; done > a",
        "if x; then cd sub; fi > a",
        "case x in x) cd sub;; esac > a",
        "f=a; { f=b; echo x; } > $f",
        "f=a; { { f=b; }; f=c; } > $f",
        "cd in; { cd /sub; } > ../a",
    ] {
        names(command, &["a"]);
    }
    names_some_of("x && cd sub; { cd /in; } > a", &["sub/a"]);
}

#[test]
fn the_folder_kept_in_a_variable_is_the_one_it_was_set_in() {
    for command in [
        "out=$PWD/log; cd sub && make > \"$out\"",
        "out=${PWD}/log; cd sub && rm \"$out\"",
        "here=$PWD; cd sub; out=$here/log; cd in; touch $out",
        "here=$PWD; cd sub; cd $here; touch log",
        "here=$PWD; cd sub; bash -c \"touch $here/log\"",
    ] {
        names(command, &["log"]);
    }
    names("cd sub; out=$PWD/log; cd in; touch $out", &["sub/log"]);
    names_some_of("cd \"$d\"; rm $PWD/a", &[]);
}

#[test]
fn a_patch_file_written_more_than_once_is_read_as_it_was_when_applied() {
    let patch = |file: &str| format!("--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n-x\n+y");
    let (a, b) = (patch("a"), patch("b"));
    let write = |op: &str, patch: &str| format!("cat {op} /tmp/p <<'EOF'\n{patch}\nEOF\n");
    let (writes_a, writes_b, adds_b) = (write(">", &a), write(">", &b), write(">>", &b));
    let apply = "git apply /tmp/p\n";
    names(
        &format!("{writes_a}{apply}{writes_b}{apply}"),
        &["/tmp/p", "a", "b"],
    );
    names(&format!("{writes_a}{writes_b}{apply}"), &["/tmp/p", "b"]);
    names(&format!("{writes_a}{adds_b}{apply}"), &["/tmp/p", "a", "b"]);
    names(
        &format!("{writes_a}x && {writes_b}{apply}"),
        &["/tmp/p", "a", "b"],
    );
    names_some_of(&format!("{adds_b}{apply}"), &["/tmp/p", "b"]);
    for changes_it in [
        "git diff > /tmp/p",
        "echo x >> /tmp/p",
        "sed -i s/a/b/ /tmp/p",
        "echo x | tee /tmp/p",
    ] {
        names_some_of(&format!("{writes_a}{changes_it}\n{apply}"), &["/tmp/p"]);
    }
}

#[test]
fn a_script_that_reaches_its_interpreter_on_its_input_is_read() {
    let writes = "open('a', 'w')";
    for command in [
        format!("cat <<'EOF' | python3 -\n{writes}\nEOF"),
        format!("cat <<'EOF' | python3\n{writes}\nEOF"),
        "cat <<'EOF' | node\nfs.writeFileSync(\"a\", \"x\")\nEOF".to_owned(),
        "cat <<'EOF' | node -\nfs.writeFileSync(\"a\", \"x\")\nEOF".to_owned(),
    ] {
        names(&command, &["a"]);
    }
    names(
        &format!("cat > b <<'EOF'\n{writes}\nEOF\npython3 - < b"),
        &["b", "a"],
    );
    names_some_of("echo \"$code\" | python3 -", &[]);
    names(&format!("cat <<'EOF' | python3 x.py\n{writes}\nEOF"), &[]);
    names("ls | python3 -c 'print(1)'", &[]);
    names("ls | python3 -m json.tool", &[]);
}

#[test]
fn a_patch_in_the_call_names_the_files_it_changes() {
    let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n--- a/no\n+++ b/no\n k\n--- /dev/null\n+++ b/new.rs\t2026-01-01\n@@ -0,0 +1 @@\n+k\n--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-k";
    let files = ["x.rs", "new.rs", "gone.rs"];
    for command in [
        format!("patch -p1 <<'EOF'\n{diff}\nEOF"),
        format!("git apply <<'EOF'\n{diff}\nEOF"),
        format!("git apply - <<'EOF'\n{diff}\nEOF"),
        format!("cat <<'EOF' | git apply\n{diff}\nEOF"),
    ] {
        names(&command, &files);
    }
    for command in [
        format!("cat > /tmp/p <<'EOF'\n{diff}\nEOF\ngit apply /tmp/p"),
        format!("cat <<'EOF' > /tmp/p\n{diff}\nEOF\npatch -p1 -i /tmp/p"),
        format!("cat <<'EOF' > /tmp/p\n{diff}\nEOF\npatch -p1 < /tmp/p"),
    ] {
        names(&command, &["/tmp/p", "x.rs", "new.rs", "gone.rs"]);
    }
    names(
        &format!("cd sub; patch -p0 -d in <<'EOF'\n{diff}\nEOF"),
        &["sub/in/b/x.rs", "sub/in/b/new.rs", "sub/in/a/gone.rs"],
    );
    names(&format!("patch y.rs <<'EOF'\n{diff}\nEOF"), &["y.rs"]);
}

#[test]
fn a_patch_from_git_names_what_it_renames_and_what_has_no_hunk() {
    let diff = "diff --git a/old b/moved\nsimilarity index 100%\nrename from d/old\nrename to d/moved\ndiff --git a/d/empty b/d/empty\nnew file mode 100644\nindex 0000000..e69de29\ndiff --git a/d/x b/d/x\n--- a/d/x\n+++ b/d/x\n@@ -1 +1 @@\n-a\n+b";
    let files = ["d/old", "d/moved", "d/empty", "d/x"];
    names(&format!("git apply <<'EOF'\n{diff}\nEOF"), &files);
    names(
        &format!("git apply --directory=top <<'EOF'\n{diff}\nEOF"),
        &["top/d/old", "top/d/moved", "top/d/empty", "top/d/x"],
    );
    let checkout = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(checkout.path().join(".git/refs")).unwrap();
    let below = checkout.path().join("sub");
    let found = files_written(&format!("git apply <<'EOF'\n{diff}\nEOF"), &below);
    assert_eq!(found.named, files.map(|file| checkout.path().join(file)));
}

#[test]
fn the_envelope_of_codex_names_its_files() {
    let envelope = "*** Begin Patch\n*** Add File: a\n+x\n*** Update File: b\n*** Move to: c\n@@\n-x\n+y\n*** Delete File: d\n*** End Patch";
    for command in [
        format!("apply_patch <<'EOF'\n{envelope}\nEOF"),
        format!("apply_patch '{envelope}'"),
        format!("cat <<'EOF' | apply_patch\n{envelope}\nEOF"),
    ] {
        names(&command, &["a", "b", "c", "d"]);
    }
    names(
        &format!("cd sub && apply_patch <<'EOF'\n{envelope}\nEOF"),
        &["sub/a", "sub/b", "sub/c", "sub/d"],
    );
}

#[test]
fn an_inline_script_names_the_literal_paths_it_writes_and_not_those_it_reads() {
    for (code, files) in [
        (
            "p='src/a.rs'; s=open(p).read(); open(p,'w').write(s)",
            vec!["src/a.rs"],
        ),
        (
            "s = open('read').read()\nwith open('a', mode=\"a\") as f:\n    f.write(s)",
            vec!["a"],
        ),
        ("p='read'; s=open(p).read(); p='a'; open(p,'w')", vec!["a"]),
        ("open(\n    'a',\n    'w',\n).write('x, y')", vec!["a"]),
        ("import io\nio.open('a', 'wb')", vec!["a"]),
        (
            "from pathlib import Path\np = Path('d') / 'a'\np.write_text(p.read_text())",
            vec!["d/a"],
        ),
        ("pathlib.Path('d', 'a').write_bytes(b'x')", vec!["d/a"]),
        ("(Path('d') / 'a').open('w')", vec!["d/a"]),
        ("d = 'd'\nopen(os.path.join(d, 'a'), 'w')", vec!["d/a"]),
        ("d = 'd/'\nopen(d + 'a' '.rs', 'w')", vec!["d/a.rs"]),
        ("shutil.copy('read', 'a')", vec!["a"]),
        ("shutil.copy2('x/read', 'd/')", vec!["d/read"]),
        ("os.remove(r'a')", vec!["a"]),
        ("s = \"\"\"open('no', 'w')\"\"\"  # open('no', 'w')", vec![]),
        ("print(open('no').read())", vec![]),
    ] {
        names(&python(code), &files);
    }
    names("cd sub; python3 -c \"open('a', 'w')\"", &["sub/a"]);
    for (code, files) in [
        (
            "const fs = require(\"fs\"); const p = \"a\"; fs.writeFileSync(p, fs.readFileSync(\"no\"))",
            vec!["a"],
        ),
        (
            "let s = t.replace(/\"/g, \"\"); fs.appendFileSync(path.join(\"d\", \"a\"), s)",
            vec!["d/a"],
        ),
        (
            "// fs.unlinkSync(\"no\")\nrequire(\"fs\").unlinkSync(`a`)",
            vec!["a"],
        ),
    ] {
        names(&format!("node -e '{code}'"), &files);
    }
}

#[test]
fn a_script_that_builds_a_path_says_that_something_is_not_named() {
    for (code, files) in [
        ("for n in range(3):\n    open(f'out/{n}', 'w')", vec![]),
        ("for p in ['a', 'b']:\n    open(p, 'w')", vec![]),
        ("p = 'a'\nfor p in ps: open(p, 'w')", vec![]),
        ("p = 'a'\ndef f(p):\n    open(p, 'w')\nf('b')", vec![]),
        ("p = 'a'\nif x:\n    p = 'b'\nopen(p, 'w')", vec![]),
        ("p = 'a'\nif x: p = 'b'\nopen(p, 'w')", vec![]),
        ("p = 'a'\np += 'b'\nopen(p, 'w')", vec![]),
        ("p, q = 'a', 'b'\nopen(q, 'w')", vec![]),
        ("open(sys.argv[1], 'w')\nopen('a', 'w')", vec!["a"]),
        ("open('a%s' % n, 'w')", vec![]),
        ("Path(x).write_text('y')", vec![]),
        ("Path('a').with_suffix('.b').write_text('y')", vec![]),
        ("os.chdir(d)\nopen('a', 'w')\nopen('/a', 'w')", vec!["/a"]),
        ("s = 'left open\nopen('a', 'w')", vec!["a"]),
    ] {
        names_some_of(&python(code), &files);
    }
    for code in [
        "for (const p of ps) fs.writeFileSync(p, \"x\")",
        "const p = \"a\"; ps.forEach(p => fs.writeFileSync(p, \"x\"))",
        "const p = \"a\"; ps.forEach((p, n) => fs.writeFileSync(p, \"x\"))",
        "fs.writeFileSync(`${d}/a`, \"x\")",
    ] {
        names_some_of(&format!("node -e '{code}'"), &[]);
    }
}

#[test]
fn a_path_changed_after_the_write_in_a_block_that_runs_again_is_not_the_only_one() {
    for (code, files) in [
        (
            "p = 'a'\nfor n in ns:\n    open(p, 'w')\n    p = p + n",
            vec!["a"],
        ),
        (
            "p = 'a'\nwhile x:\n    if y:\n        open(p, 'w')\n\n    p += 'b'",
            vec!["a"],
        ),
        ("p = 'a'\nfor n in ns: open(p, 'w'); p = n", vec!["a"]),
        (
            "p = 'a'\nwhile x:\n    q = p + '.t'\n    open(q, 'w')\n    p = n",
            vec!["a.t"],
        ),
        (
            "p = 'a'\nfor n in ns:\n    shutil.copy('b', p)\n    p = n",
            vec!["a"],
        ),
        (
            "p = 'a'\ndef f():\n    open(p, 'w')\np = 'b'\nf()",
            vec!["a"],
        ),
        ("p = 'a'; [open(p, 'w') for p in ps]", vec![]),
        ("p = 'a'; list(open(p, 'w') for p in ps)", vec![]),
    ] {
        names_some_of(&python(code), &files);
    }
    for (code, files) in [
        (
            "for n in ns:\n    p = 'a'\n    open(p, 'w')\n    p = 'b'",
            vec!["a"],
        ),
        (
            "def f():\n    p = 'a'\n    open(p, 'w')\n    p = 'b'",
            vec!["a"],
        ),
        (
            "p = 'a'\ndef f():\n    open(p, 'w')\ndef g():\n    p = 'b'",
            vec!["a"],
        ),
        (
            "p = 'a'\nfor n in ns:\n    open(p, 'w')\np = 'b'\nopen(p, 'w')",
            vec!["a", "b"],
        ),
    ] {
        names(&python(code), &files);
    }
    for code in [
        "let p = \"a\"; while (x) { fs.writeFileSync(p, \"x\"); p = p + \"b\"; }",
        "let p = \"a\"; do { fs.writeFileSync(p, \"x\"); p += \"b\"; } while (x)",
        "let p = \"a\"; ns.forEach(n => { fs.writeFileSync(p, \"x\"); p = n; })",
        "let p = \"a\"; function f() { fs.writeFileSync(p, \"x\"); } p = \"b\"; f()",
        "let p = \"a\"; for (const n of ns) fs.writeFileSync(p, \"x\"), p = n;",
    ] {
        names_some_of(&format!("node -e '{code}'"), &["a"]);
    }
    for code in [
        "let p = \"a\"; for (; x; p = p + \"b\") { fs.writeFileSync(p, \"x\") }",
        "let p = \"a\"; while ((p = n())) fs.writeFileSync(p, \"x\")",
    ] {
        names_some_of(&format!("node -e '{code}'"), &[]);
    }
    names(
        "node -e 'for (const n of ns) { let p = \"a\"; fs.writeFileSync(p, n); p = \"b\"; }'",
        &["a"],
    );
}

#[test]
fn every_call_known_to_write_has_its_path_read() {
    for call in SCRIPT_WRITES {
        let call = call.trim_end_matches('(');
        let code = match call {
            _ if call.starts_with(".write_") => format!("Path('a'){call}(x)"),
            "shutil.copy" => format!("{call}('no', 'a')"),
            _ => format!("{call}('a', x)"),
        };
        names(&python(&code), &["a"]);
    }
}

#[test]
fn a_command_said_to_write_a_file_names_one_or_says_that_it_cannot() {
    for command in [
        "cat >src/toy/x.py <<'EOF'\nx = 1\nEOF",
        "make &> build.log",
        "sed -E -i.bak 's/a/b/' src/a.py",
        "perl -pi -e 's/a/b/' src/a.py",
        "cp /tmp/a.py src/a.py",
        "git apply fix.patch",
        "patch -p1 < fix.patch",
        "python3 -c \"open('a', mode=\\\"a\\\").write('x')\"",
        "node -e \"require('fs').writeFileSync('a', 'x')\"",
        "ruby -e \"File.write('a', 'x')\"",
    ] {
        assert!(writes_file(command, None), "{command}");
        let (named, something_not_named) = told(command);
        assert!(!named.is_empty() || something_not_named, "{command}");
    }
}

#[test]
fn what_a_command_writes_is_told_apart_by_the_check_in_it() {
    let files = |files: FilesWritten| -> Vec<String> {
        let named = files.named.iter();
        named
            .map(|path| path.strip_prefix(FOLDER).unwrap_or(path))
            .map(|path| path.display().to_string())
            .chain(files.something_not_named.then(|| String::from("?")))
            .collect()
    };
    for (command, before, by_what_it_printed, after) in [
        ("echo x > a", &["a"][..], &[][..], &[][..]),
        ("echo x > a && make check", &["a"], &[], &[]),
        ("make check && echo x > a", &[], &[], &["a"]),
        ("make check; rm a", &[], &[], &["a"]),
        ("make check; > a", &[], &[], &["a"]),
        ("make check; > a; ls", &[], &[], &["a"]),
        ("make check; > a; make check", &["a"], &[], &[]),
        ("> a; make check", &["a"], &[], &[]),
        ("x=1 > a; make check", &["a"], &[], &[]),
        ("> a; make check > b", &["a"], &["b"], &[]),
        ("> a; make check; touch b", &["a"], &[], &["b"]),
        ("{ make check; } > a", &[], &["a"], &[]),
        ("(make check) > a", &[], &["a"], &[]),
        ("(cd sub && make check) > a", &[], &["a"], &[]),
        ("(cd sub && (make check)) >> a", &[], &["a"], &[]),
        ("(make check) > a | tee b", &[], &["a", "b"], &[]),
        ("(make check); > a", &[], &[], &["a"]),
        ("(> a) > b; make check", &["a", "b"], &[], &[]),
        ("(make check) > a; > b", &[], &["a"], &["b"]),
        ("(make check; touch b) > a", &[], &["a"], &["b"]),
        ("make check; (echo x) > a", &[], &[], &["a"]),
        ("make check > a", &[], &["a"], &[]),
        ("make check 2>&1 | tail -5 | tee a", &[], &["a"], &[]),
        ("make check | tee a; touch b", &[], &["a"], &["b"]),
        ("touch a; make check; touch b", &["a"], &[], &["b"]),
        ("make check; touch a; make check", &["a"], &[], &[]),
        ("cd src && touch a && make check", &["src/a"], &[], &[]),
        ("cd src && make check && touch a", &[], &[], &["src/a"]),
        ("f=a; make check; echo x > \"$f\"", &[], &[], &["a"]),
        ("make check; echo x > \"$UNKNOWN\"", &[], &[], &["?"]),
    ] {
        let around = files_written_around(command, Path::new(FOLDER), |ran| {
            ran.program == "make" && ran.args == ["check"]
        });
        assert_eq!(files(around.before), before, "{command}");
        assert_eq!(
            files(around.by_what_it_printed),
            by_what_it_printed,
            "{command}"
        );
        assert_eq!(files(around.after), after, "{command}");
    }
}

#[test]
fn an_unnamed_output_precedes_a_later_check_only_in_a_different_pipeline() {
    for (command, earlier) in [
        (r#"make | tee "$f""#, false),
        (r#"make | tee "$f" | make"#, false),
        (r#"make; make | tee "$f""#, false),
        (r#"make | tee "$f"; make"#, true),
        (r#"make > "$f"; echo x | make"#, true),
        (r#"make > "$f"; make; make"#, true),
    ] {
        let around = files_written_around(command, Path::new(FOLDER), |ran| ran.program == "make");
        assert!(around.by_what_it_printed.something_not_named, "{command}");
        assert_eq!(around.unnamed_in_an_earlier_pipeline, earlier, "{command}");
    }
}

#[test]
fn a_file_removed_and_then_written_on_one_side_of_a_check_is_named_once_and_not_as_removed() {
    let a = || vec![Path::new(FOLDER).join("a")];
    let is_the_check = |ran: &super::super::Ran| ran.program == "make";
    for (command, only_removed) in [
        ("rm a; > a", vec![]),
        ("make; rm a; > a", vec![]),
        ("rm a; make; > a; make", vec![]),
        ("> a; make; rm a; make", vec![]),
        ("rm a; make; rm a; make", a()),
        ("make; rm a", a()),
    ] {
        let around = files_written_around(command, Path::new(FOLDER), is_the_check);
        let mut sides = [around.before, around.after]
            .into_iter()
            .filter(|side| !side.named.is_empty());
        let side = sides.next().unwrap();
        assert_eq!(sides.next(), None, "{command}");
        assert_eq!(side.named, a(), "{command}");
        assert_eq!(side.only_removed, only_removed, "{command}");
    }
    assert_eq!(files_written("rm a; > a", Path::new(FOLDER)).named, a());
}

#[test]
fn what_a_command_shows_and_writes_is_told_in_the_order_it_ran() {
    for (command, expected) in [
        ("cat a && echo x >> a", "cat shows a; echo writes a"),
        (
            r#"echo "$(tail -n +2 a)" > a"#,
            "tail shows a; echo writes a",
        ),
        (
            "echo $(echo $(cat a) > b) `cat b` > c",
            "cat shows a; echo writes b; cat shows b; echo writes c",
        ),
        ("cat a $(> a)", "writes a; cat shows a"),
        ("sed -i s/x/y/ a; cat a", "sed writes a; cat shows a"),
        ("> a; cat a", "writes a; cat shows a"),
        ("cat a; > a", "cat shows a; writes a"),
        ("cat a | tee b", "cat shows a; tee writes b"),
        ("cd src && cat a $b *.c", "cd; cat shows src/a"),
        ("cd - && cat a; rm b", "cd; cat; rm"),
        ("cat \"$PWD/a\"", "cat shows a"),
        ("ssh there cat a", "ssh; cat"),
        ("bash -c 'cat a; rm a'", "bash; cat shows a; rm writes a"),
    ] {
        let below = |files: &[PathBuf]| {
            let files = files.iter().map(|file| file.strip_prefix(FOLDER).unwrap());
            let files: Vec<String> = files.map(|file| file.display().to_string()).collect();
            files.join(" ")
        };
        let steps = everything_ran_with_the_files_it_wrote(command, Path::new(FOLDER));
        let steps: Vec<String> = steps
            .iter()
            .map(|step| {
                let mut words: Vec<String> = Vec::new();
                words.extend(step.ran.as_ref().map(|ran| ran.ran.program.clone()));
                for (does, files) in [("shows", &step.shows), ("writes", &step.wrote.named)] {
                    if !files.is_empty() {
                        words.push(format!("{does} {}", below(files)));
                    }
                }
                words.join(" ")
            })
            .collect();
        assert_eq!(steps.join("; "), expected, "{command}");
    }
}
