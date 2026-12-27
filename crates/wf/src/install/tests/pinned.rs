use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use serde_json::json;
use sha2::{Digest, Sha256};
use wait_timeout::ChildExt;

use super::super::pinned::Pinned;
use super::{Client, Written, a_path_with_only, request};

const SAYS_WHAT_IT_GOT: &str = "#!/bin/sh\necho \"the pinned wf got $*\"\n";
const NEEDS: &[&str] = &[
    "sh", "awk", "gzip", "mkdir", "mktemp", "mv", "rm", "sleep", "tar", "uname",
];
const SUM: &str = if cfg!(target_os = "macos") {
    "shasum"
} else {
    "sha256sum"
};

#[derive(Clone)]
enum Sends {
    Whole,
    Slowly,
    HalfAndCloses,
    WholeOnceTwoAsked(Arc<Barrier>),
}

struct ReleasePage {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl ReleasePage {
    fn of(files: BTreeMap<String, Vec<u8>>, sends: Sends) -> ReleasePage {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let hears = Arc::clone(&asked);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (files, sends, hears) = (files.clone(), sends.clone(), Arc::clone(&hears));
                std::thread::spawn(move || answer(&stream, &files, &sends, &hears));
            }
        });
        ReleasePage { address, asked }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn answer(
    mut stream: &TcpStream,
    files: &BTreeMap<String, Vec<u8>>,
    sends: &Sends,
    hears: &Mutex<Vec<String>>,
) {
    let head: Vec<String> = BufReader::new(stream)
        .lines()
        .map(Result::unwrap)
        .take_while(|line| !line.is_empty())
        .collect();
    let path = head[0].split(' ').nth(1).unwrap().to_owned();
    let file = files.get(&path);
    hears.lock().unwrap().push(path);
    if let Sends::WholeOnceTwoAsked(both) = sends {
        both.wait();
    }
    let (status, body) = file.map_or(("404 Not Found", &[][..]), |file| ("200 OK", file));
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    match sends {
        Sends::Slowly => {
            for (i, chunk) in body.chunks(body.len().div_ceil(8).max(1)).enumerate() {
                if i > 0 {
                    std::thread::sleep(Duration::from_secs(3));
                }
                if stream.write_all(chunk).is_err() {
                    break;
                }
            }
        }
        Sends::HalfAndCloses => {
            let _ = stream.write_all(&body[..body.len() / 2]);
        }
        Sends::Whole | Sends::WholeOnceTwoAsked(_) => {
            let _ = stream.write_all(body);
        }
    }
}

fn this_system() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        other => panic!("wf is packed for no system such as {other:?}"),
    }
}

fn checksum(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn packed(program: &str) -> Vec<u8> {
    packed_as(program, &format!("wf-1.2.3-{}", this_system()))
}

fn packed_as(program: &str, folder: &str) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(folder)).unwrap();
    os::write_program(dir.path().join(folder).join("wf"), program).unwrap();
    let made = Command::new("tar")
        .args(["-czf", "-", folder])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    made.stdout
}

struct Cloned {
    dir: tempfile::TempDir,
    page: ReleasePage,
    archive_path: String,
}

impl Cloned {
    fn new() -> Cloned {
        let archive = packed(SAYS_WHAT_IT_GOT);
        Cloned::of(&checksum(&archive), archive, Sends::Whole)
    }

    fn of(allowed: &str, archive: Vec<u8>, sends: Sends) -> Cloned {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("wf-1.2.3-{}.tar.gz", this_system());
        let archive_path = format!("/v1.2.3/{name}");
        let its_own_checksum = format!("{}  {name}\n", checksum(&archive));
        let page = ReleasePage::of(
            BTreeMap::from([
                (archive_path.clone(), archive),
                (
                    String::from("/v1.2.3/SHA256SUMS"),
                    its_own_checksum.into_bytes(),
                ),
            ]),
            sends,
        );
        Pinned::from_checksums(&format!("{allowed}  {name}\n"))
            .unwrap()
            .released_at(&page.address)
            .write_at(dir.path())
            .unwrap();
        Cloned {
            dir,
            page,
            archive_path,
        }
    }

    fn cache(&self) -> PathBuf {
        self.dir.path().join("cache")
    }

