const LOCK: &str = include_str!("../../../Cargo.lock");
const MANIFEST: &str = include_str!("../../../Cargo.toml");
const WORKFLOW: &str = include_str!("../../../.github/workflows/next-rust.yml");

const COMPARES_NO_UNICODE_VERSIONS: &str = "0.145.";

#[test]
fn the_lexer_compiles_whatever_unicode_version_the_compiler_has() {
    for (file, text, names_it) in [
        (
            "Cargo.toml",
            MANIFEST,
            format!("\nra-ap-rustc_lexer = \"{COMPARES_NO_UNICODE_VERSIONS}"),
        ),
        (
            "Cargo.lock",
            LOCK,
            format!("\nname = \"ra-ap-rustc_lexer\"\nversion = \"{COMPARES_NO_UNICODE_VERSIONS}"),
        ),
    ] {
        assert!(
            text.contains(&names_it),
            "{file} must keep ra-ap-rustc_lexer at {COMPARES_NO_UNICODE_VERSIONS}x: from 0.146 it compiles only while its Unicode crates have one version, and from 0.189 only while the compiler has that version too, so a new Rust or a new release of one of them would break cargo install of wf. Move to a later one only if it makes neither comparison, and correct this test"
        );
    }
    assert!(
        !LOCK.contains("\nname = \"ra-ap-rustc_unicode\"\n"),
        "Cargo.lock names ra-ap-rustc_unicode, which compiles only with a compiler of its own Unicode version: take out the dependency that brings it"
    );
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
