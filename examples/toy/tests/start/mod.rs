use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

use super::{README, Stranger, git, printed};

pub(super) const HEADING: &str = "## Start a harness";
const RELEASE: &str = "https://github.com/junewunder/wfactory/releases/latest/download";
const MAKEFILE: &str = "test:\n\t@test -f Makefile\n";
const PRIVATE_FILE: &str = ".wf/private/wf.toml";
const CHECK_TOOL: &str = "run_check";

fn section() -> &'static str {
    README
        .split_once(HEADING)
        .expect("put the Start a harness section back in README.md")
        .1
        .split("\n## ")
        .next()
        .unwrap()
}

#[test]
fn starting_a_harness_fits_on_one_screen() {
    let words = section().split_whitespace().count();
    assert!(
        words < 250,
        "README.md: {HEADING} has {words} words: keep it under 250"
    );
    for name in [PRIVATE_FILE, CHECK_TOOL] {
        assert!(
            section().contains(&format!("`{name}`")),
            "README.md: {HEADING} must tell the reader where to put a check and how to run it: name `{name}`"
        );
    }
}

fn scripts() -> [&'static str; 4] {
    let blocks: Vec<_> = section()
        .split("```")
        .skip(1)
        .step_by(2)
        .map(|block| {
            block
                .strip_prefix("bash\n")
                .expect("put each command to start a harness in a bash block")
        })
        .collect();
    blocks
        .try_into()
        .expect("run every block in Start a harness here, through removal")
}

fn release(folder: &Path) {
    let name = format!(
        "wf-{}-{}-unknown-linux-musl",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    );
    fs::create_dir_all(folder.join(&name)).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_toy-wf"), folder.join(&name).join("wf")).unwrap();
    let archive = format!("{name}.tar.gz");
    printed(
        Command::new("tar")
            .current_dir(folder)
            .args(["-I", "gzip -1", "-cf", &archive, &name]),
    )
    .unwrap();
    let checksum = printed(Command::new("sha256sum").current_dir(folder).arg(&archive)).unwrap();
    let other = if std::env::consts::ARCH == "aarch64" {
        "x86_64"
    } else {
        "aarch64"
    };
    let other_archive = archive.replace(std::env::consts::ARCH, other);
    fs::write(
        folder.join("SHA256SUMS"),
        format!("{}  {other_archive}\n{checksum}", "0".repeat(64)),
    )
    .unwrap();
}

fn without_rust(bin: &Path) {
    fs::create_dir(bin).unwrap();
    for program in [
        "awk",
        "bash",
        "cp",
        "curl",
        "git",
        "gzip",
        "install",
        "make",
        "mktemp",
        "rm",
        "sh",
        "sha256sum",
        "tar",
        "timeout",
        "uname",
    ] {
        let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|entry| entry.join(program))
            .find(|found| found.is_file())
            .unwrap_or_else(|| panic!("install {program} to run the README walkthrough"));
        symlink(found, bin.join(program)).unwrap();
    }
}

impl Stranger {
    fn in_checkout(&self) -> Command {
        let mut command = command_in_world("timeout", &self.root);
        command
            .args(["--kill-after=10", "120"])
            .current_dir(&self.here)
            .env_clear()
            .env(os::ADMISSION_DIR_ENV, &self.root)
            .env("HOME", &self.home)
            .env("TMPDIR", &self.root)
            .env("PATH", self.root.join("bin"));
        command
    }

    fn follow(&self, script: &str) -> String {
        printed(self.in_checkout().args(["bash", "-ec", script]))
            .unwrap_or_else(|why| panic!("README.md: {HEADING}: {why}"))
    }

    fn open_session(&self) {
        let settings: Value =
            serde_json::from_slice(&fs::read(self.home.join(".claude.json")).unwrap()).unwrap();
        let server = &settings["projects"][self.here.to_str().unwrap()]["mcpServers"]["wf"];
        let mut child = self
            .in_checkout()
            .arg(server["command"].as_str().unwrap())
            .args(
                server["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut request = |id: i64, method: &str, params: Value| {
            let asked = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            writeln!(input, "{asked}").unwrap();
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            let mut reply: Value =
                serde_json::from_str(&line).unwrap_or_else(|_| panic!("{method}: {line:?}"));
            assert_eq!(reply["id"], id, "{reply}");
            reply["result"].take()
        };
        let started = request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"}
            }),
        );
        assert_eq!(started["protocolVersion"], "2025-06-18");
        let listed = request(2, "tools/list", json!({}));
        let tools = listed["tools"].as_array().unwrap();
        let run = tools
            .iter()
            .find(|tool| tool["name"] == CHECK_TOOL)
            .expect("register the check with the session's server");
        let offered = &run["inputSchema"]["properties"]["check"]["enum"];
        assert!(
            offered.as_array().unwrap().contains(&json!("test")),
            "the README's session must offer the chosen check: {offered}"
        );
        let ran = request(
            3,
            "tools/call",
            json!({
                "name": CHECK_TOOL,
                "arguments": {"check": "test", "wait_seconds": 60}
            }),
        );
        drop(input);
        let ended = child.wait_with_output().unwrap();
        assert!(ended.status.success(), "{ended:?}");
        assert_eq!(ran["isError"], false, "{ran}");
        assert!(
            ran["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("passed"),
            "{ran}"
        );
    }
}

#[test]
fn a_stranger_without_rust_can_start_a_session_run_a_check_and_remove_the_harness() {
    let [install, setup, preview, remove] = scripts();
    let mut stranger = Stranger::new();
    let page = stranger.root.join("release");
    release(&page);
    without_rust(&stranger.root.join("bin"));
    fs::create_dir(stranger.root.join(os::RUNTIME_IN_ITS_FOLDER)).unwrap();
    stranger.here = stranger.root.join("repo");
    let repo = &stranger.here;
    fs::create_dir(repo).unwrap();
    git(repo, &["init", "-q", "-b", "main"]).unwrap();
    fs::write(repo.join("Makefile"), MAKEFILE).unwrap();
    git(repo, &["add", "Makefile"]).unwrap();
    git(
        repo,
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "first",
        ],
    )
    .unwrap();
    let before = git(repo, &["rev-parse", "HEAD"]).unwrap();

    stranger.follow("! command -v cargo && ! command -v rustc");
    assert!(install.contains(RELEASE), "point the download at {RELEASE}");
    let proposals =
        stranger.follow(&install.replace(RELEASE, &format!("file://{}", page.display())));
    let table = proposals
        .lines()
        .skip_while(|line| *line != "[check.test]")
        .take_while(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !table.is_empty(),
        "wf setup must propose make test: {proposals}"
    );
    stranger.follow(setup);
    let file = repo.join(PRIVATE_FILE);
    writeln!(
        fs::OpenOptions::new().append(true).open(&file).unwrap(),
        "\n{table}"
    )
    .unwrap();
    assert!(
        git(repo, &["status", "--porcelain"]).unwrap().is_empty(),
        "the private trial must leave nothing to commit"
    );
    stranger.open_session();

    let listed = stranger.follow(preview);
    assert!(
        file.is_file() && listed.contains("wf.toml"),
        "preview removal first: {listed}"
    );
    stranger.follow(remove);
    assert!(
        !stranger.home.join(".claude.json").exists(),
        "remove the server from personal settings"
    );
    assert_eq!(git(repo, &["rev-parse", "HEAD"]).unwrap(), before);
    assert_eq!(
        git(repo, &["status", "--porcelain", "--ignored"]).unwrap(),
        ""
    );
    assert!(!repo.join(".wf").exists(), "remove the private state too");
}