    fn command(&self, shell: &str, args: &[&str]) -> Command {
        let mut command = Command::new(shell);
        command
            .arg("wf.sh")
            .args(args)
            .current_dir(self.dir.path())
            .env("HOME", self.dir.path())
            .env_remove("CURL_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env("XDG_CACHE_HOME", self.cache())
            .env_remove("WF_RELEASES")
            .env("no_proxy", "127.0.0.1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn runs(&self, args: &[&str]) -> Output {
        self.command("sh", args).output().unwrap()
    }

    fn cached(&self) -> Vec<PathBuf> {
        fn under(folder: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    under(&path, found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        under(&self.cache(), &mut found);
        found
    }
}

fn stdout(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stdout).into_owned()
}

fn stderr(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stderr).into_owned()
}

fn shells_here() -> Vec<&'static str> {
    let path = std::env::var_os("PATH").unwrap();
    ["sh", "dash", "bash"]
        .into_iter()
        .filter(|shell| std::env::split_paths(&path).any(|dir| dir.join(shell).is_file()))
        .collect()
}

#[test]
fn the_first_run_fetches_once_and_the_second_not_at_all_in_every_shell_here() {
    for shell in shells_here() {
        let cloned = Cloned::new();
        for _ in 0..2 {
            let ran = cloned.command(shell, &["status", "a  b"]).output().unwrap();
            assert_eq!(stdout(&ran), "the pinned wf got status a  b\n", "{ran:?}");
            assert!(ran.status.success(), "{ran:?}");
        }
        assert_eq!(cloned.page.asked(), [cloned.archive_path.as_str()]);
    }
}

#[test]
fn get_fetches_and_starts_nothing() {
    let cloned = Cloned::new();
    for _ in 0..2 {
        let ran = cloned.runs(&["get"]);
        assert!(ran.status.success(), "{ran:?}");
        let [program] = &cloned.cached()[..] else {
            panic!("{:?}", cloned.cached());
        };
        assert_eq!(
            stdout(&ran),
            format!("wf 1.2.3 is at {}\n", program.display())
        );
    }
    assert_eq!(cloned.page.asked().len(), 1);
}

#[test]
fn get_checks_a_copy_even_with_a_warm_cache_and_names_the_archive_to_bring() {
    let archive = packed(SAYS_WHAT_IT_GOT);
    let allowed = checksum(&archive);
    let cloned = Cloned::of(&allowed, Vec::new(), Sends::Whole);
    let expected = format!("wf-1.2.3-{}.tar.gz", this_system());
    let copy = "a copy.tar.gz";
    let install = |bytes: &[u8]| {
        std::fs::write(cloned.dir.path().join(copy), bytes).unwrap();
        cloned
            .command("sh", &["get", copy])
            .env("WF_RELEASES", "unused")
            .output()
            .unwrap()
    };
    let refuses = |other: &str| {
        let bytes = packed_as(SAYS_WHAT_IT_GOT, other);
        let ran = install(&bytes);
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        for part in [&expected, &allowed, &checksum(&bytes)] {
            assert!(stderr(&ran).contains(part), "{part}: {ran:?}");
        }
    };
    refuses(&format!("wf-1.2.4-{}", this_system()));
    assert!(cloned.cached().is_empty());
    let ran = install(&archive);
    assert!(ran.status.success(), "{ran:?}");
    assert!(stdout(&ran).starts_with("wf 1.2.3 is at "), "{ran:?}");
    refuses("wf-1.2.3-another-system");
    assert_eq!(
        stdout(&cloned.runs(&["status"])),
        "the pinned wf got status\n"
    );
    assert!(cloned.page.asked().is_empty());
}

#[test]
fn a_file_mirror_needs_only_the_archive_and_no_downloader() {
    for versioned in [true, false] {
        let archive = packed(SAYS_WHAT_IT_GOT);
        let cloned = Cloned::of(&checksum(&archive), Vec::new(), Sends::Whole);
        let mirror = cloned.dir.path().join("a mirror");
        let folder = if versioned {
            mirror.join("v1.2.3")
        } else {
            mirror.clone()
        };
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("wf-1.2.3-{}.tar.gz", this_system()));
        let only = a_path_with_only(cloned.dir.path(), &[NEEDS, &["cat", SUM]].concat());
        let address = if versioned {
            format!("file://{}/", mirror.display()).replace(' ', "%20")
        } else {
            format!("file:{}", mirror.display())
        };
        let mut command = cloned.command("sh", &["status"]);
        command.env("WF_RELEASES", address).env("PATH", only);
        std::fs::write(&file, b"changed").unwrap();
        let refused = command.output().unwrap();
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert!(
            stderr(&refused).contains(&checksum(b"changed")),
            "{refused:?}"
        );
        assert!(cloned.cached().is_empty());
        std::fs::write(&file, archive).unwrap();
        let ran = command.output().unwrap();
        assert_eq!(stdout(&ran), "the pinned wf got status\n", "{ran:?}");
        assert!(cloned.page.asked().is_empty());
    }
}

