use std::path::Path;

#[test]
fn the_install_command_wf_prints_names_the_package_that_builds_wf() {
    let program = Path::new(env!("CARGO_BIN_EXE_wf"));
    assert_eq!(
        program.file_stem().and_then(|name| name.to_str()),
        Some("wf")
    );
    let package = env!("CARGO_PKG_NAME");
    for revision in ["", "0123456789abcdef0123456789abcdef01234567"] {
        let command = store::install_wf(revision);
        assert_eq!(
            command.split_whitespace().last(),
            Some(package),
            "`{command}` does not install the program wf, which the package {package} builds: name {package} in store::install_wf"
        );
    }
}
