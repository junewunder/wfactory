#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use repo_checks::{Check, Does, Kind, Lints, Listing, NotACheck, SaidBy, list};

struct Repo(tempfile::TempDir);

fn git(folder: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "protocol.file.allow=always"])
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

impl Repo {
    fn of(files: &[(&str, &str)]) -> Repo {
        let repo = Repo(tempfile::tempdir().unwrap());
        git(repo.0.path(), &["init", "-q"]);
        for (name, text) in files {
            repo.write(name, text);
        }
        repo
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn list(&self) -> Listing {
        list(self.0.path()).unwrap()
    }
}

fn listed(files: &[(&str, &str)]) -> Listing {
    Repo::of(files).list()
}

#[test]
fn verifying_a_command_finds_only_the_names_in_the_source_it_calls() {
    let repo = Repo::of(&[
        ("package.json", &scripts(&[("lint:js", "exit 1")])),
        (
            "apps/ui/package.json",
            r#"{"name":"frontend","scripts":{"lint":"exit 1"}}"#,
        ),
        ("web/package.json", r#"{"name":"empty"}"#),
        ("tools/Makefile", "build:\n\texit 1\n"),
        ("justfile", "alias c := check\ncheck arg:\n    exit 1\n"),
        (
            ".cargo/config.toml",
            "[alias]\nxtask = 'run --package xtask --'\n",
        ),
        ("tools/Cargo.toml", "[package]\nname = 'xtask'\n"),
        ("scripts/test.py", "exit(1)"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    let verify = |text: &str| {
        let words: Vec<_> = text.split_whitespace().map(str::to_owned).collect();
        known.verify(&words)
    };
    for text in [
        "npm run lint:js",
        "pnpm --filter frontend lint",
        "npm --workspace frontend run lint",
        "yarn workspace frontend run lint",
        "make -C tools build",
        "just c argument",
        "cargo test -p xtask -- -p unrelated",
        "cargo xtask check",
        "python3 -u scripts/test.py",
        "./scripts/test.py",
    ] {
        assert_eq!(verify(text), Some(vec![]), "{text}");
    }
    for (text, wanted) in [
        ("npm run lint", "lint:js"),
        ("npm --prefix moved run lint:js", "moved"),
        ("pnpm --filter web test", "no package \"web\""),
        ("pnpm --filter empty test", "no package script \"test\""),
        ("just fmt", "fmt"),
        ("make -C tools build old", "old"),
        ("cargo test -p xtask --package=gone", "gone"),
        ("sh scripts/gone.sh", "scripts/gone.sh"),
        ("node gone.js", "gone.js"),
        ("./scripts/gone", "scripts/gone"),
    ] {
        let findings = verify(text).unwrap();
        assert_eq!(findings.len(), 1, "{text}: {findings:?}");
        assert!(findings[0].contains(wanted), "{text}: {findings:?}");
    }
    let shell = ["sh", "-c", "npm run lint"].map(str::to_owned);
    assert_eq!(known.verify(&shell), verify("npm run lint"));
    for text in [
        "cargo xtask dist -p linux",
        "cargo xtask build --package deb",
        "cargo xtask dist --exclude=linux",
    ] {
        assert_eq!(verify(text), None, "{text}");
    }
}

fn verify(known: &repo_checks::References, text: &str) -> Option<Vec<String>> {
    known.verify(
        &text
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
}

#[test]
fn package_managers_can_run_programs_and_files_only_after_selecting_a_package() {
    let repo = Repo::of(&[
        ("package.json", &scripts(&[("lint:js", "exit 1")])),
        (
            "apps/ui/package.json",
            r#"{"name":"frontend","scripts":{"lint":"exit 1"}}"#,
        ),
        (
            "apps/web/package.json",
            r#"{"name":"@acme/web","scripts":{"test":"exit 1"}}"#,
        ),
        ("apps/one/package.json", r#"{"name":"@one/shared"}"#),
        ("apps/two/package.json", r#"{"name":"@two/shared"}"#),
        ("apps/other/package.json", &scripts(&[("unit", "exit 1")])),
        ("scripts/test.ts", "process.exit(1)"),
        ("scripts/gen.js", "process.exit(1)"),
        ("apps/ui/test.ts", "process.exit(1)"),
        ("apps/web/scripts/gen.ts", "process.exit(1)"),
        ("apps/web/gen.js", "process.exit(1)"),
        ("server.js", "process.exit(1)"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "pnpm tsc --noEmit",
        "yarn eslint .",
        "yarn run jest",
        "pnpm --filter frontend vitest",
        "bun run jest",
        "pnpm --filter shared test",
        "pnpm --filter shared exec node server.js",
        "npm -w apps run test",
        "npm --workspace=apps/ run test",
    ] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
    for text in [
        "pnpm --filter web test",
        "pnpm -r --filter web test",
        "pnpm --filter web -r test",
        "pnpm -C apps/ui -r --filter ../web test",
        "pnpm --filter . run lint:js",
        "pnpm -C apps/web --filter . test",
        "pnpm -C apps/ui --filter ../web test",
        "env -C apps/ui pnpm --filter ../web test",
        "env -C apps pnpm --filter .. run lint:js",
        "pnpm --filter web exec tsx scripts/gen.ts",
        "pnpm -C apps/web exec node gen.js",
        "yarn --cwd apps/web exec node gen.js",
        "pnpm -C apps/ui --filter ../web exec node gen.js",
        "npm -w apps/web exec -- node gen.js",
        "pnpm exec node scripts/gen.js --prefix out",
        "yarn exec node scripts/gen.js --cwd web",
        "pnpm dlx node scripts/gen.js --cwd=out",
        "bun x node scripts/gen.js --prefix out",
        "pnpm exec --cwd apps/web node gen.js --prefix out",
        "npm exec --prefix apps/web -- node scripts/gen.js --prefix out",
        "npm exec node scripts/gen.js --prefix apps/web",
        "npm --prefix apps/web exec -- node scripts/gen.js",
        "npx --prefix apps/web node scripts/gen.js --prefix out",
        "npx -C apps/web node scripts/gen.js",
        "env -C apps/web npx --prefix .. node gen.js",
        "npm --prefix apps exec -w web -- node gen.js",
        "pnpm --filter ./apps/ui/ lint",
        "npm -w apps/ui/ run lint",
        "pnpm --filter ./apps/other/ run unit",
        "npm -w apps/other run unit",
        "bun run scripts/test.ts",
        "bun --cwd apps/ui run test.ts",
        "yarn run lint:js",
    ] {
        assert_eq!(verify(&known, text), Some(vec![]), "{text}");
    }
    for (text, wanted) in [
        ("pnpm --filter gone vitest", "no package \"gone\""),
        ("pnpm -r --filter gone test", "no package \"gone\""),
        ("pnpm --filter gone -r test", "no package \"gone\""),
        (
            "pnpm --filter gone exec node server.js",
            "no package \"gone\"",
        ),
        ("pnpm --filter web exec node server.js", "no script file"),
        ("pnpm -C apps/web exec node server.js", "no script file"),
        ("yarn --cwd apps/web exec node server.js", "no script file"),
        ("npx --prefix apps/web node gen.js", "no script file"),
        (
            "npm exec --prefix apps/web -- node gen.js",
            "no script file",
        ),
        (
            "npm --prefix apps/web exec -- node gen.js",
            "no script file",
        ),
        ("pnpm run lint", "lint:js"),
        ("npm run lint", "lint:js"),
        ("pnpm test", "no package script"),
        ("yarn test", "no package script"),
        ("bun run scripts/gone.ts", "no script file"),
    ] {
        let findings = verify(&known, text).unwrap();
        assert!(findings[0].contains(wanted), "{text}: {findings:?}");
    }
}

#[test]
fn a_filter_selects_the_named_package_even_when_recursive_or_in_an_unknown_folder() {
    let listing = listed(&[
        (
            "package.json",
            &scripts(&[
                ("recursive", "pnpm -r --filter web test"),
                ("later", "pnpm --filter web -r test"),
                ("relative", "pnpm -C apps/other -r --filter ../ui test"),
                ("unknown", r#"cd "$ROOT" && pnpm --filter web test"#),
                ("npm", r#"cd "$ROOT" && npm -w web test"#),
                ("yarn", r#"cd "$ROOT" && yarn workspace web test"#),
                ("test:path", r#"cd "$ROOT" && pnpm --filter ./apps/ui test"#),
            ]),
        ),
        (
            "apps/ui/package.json",
            r#"{"name":"web","scripts":{"test":"vitest"}}"#,
        ),
        ("apps/other/package.json", &scripts(&[("test", "vitest")])),
    ]);
    for name in ["recursive", "later", "relative", "unknown", "npm", "yarn"] {
        let command = format!("npm run {name}");
        assert_eq!(
            calls(check(&listing, &command, ".")),
            [("npm run test", "apps/ui")],
            "{command}"
        );
    }
    assert!(calls(check(&listing, "npm run test:path", ".")).is_empty());
}

#[test]
fn optional_scripts_can_be_absent_but_the_selected_package_must_exist() {
    let repo = Repo::of(&[("package.json", &scripts(&[("test", "exit 1")]))]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "npm run build --if-present",
        "npm run --if-present lint",
        "pnpm run --if-present lint",
        "pnpm@9 run --if-present lint",
        "pnpm --if-present run lint",
    ] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
    assert_eq!(verify(&known, "npm run test --if-present"), Some(vec![]));
    for text in [
        "npm run lint -- --if-present",
        "npm run lint --if-present=false",
        "pnpm --filter gone run --if-present lint",
    ] {
        assert_eq!(verify(&known, text).unwrap().len(), 1, "{text}");
    }
}

#[test]
fn installed_built_and_ignored_programs_are_not_judged_before_or_after_installation() {
    let repo = Repo::of(&[(".gitignore", "generated/\n*.local\n")]);
    let paths = [
        "./node_modules/.bin/eslint",
        ".venv/bin/pytest",
        "target/release/tool",
        "generated/tool",
        "tools/test.local",
    ];
    for installed in [false, true] {
        if installed {
            for path in paths {
                repo.write(path, "exit 1");
            }
        }
        let known = repo_checks::References::of(repo.0.path()).unwrap();
        for path in paths {
            assert_eq!(
                verify(&known, &format!("{path} .")),
                None,
                "{path}, installed={installed}"
            );
        }
        assert_eq!(verify(&known, "sh generated/tool"), None);
    }
}

#[test]
fn verification_leaves_build_folders_and_files_unjudged_before_and_after_a_build() {
    let repo = Repo::of(&[(".gitignore", "build/\ndist/\nlocal.mk\n")]);
    for built in [false, true] {
        if built {
            repo.write("build/Makefile", "test:\n\ttrue\n");
            repo.write("build/justfile", "test:\n    true\n");
            repo.write("dist/package.json", &scripts(&[("x", "true")]));
            repo.write("local.mk", "test:\n\ttrue\n");
        }
        let known = repo_checks::References::of(repo.0.path()).unwrap();
        for text in [
            "make -C build",
            "make -C build test",
            "make -f build/Makefile test",
            "make -f local.mk test",
            "just -d build test",
            "npm --prefix dist run x",
            "pnpm --filter ./dist run x",
            "npm -w dist run x",
            "make -C target/debug test",
            "make -f node_modules/lib/Makefile test",
        ] {
            assert_eq!(verify(&known, text), None, "{text}, built={built}");
        }
        for (text, missing) in [
            ("make -C gone test", "no folder"),
            ("make -f gone/Makefile test", "no file"),
        ] {
            assert!(verify(&known, text).unwrap()[0].contains(missing), "{text}");
        }
    }
}

#[test]
fn verify_reads_sources_even_when_the_listing_leaves_their_project_out() {
    let repo = Repo::of(&[
        (
            ".gitattributes",
            "vendor/** linguist-vendored\ngen/** linguist-generated\n",
        ),
        ("vendor/lib/Makefile", "test:\n\ttrue\n"),
        (
            "vendor/lib/package.json",
            r#"{"name":"lib","scripts":{"build":"true"}}"#,
        ),
        ("vendor/lib/Cargo.toml", "[package]\nname = 'lib'\n"),
        ("gen/justfile", "test:\n    true\n"),
        ("other/LICENSE", ""),
        ("other/README.md", ""),
        ("other/.github/workflows/check.yml", ""),
        ("other/Makefile", "test:\n\ttrue\n"),
    ]);
    git(repo.0.path(), &["add", "."]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "make -C vendor/lib test",
        "npm --prefix vendor/lib run build",
        "pnpm --filter lib run build",
        "cargo test -p lib",
        "just -d gen test",
        "make -C other test",
    ] {
        assert_eq!(verify(&known, text), Some(vec![]), "{text}");
    }
    for text in [
        "make -C vendor/lib gone",
        "pnpm --filter gone test",
        "cargo test -p gone",
    ] {
        assert_eq!(verify(&known, text).unwrap().len(), 1, "{text}");
    }
}

#[test]
fn verify_cannot_see_inside_a_submodule_even_when_it_is_checked_out() {
    let other = Repo::of(&[
        ("Makefile", "test:\n\ttrue\n"),
        (
            "package.json",
            r#"{"name":"lib","scripts":{"build":"true"}}"#,
        ),
        ("Cargo.toml", "[package]\nname = 'lib'\n"),
        ("scripts/test.sh", "true"),
    ]);
    git(other.0.path(), &["add", "."]);
    git(other.0.path(), &["commit", "-qm", "one"]);
    let repo = Repo::of(&[("Cargo.toml", "[package]\nname = 'root'\n")]);
    let top = repo.0.path();
    git(
        top,
        &[
            "submodule",
            "--quiet",
            "add",
            other.0.path().to_str().unwrap(),
            "third_party/lib",
        ],
    );
    for present in [true, false] {
        if !present {
            git(
                top,
                &[
                    "submodule",
                    "--quiet",
                    "deinit",
                    "-f",
                    "--",
                    "third_party/lib",
                ],
            );
        }
        let known = repo_checks::References::of(top).unwrap();
        for text in [
            "make -C third_party/lib test",
            "make -f third_party/lib/Makefile test",
            "npm --prefix third_party/lib run build",
            "pnpm --filter ./third_party/lib run build",
            "pnpm --filter lib run build",
            "cargo test -p lib",
            "sh third_party/lib/scripts/test.sh",
        ] {
            assert_eq!(verify(&known, text), None, "{text}, present={present}");
        }
        assert_eq!(verify(&known, "cargo test -p root"), Some(vec![]));
        assert_eq!(
            verify(&known, "make -C third_party/library test")
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn make_may_supply_a_target_from_a_pattern_an_expansion_or_an_include() {
    let repo = Repo::of(&[
        (
            "Makefile",
            "build/%.js: src/%.ts\n\tcp $< $@\n%.o: %.c\n\tcc $<\n",
        ),
        ("vars/Makefile", "$(TARGET):\n\texit 1\n"),
        ("func/Makefile", "$(addprefix check-,a b):\n\texit 1\n"),
        ("dynamic/Makefile", "include $(RULES)\n"),
        ("absent/Makefile", "include generated.mk\n"),
        ("optional/Makefile", "-include generated.mk\n"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "make build/app.js",
        "make build/app.o",
        "make -C vars check",
        "make -C func check-a",
        "make -C dynamic check",
        "make -C absent check",
        "make -C optional check",
    ] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
    assert_eq!(verify(&known, "make gone").unwrap().len(), 1);
}

#[test]
fn script_arguments_can_be_directories_or_completed_names_and_some_are_not_files() {
    let repo = Repo::of(&[
        ("tools/pkg/__main__.py", "exit(1)"),
        ("package.json", r#"{"main":"./server"}"#),
        ("server.js", "process.exit(1)"),
        ("app/index.js", "process.exit(1)"),
        ("data/index.json", "{}"),
        ("native/index.node", ""),
        ("cli/package.json", r#"{"main":"bin"}"#),
        ("cli/bin/index.js", "process.exit(1)"),
        ("src/index.ts", "process.exit(1)"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "python3 tools/pkg",
        "node .",
        "node app",
        "node server",
        "node data",
        "node native",
        "node cli",
        "tsx src/index",
        "ts-node src/index",
        "bun run src/index",
        "tsx src",
    ] {
        assert_eq!(verify(&known, text), Some(vec![]), "{text}");
    }
    for text in [
        "node --run lint",
        "node --inspect-port 9229 server",
        "tsx watch src/index.ts",
        "ts-node src/unknown",
        "bun run src/unknown",
        "ruby -S rspec",
    ] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
}

#[test]
fn script_directories_without_an_entry_file_are_not_judged() {
    let repo = Repo::of(&[
        ("tools/pkg/helper.py", "exit(1)"),
        ("app/renamed.js", "process.exit(1)"),
        ("cli/package.json", r#"{"main":"gone.js"}"#),
        ("src/helper.ts", "process.exit(1)"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "node .",
        "python3 .",
        "node app",
        "node cli",
        "python3 tools/pkg",
        "tsx src",
    ] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
}

#[test]
fn cargo_can_name_a_package_by_id_or_select_a_dependency() {
    let repo = Repo::of(&[
        (
            "tools/Cargo.toml",
            "[package]\nname = 'xtask'\nversion = '0.1.0'\n[dependencies]\nother = { package = 'renamed', version = '1' }\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n[[package]]\nname = 'serde'\nversion = '1.0.0'\n",
        ),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "cargo test -p xtask@0.1.0",
        "cargo build -p serde",
        "cargo tree -p serde",
        "cargo tree -p renamed",
        "cargo test --workspace --exclude xtask@0.1",
        "cargo tree --package registry+https://example.org/index#serde@1.0.0",
        &format!(
            "cargo test -p path+file://{}/tools",
            repo.0.path().display()
        ),
    ] {
        assert_eq!(verify(&known, text), Some(vec![]), "{text}");
    }
    assert_eq!(verify(&known, "cargo test -p path+file:///unknown"), None);
    assert_eq!(verify(&known, "cargo test -p gone@1").unwrap().len(), 1);
}

#[test]
fn wrappers_change_the_directory_for_the_command_inside() {
    let repo = Repo::of(&[
        ("package.json", &scripts(&[("root", "exit 1")])),
        (
            "web/package.json",
            &scripts(&[("lint", "exit 1"), ("test", "exit 1")]),
        ),
        ("web/parent.ts", ""),
        ("web/src/main.js", ""),
        ("web/empty/package.json", "{}"),
        ("web/empty/src/main.js", ""),
        ("justfile", "import 'commands.just'\n"),
        ("commands.just", "lint:\n"),
        ("web/empty/justfile", "test:\n"),
        ("broken/justfile", "invalid recipe\n"),
        ("broken/src/main.js", ""),
        ("tools/gen.py", "exit(1)"),
        ("root.py", "exit(1)"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "env -C web npm run lint",
        "env -C web/src npm run lint",
        "env -C web/src yarn run lint",
        "env -C web/src bun run ./main.js",
        "env -C web/empty/src just test",
        "env --chdir=web npm run lint",
        "sudo -D web npm run lint",
        "uv run --directory tools python gen.py",
        "uv --directory tools run python gen.py",
        "poetry -C tools run python gen.py",
        "env -C web env -C ../tools python gen.py",
    ] {
        assert_eq!(verify(&known, text), Some(vec![]), "{text}");
    }
    for text in [
        "env -C web npm run root",
        "env -C web/src npm run root",
        "env -C web/src bun run ./parent.ts",
        "env -C web/empty/src npm run lint",
        "env -C web/empty/src just lint",
        "npm --prefix web/src run lint",
        "pnpm -C web/src run lint",
        "yarn --cwd web/src test",
        "uv run --directory tools python root.py",
    ] {
        assert_eq!(verify(&known, text).unwrap().len(), 1, "{text}");
    }
    for text in ["env -C web just lint", "env -C broken/src just lint"] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
}

#[test]
fn dynamic_commands_and_scripts_in_unreadable_files_are_not_judged() {
    let repo = Repo::of(&[("package.json", "{")]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for words in [
        vec!["npm", "run", "lint"],
        vec!["sh", "-c", "make check | cat"],
        vec!["sh", "-c", "just $recipe"],
        vec!["cargo", "test", "-p", "{package}"],
        vec!["pnpm", "--filter", "apps/*", "test"],
        vec!["unknown-tool"],
    ] {
        let given: Vec<String> = words.iter().copied().map(str::to_owned).collect();
        assert_eq!(known.verify(&given), None, "{words:?}");
    }
}

fn scripts(scripts: &[(&str, &str)]) -> String {
    let scripts: serde_json::Map<String, serde_json::Value> = scripts
        .iter()
        .map(|(name, text)| (String::from(*name), (*text).into()))
        .collect();
    serde_json::json!({ "scripts": scripts }).to_string()
}

fn check<'a>(listing: &'a Listing, command: &str, directory: &str) -> &'a Check {
    listing
        .checks
        .iter()
        .find(|check| check.script.command == command && check.script.directory == directory)
        .unwrap_or_else(|| panic!("no check {command} in {directory}: {listing:#?}"))
}

fn not_a_check<'a>(listing: &'a Listing, command: &str) -> &'a NotACheck {
    listing
        .not_checks
        .iter()
        .find(|not| not.script.command == command)
        .unwrap_or_else(|| panic!("{command} is not listed apart: {listing:#?}"))
}

fn calls(check: &Check) -> Vec<(&str, &str)> {
    check
        .script
        .calls
        .iter()
        .map(|called| (called.command.as_str(), called.directory.as_str()))
        .collect()
}

#[test]
fn every_source_gives_its_checks_with_their_file_and_directory_nested_packages_included() {
    let listing = listed(&[
        ("package.json", &scripts(&[("lint", "eslint .")])),
        (
            "packages/ui/package.json",
            &scripts(&[("check", "tsc --noEmit")]),
        ),
        ("Makefile", "test:\n\tgo test ./...\n"),
        ("tools/Makefile", ".PHONY: fmt\nfmt:\n\tgofmt -l .\n"),
        ("justfile", "build:\n    cargo build\n"),
        ("web/justfile", "verify:\n    vitest run\n"),
        (".cargo/config.toml", "[alias]\nlints = \"clippy --all\"\n"),
        (
            "sub/.cargo/config.toml",
            "[alias]\nt = [\"test\", \"-q\"]\n",
        ),
        ("pyproject.toml", "[tool.ruff]\nline-length = 90\n"),
        (
            "py/pyproject.toml",
            "[tool.mypy]\nstrict = true\n[tool.pytest.ini_options]\n",
        ),
        ("py/uv.lock", ""),
    ]);
    let mut rows: Vec<(&str, &str, &str, Kind, SaidBy)> = listing
        .checks
        .iter()
        .map(|check| {
            (
                check.script.file.as_str(),
                check.script.command.as_str(),
                check.script.directory.as_str(),
                check.kind,
                check.from.as_ref().unwrap().by,
            )
        })
        .collect();
    rows.sort_by_key(|row| (row.0, row.1));
    use Kind::{Build, Format, Lint, Tests, Types};
    use SaidBy::{Name, Tools};
    assert_eq!(
        rows,
        [
            (".cargo/config.toml", "cargo lints", ".", Lint, Name),
            ("Makefile", "make test", ".", Tests, Name),
            ("justfile", "just build", ".", Build, Name),
            ("package.json", "npm run lint", ".", Lint, Name),
            (
                "packages/ui/package.json",
                "npm run check",
                "packages/ui",
                Types,
                Tools
            ),
            ("py/pyproject.toml", "uv run mypy .", "py", Types, Tools),
            ("py/pyproject.toml", "uv run pytest", "py", Tests, Tools),
            ("pyproject.toml", "ruff check .", ".", Lint, Tools),
            ("sub/.cargo/config.toml", "cargo t", "sub", Tests, Tools),
            ("tools/Makefile", "make fmt", "tools", Format, Name),
            ("web/justfile", "just verify", "web", Tests, Tools),
        ]
    );
    assert_eq!((listing.not_checks, listing.not_read), (vec![], vec![]));
}

#[test]
fn a_script_that_acts_on_the_world_is_not_a_check_whatever_its_name() {
    let table = [
        (
            "check:deploy",
            "npm run lint && git push origin main",
            Does::Publishes,
        ),
        ("check:site", "aws s3 sync dist s3://example", Does::Deploys),
        ("test", "npm ci && jest", Does::Installs),
        (
            "lint:all",
            "bash -c 'cd web && npm publish'",
            Does::Publishes,
        ),
        ("types", "vite --port 3000", Does::StartsAServer),
        (
            "check:infra",
            "FOO=1 npx -y cross-env A=b ./scripts/deploy.sh",
            Does::Deploys,
        ),
        ("test:image", "docker build --push .", Does::Publishes),
        (
            "check:x",
            "concurrently \"tsc\" \"kubectl -n x apply -f y\"",
            Does::Deploys,
        ),
        ("check:deep", "npm run check:deeper", Does::Publishes),
        ("check:deeper", "pnpm publish", Does::Publishes),
        ("check:api", "node server.js", Does::StartsAServer),
        ("check:deploy2", "cargo xtask deploy", Does::Deploys),
        ("check:a1", "npm-run-all -p ship tsc", Does::Deploys),
        ("check:a2", "run-p -c ship lint", Does::Deploys),
        ("check:a3", "run-p -r ship lint", Does::Deploys),
        ("check:a4", "run-s -n ship lint", Does::Deploys),
        (
            "check:a5",
            "concurrently -r \"git push\" tsc",
            Does::Publishes,
        ),
        ("check:a6", "make -r ship", Does::Deploys),
        ("ship", "aws s3 sync a b", Does::Deploys),
        (
            "check:b1",
            "bash scripts/deploy.sh -c staging",
            Does::Deploys,
        ),
        ("check:b2", "sh deploy.sh --sync", Does::Deploys),
        (
            "check:b3",
            "bash -euo pipefail -c 'npm publish'",
            Does::Publishes,
        ),
        ("check:c1", "flask --app app run", Does::StartsAServer),
        (
            "check:c2",
            "docker compose --env-file .env up",
            Does::StartsAServer,
        ),
        (
            "check:c3",
            "kubectl --kubeconfig k apply -f x",
            Does::Deploys,
        ),
        (
            "check:c4",
            "wrangler --env production deploy",
            Does::Deploys,
        ),
        ("check:c5", "firebase -P prod deploy", Does::Deploys),
        (
            "check:c6",
            "python -u -m flask --app app run",
            Does::StartsAServer,
        ),
        ("check:d1", "make -C infra", Does::Deploys),
        ("check:d2", "cd infra && make -j 4 > log", Does::Deploys),
        ("check:d3", "make -f infra/Makefile", Does::Deploys),
        ("check:d4", "cd infra && just", Does::Deploys),
        ("check:d5", "make -C goal", Does::Publishes),
        ("check:d6", "cd goal && just", Does::Publishes),
        (
            "check:e1",
            "sudo -u www rsync -a dist host:/srv",
            Does::Deploys,
        ),
        ("check:e2", "env -u CI npm publish", Does::Publishes),
        ("check:e3", "timeout -k 5 60 npm publish", Does::Publishes),
        ("check:e4", "cross-env-shell \"git push\"", Does::Publishes),
        (
            "check:e5",
            "cross-env-shell A=b \"tsc && rsync a b\"",
            Does::Deploys,
        ),
        ("check:e6", "npx -c 'tsc && rsync a b'", Does::Deploys),
        (
            "check:e7",
            "uv --directory api run --with x flask run",
            Does::StartsAServer,
        ),
        (
            "check:f1",
            "kubectl apply --dry-run=none -f x",
            Does::Deploys,
        ),
        ("check:f2", "npm publish --dry-run=false", Does::Publishes),
        (
            "check:f3",
            "npm run ship -- --dry-run && npm run ship",
            Does::Deploys,
        ),
        ("check:f4", "npm run ship --dry-run", Does::Deploys),
        ("check:f5", "npm -w x run ship --dry-run", Does::Deploys),
        ("check:g1", "vercel dev", Does::StartsAServer),
        ("check:g2", "vercel --prod", Does::Deploys),
        ("check:g3", "turbo site", Does::Publishes),
        ("check:h1", "node server.js -c x", Does::StartsAServer),
        ("check:h2", "ruby deploy.rb -c staging", Does::Deploys),
        ("check:h3", "php deploy.php -l", Does::Deploys),
        ("check:h4", "node scripts/deploy.js --test", Does::Deploys),
        ("check:h5", "perl -Mstrict deploy.pl", Does::Deploys),
        ("check:i1", "make -Oline ship", Does::Deploys),
        ("check:i2", "make -j4 -Onone ship", Does::Deploys),
        (
            "check:j1",
            "nx run-many --parallel --target=site",
            Does::Publishes,
        ),
        ("check:k1", "fab --verbose deploy", Does::Deploys),
        ("check:k2", "fab -v deploy", Does::Deploys),
        ("check:k3", "fab -H host deploy", Does::Deploys),
        ("release", "node x.js", Does::Publishes),
        ("start", "node index.js", Does::StartsAServer),
    ];
    let pairs: Vec<(&str, &str)> = table.iter().map(|(name, text, _)| (*name, *text)).collect();
    let mut all = pairs.clone();
    all.push(("lint", "eslint ."));
    let listing = listed(&[
        ("package.json", &scripts(&all)),
        (
            ".cargo/config.toml",
            "[alias]\nxtask = \"run -p xtask --\"\n",
        ),
        ("infra/Makefile", "up:\n\tterraform apply\ntest:\n\tctest\n"),
        (
            "infra/justfile",
            "up:\n    terraform apply\ntest:\n    ctest\n",
        ),
        (
            "goal/Makefile",
            ".DEFAULT_GOAL := up\ntest:\n\tctest\nup:\n\tgit push\n",
        ),
        (
            "goal/justfile",
            "test:\n    ctest\n[default]\nup:\n    git push\n",
        ),
        (
            "packages/a/package.json",
            &scripts(&[("site", "npm publish")]),
        ),
    ]);
    for (name, _, does) in table {
        let not = not_a_check(&listing, &format!("npm run {name}"));
        assert_eq!(not.does, does, "{not:?}");
    }
    let said = |command| {
        let from = &not_a_check(&listing, command).from;
        (from.by, from.words.join(", "))
    };
    assert_eq!(
        said("npm run check:deploy"),
        (SaidBy::Tools, String::from("git push"))
    );
    assert_eq!(
        said("npm run check:deep"),
        (
            SaidBy::Calls,
            String::from("npm run check:deeper, pnpm publish")
        )
    );
    assert_eq!(
        said("npm run release"),
        (SaidBy::Name, String::from("release"))
    );
    let checks: Vec<&str> = listing
        .checks
        .iter()
        .map(|check| check.script.command.as_str())
        .collect();
    assert_eq!(
        checks,
        [
            "npm run lint",
            "make test",
            "make test",
            "just test",
            "just test",
            "cargo xtask"
        ]
    );
}

#[test]
fn a_check_that_only_names_an_act_stays_a_check() {
    let names = [
        ("test:deploy", "jest deploy/"),
        ("build:release", "cargo build --release"),
        ("check:publish", "npm publish --dry-run"),
        ("lint:push", "echo 'git push' && eslint publish"),
        ("build:server", "node build.js"),
        ("check:release", "npm run build:release -- --dry-run"),
        ("check:make", "make -n deploy"),
        ("check:sync", "rsync -avn a b"),
        (
            "check:syntax",
            "bash -n deploy.sh && node --check deploy.js",
        ),
        ("build", "vercel build"),
        ("build:token", "vercel --token x build"),
        ("check:docker", "docker --debug build push"),
        ("check:alias", "tsc-alias -p tsconfig.release.json"),
        ("check:alias2", "tsc-alias --tsconfig tsconfig.release.json"),
        ("check:net", "dotnet run -c Release"),
        ("check:net2", "dotnet run --configuration release"),
        ("check:node", "node build.js -c release"),
        (
            "check:xcode",
            "xcodebuild -scheme App -configuration Release test",
        ),
        ("check:perl", "perl -Mstrict -c deploy.pl"),
        ("check:which", "which release-it && command -V yarn"),
        ("check:just", "command -v just >/dev/null && eslint ."),
        ("check:has-make", "if command -v make; then eslint .; fi"),
        ("both", "concurrently --names lint,deploy tsc 'eslint .'"),
    ];
    let listing = listed(&[
        ("package.json", &scripts(&names)),
        ("justfile", "up:\n    git push\n"),
        ("Makefile", "up:\n\tgit push\n"),
    ]);
    let apart: Vec<&str> = listing
        .not_checks
        .iter()
        .map(|not| not.script.command.as_str())
        .collect();
    assert_eq!(apart, ["make up", "just up"]);
    assert_eq!(listing.checks.len(), names.len());
    for asks in ["npm run check:just", "npm run check:has-make"] {
        let asks = check(&listing, asks, ".");
        assert_eq!(calls(asks), []);
        assert_eq!(asks.kind, Kind::Lint);
    }
}

#[test]
fn a_script_that_calls_others_is_listed_once_with_what_it_calls() {
    let root = scripts(&[
        (
            "check",
            "npm run lint && npm run types && make -C native test",
        ),
        ("lint", "eslint ."),
        ("prelint", "npm run types"),
        ("types", "tsc"),
        ("all", "npm-run-all lint:*"),
        ("lint:a", "eslint a"),
        ("lint:b", "oxlint b"),
        ("each", "turbo run unit"),
        ("one", "cd packages/a && npm run unit"),
        ("ring", "npm run round"),
        ("round", "npm run ring"),
        ("bench", "node bench.js"),
        ("prebench", "tsup"),
        ("mixed", "eslint . && npm run types"),
        ("flags", "npm-run-all -p lint types"),
        ("short", "turbo lint unit --filter x"),
        ("many", "nx run-many --parallel --target=unit"),
        ("scripted", "node scripts/format.js --check"),
        ("native", "make -C native"),
        ("bare", "just"),
        ("told", "just --list"),
        ("silent", "npm --loglevel silent run lint"),
        ("publish", "npm publish"),
        ("rehearse", "npm run publish -- --dry-run"),
    ]);
    let listing = listed(&[
        ("package.json", &root),
        ("packages/a/package.json", &scripts(&[("unit", "vitest")])),
        ("packages/b/package.json", &scripts(&[("unit", "vitest")])),
        (
            "native/Makefile",
            "test: lib\n\tctest\nverify: lib\n\tctest\nlib:\n\tninja\n",
        ),
        (
            "justfile",
            "alias l := lint\nci: lint (unit \"x\") && later\n    just l\nlint:\n    npm run lint\nunit name:\n    cargo test {{name}}\nlater:\n",
        ),
    ]);
    let count = |command: &str, directory: &str| {
        let is_it =
            |check: &&Check| check.script.command == command && check.script.directory == directory;
        listing.checks.iter().filter(is_it).count()
    };
    assert_eq!(count("npm run check", "."), 1);
    assert_eq!(count("npm run lint", "."), 1);
    let of = |command| calls(check(&listing, command, "."));
    assert_eq!(
        of("npm run check"),
        [
            ("npm run lint", "."),
            ("npm run types", "."),
            ("make test", "native")
        ]
    );
    assert_eq!(of("npm run lint"), [("npm run prelint", ".")]);
    assert_eq!(
        of("npm run all"),
        [("npm run lint:a", "."), ("npm run lint:b", ".")]
    );
    assert_eq!(
        of("npm run each"),
        [
            ("npm run unit", "packages/a"),
            ("npm run unit", "packages/b")
        ]
    );
    assert_eq!(
        of("npm run flags"),
        [("npm run lint", "."), ("npm run types", ".")]
    );
    assert_eq!(
        of("npm run short"),
        [
            ("npm run lint", "."),
            ("npm run unit", "packages/a"),
            ("npm run unit", "packages/b")
        ]
    );
    assert_eq!(of("npm run many"), of("npm run each"));
    assert_eq!(of("npm run native"), [("make test", "native")]);
    assert_eq!(of("npm run bare"), [("just ci", ".")]);
    assert_eq!(of("npm run told"), []);
    assert_eq!(of("npm run silent"), [("npm run lint", ".")]);
    assert_eq!(of("npm run rehearse"), [("npm run publish", ".")]);
    assert_eq!(of("npm run one"), [("npm run unit", "packages/a")]);
    assert_eq!(of("npm run ring"), [("npm run round", ".")]);
    assert_eq!(
        of("just ci"),
        [
            ("just lint", "."),
            ("just unit <name>", "."),
            ("just later", ".")
        ]
    );
    assert_eq!(of("just lint"), [("npm run lint", ".")]);
    assert_eq!(
        calls(check(&listing, "make test", "native")),
        [("make lib", "native")]
    );
    let kind = |command| check(&listing, command, ".").kind;
    assert_eq!(kind("npm run check"), Kind::CannotTell);
    assert_eq!(kind("npm run all"), Kind::Lint);
    assert_eq!(kind("npm run each"), Kind::Tests);
    assert_eq!(kind("npm run scripted"), Kind::Format);
    assert_eq!(kind("npm run bench"), Kind::CannotTell);
    assert_eq!(kind("npm run mixed"), Kind::CannotTell);
    assert_eq!(check(&listing, "make verify", "native").kind, Kind::Tests);
    assert_eq!(
        check(&listing, "just unit <name>", ".").script.needs,
        ["name"]
    );
}

#[test]
fn a_file_that_does_not_parse_is_named_with_its_error_and_the_rest_are_listed() {
    let listing = listed(&[
        ("a/package.json", "{ \"scripts\": "),
        ("b/Makefile", "test:\n\tctest\nthis is not make\n"),
        ("c/justfile", "test:\n    cargo test\nthis is not just\n"),
        ("d/.cargo/config.toml", "[build]\n[alias\n"),
        ("e/pyproject.toml", "\ntool = \n"),
        ("f/package.json", &scripts(&[("lint", "eslint .")])),
        ("g/Makefile", "ifdef CI\ntest:\n\tctest\n"),
        ("h/package.json", "{\"scripts\": []}"),
    ]);
    let files: Vec<&str> = listing
        .not_read
        .iter()
        .map(|not| not.file.as_str())
        .collect();
    assert_eq!(
        files,
        [
            "a/package.json",
            "b/Makefile",
            "c/justfile",
            "d/.cargo/config.toml",
            "e/pyproject.toml",
            "g/Makefile",
            "h/package.json",
        ]
    );
    for (at, said) in [
        (0, "line 1"),
        (1, "line 3: missing separator"),
        (2, "line 3: neither"),
        (3, "line 2"),
        (4, "line 2"),
        (5, "line 1: this condition has no endif"),
        (6, "its scripts are not an object"),
    ] {
        let error = &listing.not_read[at].error;
        assert!(error.contains(said), "{error}");
    }
    assert_eq!(listing.checks.len(), 1);
    check(&listing, "npm run lint", "f");
}

#[test]
fn nothing_is_run_and_nothing_under_node_modules_target_or_a_submodule_is_read() {
    let lint = scripts(&[("lint", "eslint .")]);
    let other = Repo::of(&[("package.json", &lint)]);
    git(other.0.path(), &["add", "."]);
    git(other.0.path(), &["commit", "-qm", "one"]);
    let repo = Repo::of(&[
        ("node_modules/x/package.json", "broken"),
        ("a/node_modules/x/package.json", "broken"),
        ("a/target/package/justfile", "broken"),
        ("ignored/package.json", "broken"),
        (".gitignore", "ignored/\n"),
        (
            "Makefile",
            "X := $(shell touch ran)\n$(shell touch ran)\ntest:\n\ttouch ran\n",
        ),
        ("justfile", "x := `touch ran`\ntest:\n    touch ran\n"),
        ("package.json", &scripts(&[("test", "touch ran")])),
        ("gone/package.json", &lint),
    ]);
    let top = repo.0.path();
    git(
        top,
        &[
            "submodule",
            "--quiet",
            "add",
            other.0.path().to_str().unwrap(),
            "theirs",
        ],
    );
    git(top, &["add", "-f", "."]);
    std::fs::remove_file(top.join("gone/package.json")).unwrap();
    std::os::unix::fs::symlink("../theirs/package.json", top.join("gone/package.json")).unwrap();
    std::fs::create_dir_all(top.join("shared")).unwrap();
    std::os::unix::fs::symlink("../justfile", top.join("shared/justfile")).unwrap();
    assert!(top.join("theirs/package.json").exists());
    git(top, &["rm", "-q", "--cached", "ignored/package.json"]);

    let listing = list(&top.join("a")).unwrap();
    let mut files: Vec<&str> = listing
        .checks
        .iter()
        .map(|check| check.script.file.as_str())
        .collect();
    files.sort_unstable();
    assert_eq!(
        files,
        ["Makefile", "justfile", "package.json", "shared/justfile"]
    );
    assert_eq!(listing.not_read.len(), 1, "{:?}", listing.not_read);
    assert_eq!(listing.not_read[0].file, "gone/package.json");
    assert!(!top.join("ran").exists());
}

#[test]
fn a_makefile_is_read_as_make_reads_it() {
    let listing = listed(&[
        (
            "Makefile",
            "GO ?= go\n\
             FLAGS = -race # quick\n\
             define SHIP\n\
             git push\n\
             endef\n\
             export PATH := /bin:$(PATH)\n\
             .PHONY: unit check.all \\\n  slow\n\
             unit slow &: FLAGS += -v\n\
             unit:\n\
             ifdef CI\n\
             \t@$(GO) test $(FLAGS) \\\n\t\t./...\n\
             else\n\
             \t$(GO) vet\n\
             endif\n\
             check.all: unit | bin/tool; $(PYTEST) tests\n\
             bin/tool: ; go install ./tool\n\
             %.o: %.c\n\tcc $<\n\
             verify:\n\t$(MAKE) unit\n\
             last:\n\t$(SHIP)\n\
             sub/out.txt:\n\ttouch $@\n\
             include rules.mk\n\
             -include .depend\n",
        ),
        ("rules.mk", "x:\n"),
    ]);
    let commands: Vec<&str> = listing
        .checks
        .iter()
        .map(|check| check.script.command.as_str())
        .collect();
    assert_eq!(commands, ["make unit", "make verify"]);
    assert_eq!(
        calls(check(&listing, "make verify", ".")),
        [("make unit", ".")]
    );
    let installs = not_a_check(&listing, "make check.all");
    assert_eq!(installs.does, Does::Installs);
    assert_eq!(installs.from.words, ["make bin/tool", "go install"]);
    assert_eq!(not_a_check(&listing, "make last").does, Does::Publishes);
    assert_eq!(listing.not_read.len(), 1);
    assert_eq!(
        listing.not_read[0].error,
        "line 27: it includes rules.mk, whose targets are not listed"
    );
}

#[test]
fn a_justfile_is_read_as_just_reads_it() {
    let listing = listed(&[(
        "justfile",
        r#"set shell := [
  "bash",
  "-c",
]
export CARGO := "cargo" # it's the tool
text := '''
not a recipe
'''
mod docs
import 'ci.just'

# don't stop here
[private]
[group: 'x']
@quiet $env +rest='a: b': # isn't it
    {{ CARGO }} clippy \
      --all

both a b="c" *d:
  #!/usr/bin/env bash
  set -e
  cargo publish
"#,
    )]);
    assert_eq!(listing.not_read, []);
    let quiet = check(&listing, "just quiet <env>", ".");
    assert_eq!(quiet.kind, Kind::Lint);
    assert_eq!(quiet.from.as_ref().unwrap().words, ["cargo clippy"]);
    let both = not_a_check(&listing, "just both <a>");
    assert_eq!(both.from.words, ["cargo publish"]);
}

#[test]
fn a_script_is_typed_for_the_package_manager_of_its_package() {
    let lint = scripts(&[("lint it", "eslint .")]);
    let listing = listed(&[
        ("pnpm-lock.yaml", ""),
        ("package.json", &lint),
        ("a/package.json", &lint),
        ("b/package.json", &lint),
        ("b/yarn.lock", ""),
        (
            "c/package.json",
            r#"{"packageManager": "bun@1.2.0", "scripts": {"lint it": "eslint ."}}"#,
        ),
    ]);
    for (directory, manager) in [(".", "pnpm"), ("a", "pnpm"), ("b", "yarn"), ("c", "bun")] {
        check(&listing, &format!("{manager} run 'lint it'"), directory);
    }
}

#[test]
fn a_folder_outside_any_repository_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let refused = list(folder.path()).unwrap_err().to_string();
    assert!(refused.contains("not a git repository"), "{refused}");
}

#[test]
fn a_lint_is_configured_only_where_a_linters_settings_switch_it_on() {
    let repo = Repo::of(&[
        (
            "Cargo.toml",
            "[package]\nname = \"not-a-lint\"\n[workspace.lints.clippy]\nunwrap_used = \"deny\"\ntodo_done = \"allow\"\n",
        ),
        (
            "tools/pyproject.toml",
            "[tool.ruff]\nsrc = [\"src/app\"]\nline-length = 100\n[tool.ruff.lint]\nselect = [\"E501\", \"F401\"]\nignore = [\"F401\"]\n[tool.mypy]\nfiles = [\"src/app\"]\ndisallow_untyped_defs = true\nignore_missing_imports = true\nenable_error_code = [\"redundant-expr\"]\n[tool.pylint.\"messages control\"]\nenable = \"bad-name,bad-format\"\n",
        ),
        (
            "web/eslint.config.js",
            "export default [{ files: [\"src/app\", 'src/web'], rules: {\n  \"no-console\": \"error\",\n  'no-alert': ['off'],\n  // \"no-eval\": \"error\",\n  \"no-var-requires\": 2,\n} }];\n",
        ),
        (
            "web/biome.json",
            "{\"files\": {\"includes\": [\"src/app\"]}, \"linter\": {\"rules\": {\"suspicious\": {\"noFocusedTests\": \"warn\", \"noSkippedTests\": \"off\", \"noVar\": {\"level\": \"off\"}}}}}",
        ),
        (
            "old/.eslintrc.json",
            "{\n  // \"no-with\": 2,\n  \"extends\": [\"plugin:react/recommended\"],\n  \"overrides\": [{\"files\": [\"src/app\"], \"rules\": {\"no-undef\": [\"error\", {\"some-option\": true}],}}],\n}",
        ),
        (
            "older/.eslintrc.yml",
            "ignorePatterns:\n  - src/app\nrules:\n  no-empty:\n    - error\n  no-debugger: off\n",
        ),
        (
            "css/.stylelintrc.json",
            "{\"rules\": {\"selector-max-id\": 0, \"color-named\": null}}",
        ),
        (
            "docs/.markdownlint.json",
            "{\"extends\": \"a/base.json\", \"no-hard-tabs\": true, \"MD013\": false}",
        ),
        (
            "clippy.toml",
            "too-many-lines-threshold = 9\ndisallowed-methods = [{ path = \"std::env::var\", reason = \"not-this\" }]\n",
        ),
        ("README.md", "no-tabs"),
    ]);
    let lints = Lints::of(repo.0.path()).unwrap();
    for (lint, file) in [
        ("clippy::unwrap_used", Some("Cargo.toml")),
        ("unwrap_used", Some("Cargo.toml")),
        ("clippy::todo_done", None),
        ("not-a-lint", None),
        ("E501", Some("tools/pyproject.toml")),
        ("F401", None),
        ("no-console", Some("web/eslint.config.js")),
        ("no-alert", None),
        ("no-eval", None),
        ("no-var", None),
        ("noFocusedTests", Some("web/biome.json")),
        ("suspicious/noFocusedTests", Some("web/biome.json")),
        ("noSkippedTests", None),
        ("noVar", None),
        ("src/app", None),
        ("src/web", None),
        ("line-length", None),
        ("disallow_untyped_defs", Some("tools/pyproject.toml")),
        ("ignore_missing_imports", None),
        ("redundant-expr", Some("tools/pyproject.toml")),
        ("bad-format", Some("tools/pyproject.toml")),
        ("no-with", None),
        ("plugin:react/recommended", None),
        ("no-undef", Some("old/.eslintrc.json")),
        ("some-option", None),
        ("no-empty", Some("older/.eslintrc.yml")),
        ("no-debugger", None),
        ("selector-max-id", Some("css/.stylelintrc.json")),
        ("color-named", None),
        ("no-hard-tabs", Some("docs/.markdownlint.json")),
        ("MD013", None),
        ("a/base.json", None),
        ("std::env::var", Some("clippy.toml")),
        ("too-many-lines-threshold", None),
        ("not-this", None),
        ("no-tabs", None),
        ("rules", None),
    ] {
        assert_eq!(lints.configured_in(lint), file, "{lint}");
    }
}

#[test]
fn just_modules_can_supply_recipes_under_their_own_names() {
    let repo = Repo::of(&[
        (
            "justfile",
            "mod web\nmod api 'backend'\nmod? local\ncheck:\n",
        ),
        ("web/justfile", "lint:\n"),
        ("backend/.justfile", "test:\n"),
    ]);
    let known = repo_checks::References::of(repo.0.path()).unwrap();
    for text in [
        "just web lint",
        "just web::lint",
        "just api test",
        "just api::test",
        "just local::build",
    ] {
        assert_eq!(verify(&known, text), None, "{text}");
    }
    assert_eq!(verify(&known, "just check"), Some(vec![]));
    assert_eq!(verify(&known, "just gone").unwrap().len(), 1);
    assert_eq!(repo.list().not_read.len(), 2);
}

#[test]
fn just_imports_can_supply_recipes_even_when_absent_or_ignored() {
    let repo = Repo::of(&[
        ("justfile", "import? 'local.just'\n"),
        (".gitignore", "local.just\n"),
    ]);
    for present in [false, true] {
        if present {
            repo.write("local.just", "lint:\n");
        }
        let known = repo_checks::References::of(repo.0.path()).unwrap();
        assert_eq!(verify(&known, "just lint"), None, "present={present}");
    }
}