#[test]
fn curl_reads_the_settings_in_the_installers_home() {
    let cloned = Cloned::new();
    let home = cloned.dir.path();
    std::fs::write(home.join(".curlrc"), "dump-header = headers\n").unwrap();
    let ran = cloned.runs(&["get"]);
    assert!(ran.status.success(), "{ran:?}");
    let headers = std::fs::read_to_string(home.join("headers"))
        .expect("let curl read ~/.curlrc for proxy and certificate settings");
    assert!(headers.contains("200 OK"), "{headers}");
}

#[test]
fn only_https_and_file_mirrors_are_accepted_and_curl_gets_the_proxy_settings() {
    let cloned = Cloned::new();
    let bin = cloned.dir.path().join("bin");
    os::write_program(
        bin.join("curl"),
        r#"#!/bin/sh
for last do :; done
printf '%s\n' "$last" "$HTTPS_PROXY" "$no_proxy" >> calls
exit 1
"#,
    )
    .unwrap();
    let get = |mirror: &str| {
        cloned
            .command("sh", &["get"])
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("HTTPS_PROXY", "http://proxy.example")
            .env("WF_RELEASES", mirror)
            .output()
            .unwrap()
    };
    for mirror in ["http://mirror.example", "file://mirror.example/download"] {
        let refused = get(mirror);
        assert!(!refused.status.success());
        assert!(stderr(&refused).contains("WF_RELEASES"), "{refused:?}");
    }
    let ran = get("https://mirror.example/download/");
    assert!(!ran.status.success());
    assert_eq!(
        std::fs::read_to_string(cloned.dir.path().join("calls")).unwrap(),
        format!(
            "https://mirror.example/download{}\nhttp://proxy.example\n127.0.0.1\n",
            cloned.archive_path
        )
    );
    assert!(cloned.page.asked().is_empty());
}

#[test]
fn a_mirror_that_never_answers_gives_way_to_all_three_remedies_within_twenty_seconds() {
    let cloned = Cloned::new();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut child = cloned
        .command("sh", &["get"])
        .env(
            "WF_RELEASES",
            format!("https://{}", silent.local_addr().unwrap()),
        )
        .spawn()
        .unwrap();
    let ended = child.wait_timeout(Duration::from_secs(20)).unwrap();
    silent.set_nonblocking(true).unwrap();
    assert!(
        silent.accept().is_ok(),
        "the fetch must reach the silent mirror"
    );
    drop(silent);
    let ran = child.wait_with_output().unwrap();
    assert!(ended.is_some(), "bound the wait for the mirror to answer");
    assert_fetch_failed(&cloned, &ran);
}

fn assert_fetch_failed(cloned: &Cloned, ran: &Output) {
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let expected = format!("sh wf.sh get wf-1.2.3-{}.tar.gz", this_system());
    for part in ["GitHub", "HTTPS_PROXY", "WF_RELEASES", &expected] {
        assert!(stderr(ran).contains(part), "{part}: {ran:?}");
    }
    assert!(cloned.cached().is_empty());
    assert!(cloned.page.asked().is_empty());
}

