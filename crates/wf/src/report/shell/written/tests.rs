use std::path::Path;

use super::super::{SCRIPT_WRITES, writes_file};
use super::{FilesWritten, files_written};

const FOLDER: &str = "/w/-t";

fn told(command: &str) -> (Vec<String>, bool) {
    let FilesWritten {
        named,
        something_not_named,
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
        ("perl -pi -e s/a/b/ x y", vec!["x", "y"]),
        ("perl -0777 -i -pe s/a/b/ x", vec!["x"]),
        ("perl -0pi.old -e s/a/b/ x", vec!["x", "x.old"]),
        ("rm -rf -- a -b", vec!["a", "-b"]),
        ("touch -d yesterday a", vec!["a"]),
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
    ] {
        names_some_of(command, &files);
    }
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
    std::fs::create_dir(checkout.path().join(".git")).unwrap();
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
