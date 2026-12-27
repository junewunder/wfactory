use std::path::Path;

use lane::{Commits, DEFAULT_GIT_LIMIT, Git};

const GIT: Git = Git::limited_to(DEFAULT_GIT_LIMIT);
const OPERATOR: &str = "Operator <operator@example.test>";

pub fn configured(root: &Path) -> Commits {
    let key = root.join(".git/test-key");
    let allowed = root.join(".git/allowed");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "synthetic", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "generate the test signing key: {made:?}"
    );
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    std::fs::write(&allowed, format!("operator@example.test {public}")).unwrap();
    for (setting, value) in [
        ("user.name", "Operator"),
        ("user.email", "operator@example.test"),
        ("gpg.format", "ssh"),
        ("gpg.ssh.allowedSignersFile", allowed.to_str().unwrap()),
        ("user.signingkey", key.to_str().unwrap()),
        ("commit.gpgsign", "true"),
    ] {
        GIT.run(root, &["config", setting, value]).unwrap();
    }
    let commits = Commits::Operator {
        model: "configured".into(),
        sign_off: true,
    };
    commits.check(root).unwrap();
    commits
}

pub fn verified(root: &Path, commit: &str, model: &str) {
    GIT.run(root, &["verify-commit", commit]).unwrap();
    let log = |format: &str| GIT.run(root, &["log", "-1", format, commit]).unwrap();
    assert_eq!(
        log("--format=%an <%ae>%n%cn <%ce>"),
        format!("{OPERATOR}\n{OPERATOR}")
    );
    assert_eq!(log("--format=%(trailers:key=Wf-Model,valueonly)"), model);
    assert_eq!(
        log("--format=%(trailers:key=Signed-off-by,valueonly)"),
        OPERATOR
    );
}