#[test]
fn wget_gets_the_proxy_settings_and_one_deadline_for_all_addresses() {
    let cloned = Cloned::new();
    let only = a_path_with_only(cloned.dir.path(), &[NEEDS, &[SUM]].concat());
    os::write_program(
        only.join("wget"),
        r#"#!/bin/sh
printf '%s\n' "$https_proxy" "$no_proxy" > proxies
while [ "$#" -gt 1 ]; do
    if [ "$1" = -O ]; then : >"$2"; break; fi
    shift
done
exec sleep 24
"#,
    )
    .unwrap();
    let mut child = cloned
        .command("sh", &["get"])
        .env("PATH", only)
        .env_remove("https_proxy")
        .env_remove("no_proxy")
        .env("HTTPS_PROXY", "http://proxy.example")
        .env("NO_PROXY", "localhost, 127.0.0.1")
        .env("WF_RELEASES", "https://mirror.example")
        .spawn()
        .unwrap();
    let ended = child.wait_timeout(Duration::from_secs(20)).unwrap();
    let ran = child.wait_with_output().unwrap();
    assert_eq!(
        std::fs::read_to_string(cloned.dir.path().join("proxies")).unwrap(),
        "http://proxy.example\nlocalhost, 127.0.0.1\n"
    );
    assert!(ended.is_some(), "bound the whole wait for wget to connect");
    assert_fetch_failed(&cloned, &ran);
}

#[test]
fn the_connection_deadline_leaves_a_slow_download_making_progress_alone() {
    let path = std::env::var_os("PATH").unwrap();
    let archive = packed(SAYS_WHAT_IT_GOT);
    let mut downloads = Vec::new();
    for client in ["curl", "wget"] {
        if std::env::split_paths(&path).any(|dir| dir.join(client).is_file()) {
            let cloned = Cloned::of(&checksum(&archive), archive.clone(), Sends::Slowly);
            let only = a_path_with_only(cloned.dir.path(), &[NEEDS, &[client, SUM]].concat());
            let child = cloned
                .command("sh", &["status"])
                .env("PATH", only)
                .spawn()
                .unwrap();
            downloads.push((cloned, client, child));
        }
    }
    assert!(!downloads.is_empty());
    for (_cloned, client, child) in downloads {
        let ran = child.wait_with_output().unwrap();
        assert_eq!(
            stdout(&ran),
            "the pinned wf got status\n",
            "{client}: {ran:?}"
        );
    }
}

