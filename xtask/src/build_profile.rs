use toml::{Table, Value};

fn carries_debug_info(manifest: &str) -> Vec<String> {
    let manifest: Table = manifest.parse().unwrap();
    let mut found = Vec::new();
    let dev = &manifest["profile"]["dev"];
    if dev.get("debug") != Some(&Value::Boolean(false)) {
        found.push(String::from(
            "[profile.dev] must set debug = false: every factory command hashes its own executable, and debug info doubles what it reads and what each work tree holds",
        ));
    }
    if dev.get("strip").and_then(Value::as_str) != Some("debuginfo") {
        found.push(String::from(
            "[profile.dev] must set strip = \"debuginfo\": the standard library brings debug info of its own into every executable",
        ));
    }
    found
}

#[test]
fn the_tests_are_built_without_debug_info() {
    let root = super::workspace_root().unwrap();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let found = carries_debug_info(&manifest);
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn a_profile_that_brings_debug_info_back_is_told_what_to_set() {
    let found = carries_debug_info("[profile.dev]\ndebug = \"line-tables-only\"\n");
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains("debug = false"), "{found:?}");
    assert!(found[1].contains("strip = \"debuginfo\""), "{found:?}");
}
