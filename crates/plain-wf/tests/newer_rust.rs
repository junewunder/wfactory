const LOCK: &str = include_str!("../../../Cargo.lock");
const MANIFEST: &str = include_str!("../../../Cargo.toml");
const WORKFLOW: &str = include_str!("../../../.github/workflows/next-rust.yml");

const PROOF: &str = include_str!("../../proof/Cargo.toml");

const ASKS_NOTHING_OF_THE_COMPILER: &str = "0.186.";

#[test]
fn the_lexer_compiles_whatever_unicode_version_the_compiler_has() {
    for (file, text, names_it) in [
        (
            "Cargo.toml",
            MANIFEST,
            format!("\nra-ap-rustc_lexer = \"{ASKS_NOTHING_OF_THE_COMPILER}"),
        ),
        (
            "Cargo.lock",
            LOCK,
            format!("\nname = \"ra-ap-rustc_lexer\"\nversion = \"{ASKS_NOTHING_OF_THE_COMPILER}"),
        ),
    ] {
        assert!(
            text.contains(&names_it),
            "{file} must keep ra-ap-rustc_lexer at {ASKS_NOTHING_OF_THE_COMPILER}x: from 0.189 it compiles only while the compiler has its Unicode version, so a new Rust would break cargo install of wf, and up to 0.145 it splits names at characters newer than Unicode 16. Move to a later one only if it compares nothing with the compiler, and correct this test"
        );
    }
    assert!(
        !LOCK.contains("\nname = \"ra-ap-rustc_unicode\"\n"),
        "Cargo.lock names ra-ap-rustc_unicode, which compiles only with a compiler of its own Unicode version: take out the dependency that brings it"
    );
}

#[test]
fn an_install_without_the_lock_file_takes_unicode_crates_of_one_version() {
    for name in ["unicode-ident", "unicode-properties"] {
        assert!(
            MANIFEST.lines().any(|line| {
                line.strip_prefix(name).is_some_and(|rest| {
                    rest.starts_with(" = \"=") || rest.starts_with(" = { version = \"=")
                })
            }),
            "Cargo.toml must name one exact {name}, as in \"=1.2.3\": ra-ap-rustc_lexer compiles only while unicode-ident and unicode-properties have the same Unicode version, and cargo install takes the newest of each that Cargo.toml allows. Move both at once"
        );
        assert!(
            PROOF
                .lines()
                .any(|line| line == format!("{name}.workspace = true")),
            "crates/proof/Cargo.toml must depend on {name}, though no code there calls it: that is what holds the {name} of ra-ap-rustc_lexer to the exact version in Cargo.toml"
        );
    }
}

#[test]
fn each_week_the_beta_installs_wf_by_the_command_people_are_given() {
    let revision = "0123456789abcdef0123456789abcdef01234567";
    let command = store::install_wf(revision).replace(revision, "\"$GITHUB_SHA\"");
    for (line, why) in [
        ("- cron: '41 5 * * 1'", "nobody has to remember to start it"),
        (
            "RUSTUP_TOOLCHAIN: beta",
            "a break shows before it is stable",
        ),
        (
            "run: rustup toolchain install beta --profile minimal --no-self-update",
            "the beta is the current one",
        ),
        (
            &format!("run: {command}"),
            "it takes the dependencies a person's install takes",
        ),
        ("run: wf --version", "what it built starts"),
    ] {
        assert!(
            WORKFLOW.lines().any(|found| found.trim() == line),
            ".github/workflows/next-rust.yml must have the line `{line}`, so that {why}"
        );
    }
    assert!(
        !WORKFLOW.contains("continue-on-error"),
        ".github/workflows/next-rust.yml must fail when the beta cannot install wf: take continue-on-error out"
    );
}