#[test]
fn an_archive_with_one_byte_changed_is_refused_though_the_release_page_lists_its_checksum() {
    let archive = packed(SAYS_WHAT_IT_GOT);
    let allowed = checksum(&archive);
    let mut changed = archive;
    changed[4] ^= 1;
    let its_own = checksum(&changed);
    let cloned = Cloned::of(&allowed, changed, Sends::Whole);
    let ran = cloned.runs(&["status"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    assert_eq!(stdout(&ran), "");
    for said in [&allowed, &its_own] {
        assert!(stderr(&ran).contains(said.as_str()), "{ran:?}");
    }
    assert_eq!(cloned.cached(), Vec::<PathBuf>::new());
}

#[test]
fn a_program_another_repository_allowed_under_the_same_version_is_not_run() {
    let cloned = Cloned::new();
    assert!(cloned.runs(&["get"]).status.success());
    let theirs = cloned.cached();
    let other = packed("#!/bin/sh\necho another program\n");
    let repository = Cloned::of(&checksum(&other), other, Sends::Whole);
    let ran = repository
        .command("sh", &["status"])
        .env("XDG_CACHE_HOME", cloned.cache())
        .output()
        .unwrap();
    assert_eq!(stdout(&ran), "another program\n", "{ran:?}");
    assert_eq!(cloned.cached().len(), 2);
    assert!(cloned.cached().contains(&theirs[0]));
}

#[test]
fn a_server_with_an_empty_cache_fetches_nothing_and_names_the_command_that_does() {
    let cloned = Cloned::new();
    let mut server = cloned.command("sh", &["mcp"]);
    let mut client = Client::of(server.stdin(Stdio::piped()).spawn().unwrap());
    let started = client.initialize();
    let told = started["instructions"].as_str().unwrap();
    for part in ["wf 1.2.3", "Ask the person first", "`sh wf.sh get`"] {
        assert!(told.contains(part), "{part}: {told}");
    }
    client.send(&[request(7, "tools/list", json!({}))]);
    assert_eq!(
        client.hear("tools/list reply"),
        json!({"jsonrpc": "2.0", "id": 7, "result": {"tools": []}})
    );
    client.closes();
    assert_eq!(cloned.page.asked(), Vec::<String>::new());
    assert!(!cloned.cache().exists());

    assert!(cloned.runs(&["get"]).status.success());
    assert_eq!(stdout(&cloned.runs(&["mcp"])), "the pinned wf got mcp\n");
}

#[test]
fn a_person_who_installs_the_server_entry_gets_the_program_and_no_stand_in() {
    let cloned = Cloned::new();
    let ran = cloned.runs(&["mcp", "--install"]);
    assert_eq!(stdout(&ran), "the pinned wf got mcp --install\n", "{ran:?}");
}

#[test]
fn two_runs_at_once_leave_one_whole_program() {
    let archive = packed(SAYS_WHAT_IT_GOT);
    let both = Sends::WholeOnceTwoAsked(Arc::new(Barrier::new(2)));
    let cloned = Cloned::of(&checksum(&archive), archive, both);
    let started = ["one", "two"].map(|name| cloned.command("sh", &[name]).spawn().unwrap());
    for (run, name) in started.into_iter().zip(["one", "two"]) {
        let ran = run.wait_with_output().unwrap();
        assert_eq!(
            stdout(&ran),
            format!("the pinned wf got {name}\n"),
            "{ran:?}"
        );
    }
    assert_eq!(cloned.page.asked().len(), 2);
    let [program] = &cloned.cached()[..] else {
        panic!("{:?}", cloned.cached());
    };
    assert_eq!(std::fs::read_to_string(program).unwrap(), SAYS_WHAT_IT_GOT);
}

#[test]
fn a_fetch_cut_off_halfway_leaves_nothing() {
    let archive = packed(SAYS_WHAT_IT_GOT);
    let cloned = Cloned::of(&checksum(&archive), archive, Sends::HalfAndCloses);
    let ran = cloned.runs(&["status"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    assert_eq!(stdout(&ran), "");
    assert!(stderr(&ran).contains("so nothing was installed"), "{ran:?}");
    assert_eq!(cloned.cached(), Vec::<PathBuf>::new());
}

fn on_a_system(cloned: &Cloned, named: &str) -> String {
    let bin = cloned.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let (kernel, processor) = named.split_once(' ').unwrap();
    os::write_program(
        bin.join("uname"),
        format!("#!/bin/sh\n[ \"$1\" = -s ] && echo {kernel} || echo {processor}\n"),
    )
    .unwrap();
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

#[test]
fn a_system_with_no_checksum_is_named_with_those_there_are() {
    let cloned = Cloned::new();
    for (named, called) in [
        ("Linux riscv64", "Linux riscv64"),
        ("FreeBSD amd64", "FreeBSD amd64"),
    ] {
        let path = on_a_system(&cloned, named);
        let ran = cloned
            .command("sh", &["status"])
            .env("PATH", &path)
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        for part in [called, "it has those for", this_system()] {
            assert!(stderr(&ran).contains(part), "{part}: {ran:?}");
        }
        let mut server = cloned.command("sh", &["mcp"]);
        let server = server.env("PATH", &path).stdin(Stdio::piped());
        let mut client = Client::of(server.spawn().unwrap());
        let started = client.initialize();
        let told = started["instructions"].as_str().unwrap();
        for part in [called, this_system()] {
            assert!(told.contains(part), "{part}: {told}");
        }
        client.closes();
    }
    assert_eq!(cloned.page.asked(), Vec::<String>::new());
}

#[test]
fn each_system_fetches_the_archive_that_was_packed_for_it() {
    let systems = [
        ("Linux x86_64", "x86_64-unknown-linux-musl"),
        ("Linux aarch64", "aarch64-unknown-linux-musl"),
        ("Darwin x86_64", "x86_64-apple-darwin"),
        ("Darwin arm64", "aarch64-apple-darwin"),
    ];
    let listed: String = systems
        .iter()
        .map(|(_, system)| format!("{}  wf-1.2.3-{system}.tar.gz\n", checksum(b"")))
        .collect();
    let cloned = Cloned::new();
    Pinned::from_checksums(&listed)
        .unwrap()
        .released_at(&cloned.page.address)
        .write_at(cloned.dir.path())
        .unwrap();
    let mut packed_for = Vec::new();
    for (named, system) in systems {
        let path = on_a_system(&cloned, named);
        let ran = cloned
            .command("sh", &["get"])
            .env("PATH", path)
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        packed_for.push(format!("/v1.2.3/wf-1.2.3-{system}.tar.gz"));
        assert_eq!(cloned.page.asked(), packed_for);
    }
}

#[test]
fn wget_and_shasum_do_where_there_is_no_curl_and_no_sha256sum() {
    let cloned = Cloned::new();
    let only = a_path_with_only(cloned.dir.path(), NEEDS);
    let runs = || {
        cloned
            .command("sh", &["status"])
            .env("PATH", &only)
            .output()
            .unwrap()
    };
    let says = |missing: &str| {
        let ran = runs();
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        assert!(stderr(&ran).contains(missing), "{ran:?}");
    };
    let stands_in = |name: &str, takes: &str, real: &str, with: &str| {
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(real))
            .find(|found| found.is_file())
            .unwrap();
        os::write_program(
            only.join(name),
            format!(
                "#!/bin/sh\nfor arg in {takes}; do [ \"$1\" = \"$arg\" ] || exit 9; shift; done\nexec '{}' {with}\n",
                real.display()
            ),
        )
        .unwrap();
    };
    says("install curl or wget");
    stands_in("wget", "-q -T 5 -t 1 -O", "curl", "-fsS -o \"$@\"");
    says("install sha256sum or shasum");
    assert_eq!(cloned.page.asked(), Vec::<String>::new());
    let real = if cfg!(target_os = "macos") {
        ("shasum", "-a 256")
    } else {
        ("sha256sum", "")
    };
    stands_in("shasum", "-a 256", real.0, real.1);
    let ran = runs();
    assert_eq!(stdout(&ran), "the pinned wf got status\n", "{ran:?}");
}

const NOT_IN_EVERY_SHELL: [(&str, &str); 24] = [
    ("[[", "[ ... ]"),
    ("((", "[ ... ] with -lt and its like"),
    ("<<<", "printf into a pipe"),
    ("<(", "a file or a pipe"),
    (">(", "a file or a pipe"),
    ("&>", ">file 2>&1"),
    ("|&", "2>&1 |"),
    ("$'", "printf"),
    ("==", "="),
    ("=~", "case"),
    ("=(", "positional parameters"),
    ("+=", "name=$name..."),
    ("//", "sed"),
    ("^^", "tr"),
    (",,", "tr"),
    ("{1..", "a while loop"),
    ("function ", "name() {"),
    ("local ", "a function whose body is ( ... )"),
    ("source ", ". ./file"),
    ("declare ", "a plain assignment"),
    ("pipefail", "a check of each command"),
    ("echo -", "printf"),
    ("printf -v", "name=$(printf ...)"),
    ("read -a", "IFS and set --"),
];
const NOT_ON_MACOS: [(&str, &str); 6] = [
    ("flock", "mkdir or mv, which happen whole"),
    ("setsid", "a plain &"),
    ("mv -T", "mv of a file to its full path"),
    ("readlink -f", "cd and pwd"),
    ("sed -i", "sed into a new file"),
    ("stat -c", "ls or [ ... ]"),
];

fn what_not_every_system_knows(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut in_quotes = false;
    for (at, line) in script.lines().enumerate() {
        if !in_quotes && line.trim_start().starts_with('#') {
            continue;
        }
        let mut code = String::new();
        for (part, text) in line.split('\'').enumerate() {
            if part > 0 {
                in_quotes = !in_quotes;
                code.push('\'');
            }
            if !in_quotes {
                code.push_str(text);
            }
        }
        for (word, instead) in NOT_IN_EVERY_SHELL.iter().chain(&NOT_ON_MACOS) {
            if code.contains(word) {
                found.push(format!("line {}: {word:?}: write {instead}", at + 1));
            }
        }
    }
    found
}

#[test]
fn the_script_holds_only_what_dash_and_the_bash_and_tools_of_macos_know() {
    let sums = format!("{}  wf-1.2.3-{}.tar.gz\n", checksum(b""), this_system());
    let script = Pinned::from_checksums(&sums).unwrap().launcher();
    assert_eq!(what_not_every_system_knows(&script), Vec::<String>::new());
    let blank = script.split('@').skip(1).step_by(2).find(|between| {
        !between.is_empty() && between.chars().all(|c| c.is_ascii_uppercase() || c == '_')
    });
    assert_eq!(blank, None, "fill it in Pinned::launcher");
    for (word, _) in NOT_IN_EVERY_SHELL.iter().chain(&NOT_ON_MACOS) {
        let with_it = format!("{script}\nif {word} x; then :; fi\n");
        assert_eq!(what_not_every_system_knows(&with_it).len(), 1, "{word}");
    }
    let quoted = "# [[ in a comment\nawk '\n  a == b { x += 1 }\n' && echo 'a == b'\n";
    assert_eq!(what_not_every_system_knows(quoted), Vec::<String>::new());
}

#[test]
fn only_the_checksums_of_one_release_are_pinned() {
    let sum = "Ab".repeat(32);
    let of = |archives: &[&str]| {
        let lines: String = archives
            .iter()
            .map(|archive| format!("{sum}  {archive}\n"))
            .collect();
        Pinned::from_checksums(&lines)
    };
    let linux = "wf-0.2.0-rc.1-x86_64-unknown-linux-musl.tar.gz";
    let mac = "wf-0.2.0-rc.1-aarch64-apple-darwin.tar.gz";
    let script = of(&[linux, "wf-0.2.0-rc.1.zip", mac]).unwrap().launcher();
    for line in [
        String::from("version=0.2.0-rc.1"),
        format!(
            "  x86_64-unknown-linux-musl) echo {} ;;",
            sum.to_lowercase()
        ),
        format!("  aarch64-apple-darwin) echo {} ;;", sum.to_lowercase()),
        String::from("systems='aarch64-apple-darwin, x86_64-unknown-linux-musl'"),
    ] {
        assert!(script.lines().any(|held| held == line), "{line}: {script}");
    }
    let refused = |listed: anyhow::Result<Pinned>, why: &str| {
        let said = listed.unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
    };
    refused(of(&[]), "no archive of wf");
    refused(
        of(&["wf-0.2.0';x;'-x86_64-unknown-linux-musl.tar.gz"]),
        "no archive of wf",
    );
    refused(of(&[linux, linux]), "twice");
    refused(
        of(&[linux, "wf-0.3.0-aarch64-apple-darwin.tar.gz"]),
        "wf 0.2.0-rc.1 and of wf 0.3.0",
    );
    refused(
        Pinned::from_checksums(&format!("$(x)  {linux}\n")),
        "no SHA-256 checksum",
    );
}

#[test]
fn a_wf_sh_that_wf_did_not_write_stays_and_its_own_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let pin = |version: &str| {
        let line = format!("{}  wf-{version}-{}.tar.gz\n", checksum(b""), this_system());
        Pinned::from_checksums(&line).unwrap().write_at(dir.path())
    };
    assert_eq!(pin("1.2.3").unwrap().done, Written::Added);
    assert_eq!(pin("1.2.3").unwrap().done, Written::Unchanged);
    assert_eq!(pin("1.2.4").unwrap().done, Written::Updated);
    let path = dir.path().join("wf.sh");
    os::write_program(&path, "#!/bin/sh\necho mine\n").unwrap();
    let refused = pin("1.2.4").unwrap_err().to_string();
    assert!(refused.contains("move it away"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
}

#[test]
fn a_launcher_is_read_back_as_what_it_pins_and_a_changed_one_that_could_run_more_is_not() {
    let sums = format!(
        "{0}  wf-1.2.3-aarch64-apple-darwin.tar.gz\n{0}  wf-1.2.3-{1}.tar.gz\n",
        checksum(b""),
        "x86_64-unknown-linux-musl"
    );
    let pinned = Pinned::from_checksums(&sums)
        .unwrap()
        .released_at("https://mirror.example/download");
    let script = pinned.launcher();
    assert_eq!(Pinned::from_launcher(&script).unwrap(), pinned);
    for (held, instead) in [
        ("version=1.2.3", "version=1.2.3;x"),
        ("example/download'", "example/'$(x)'download'"),
        ("written by wf", "written by me"),
        (&checksum(b""), "0a"),
    ] {
        let changed = script.replace(held, instead);
        assert_ne!(changed, script, "{held}");
        assert!(Pinned::from_launcher(&changed).is_err(), "{instead}");
    }
}
