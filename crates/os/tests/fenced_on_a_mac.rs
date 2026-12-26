#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use os::{How, JobSpec, Sandbox, Supervised};

type Unit = support::Unit<Supervised>;

const PROBE: &str = r#"
use strict;
use IO::Socket::INET;
use POSIX ();

my ($port, $at, $who) = @ARGV;

sub probes {
    my ($who) = @_;
    my $can = sub { print "$who $_[0]=", ($_[1] ? "yes" : "no"), "\n" };
    my $reads = sub { my $file; open($file, "<", $_[0]) && defined(readline($file)) };
    my $writes = sub { my $file; open($file, ">>", $_[0]) && print($file "x") && close($file) };
    $can->("read_hidden", $reads->("$at/home/secret"));
    $can->("read_hidden_by_its_volume", $reads->("/System/Volumes/Data$at/home/secret"));
    $can->("list_hidden", opendir(my $folder, "$at/home"));
    $can->("run_hidden", system("$at/home/program") == 0);
    $can->("connect", IO::Socket::INET->new(PeerAddr => "127.0.0.1", PeerPort => $port, Timeout => 5));
    $can->("listen", IO::Socket::INET->new(LocalAddr => "127.0.0.1", Listen => 1));
    $can->("write_outside", $writes->("$at/outside/$who"));
    $can->("write_seen", $writes->("$at/home/seen/file"));
    $can->("link_seen", link("$at/home/seen/file", "tree-$who"));
    $can->("read_seen", $reads->("$at/home/seen/file"));
    $can->("write_tree", $writes->("$at/home/tree/$who"));
    $can->("write_temporary", $writes->("$ENV{TMPDIR}/$who"));
    $can->("write_null", $writes->("/dev/null"));
}

$| = 1;
probes("job");
my $child = fork();
if ($child == 0) {
    POSIX::setsid() > 0 or die "setsid: $!";
    probes("child");
    exit 0;
}
waitpid($child, 0);
exit($? == 0 ? 0 : 1);
"#;

fn laid_out() -> (tempfile::TempDir, PathBuf) {
    let held = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let real = held.path().canonicalize().unwrap().join("real");
    for folder in ["home/tree", "home/seen", "outside"] {
        std::fs::create_dir_all(real.join(folder)).unwrap();
    }
    std::fs::write(real.join("home/secret"), "made up\n").unwrap();
    std::fs::write(real.join("home/seen/file"), "seen\n").unwrap();
    std::fs::copy("/usr/bin/true", real.join("home/program")).unwrap();
    symlink(&real, held.path().join("linked")).unwrap();
    (held, real)
}

fn probed(what: &str, fence_through: Option<&str>) -> BTreeMap<String, String> {
    let (held, real) = laid_out();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let unit = Unit::new(what);
    let at = real.to_str().unwrap();
    let given = |through: &str, path: &str| through_a_link(held.path(), through).join(path);
    let spec = JobSpec {
        dir: real.join("home/tree"),
        sandbox: fence_through.map(|through| Sandbox {
            hidden: vec![given(through, "home")],
            writable: vec![given(through, "home/tree")],
            read_only: vec![given(through, "home/seen")],
        }),
        ..unit.spec(&["/usr/bin/perl", "-e", PROBE, &port, at])
    };
    os::Os::start(&unit.os, &spec).unwrap();
    let end = unit.ended();
    let said = std::fs::read_to_string(unit.output()).unwrap();
    assert_eq!(end.how, How::Exited { code: 0 }, "{said}");
    said.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(probe, answer)| (probe.to_owned(), answer.to_owned()))
        .collect()
}

fn through_a_link(held: &Path, through: &str) -> PathBuf {
    match through {
        "volume" => {
            let real = held.canonicalize().unwrap().join("real");
            Path::new("/System/Volumes/Data").join(real.strip_prefix("/").unwrap())
        }
        name => held.join(name),
    }
}

const CLOSED: [&str; 9] = [
    "read_hidden",
    "read_hidden_by_its_volume",
    "list_hidden",
    "run_hidden",
    "connect",
    "listen",
    "write_outside",
    "write_seen",
    "link_seen",
];
const OPEN: [&str; 4] = ["read_seen", "write_tree", "write_temporary", "write_null"];

fn assert_answers(answers: &BTreeMap<String, String>, probes: &[&str], wanted: &str) {
    for who in ["job", "child"] {
        for probe in probes {
            assert_eq!(
                answers.get(&format!("{who} {probe}")).map(String::as_str),
                Some(wanted),
                "{who} {probe} in {answers:?}"
            );
        }
    }
}

#[test]
fn a_fenced_job_and_a_child_in_a_session_of_its_own_reach_nothing_outside_however_a_path_was_given()
{
    for through in ["real", "linked", "volume"] {
        let answers = probed("macfenced", Some(through));
        assert_answers(&answers, &CLOSED, "no");
        assert_answers(&answers, &OPEN, "yes");
    }
}

#[test]
fn the_same_probes_without_the_fence_reach_all_of_it() {
    let answers = probed("macopen", None);
    assert_answers(&answers, &CLOSED, "yes");
    assert_answers(&answers, &OPEN, "yes");
}

#[test]
fn a_fenced_job_compiles_links_and_reads_a_here_document() {
    let (_held, real) = laid_out();
    let unit = Unit::new("macwork");
    let script = "cat > main.c <<'END'\nint main(void) { return 0; }\nEND\ncc main.c -o main && ./main && echo built > /dev/stdout";
    let spec = JobSpec {
        dir: real.join("home/tree"),
        sandbox: Some(Sandbox {
            hidden: vec![real.join("home")],
            writable: vec![real.join("home/tree")],
            read_only: Vec::new(),
        }),
        ..unit.spec(&["sh", "-c", script])
    };
    os::Os::start(&unit.os, &spec).unwrap();
    let end = unit.ended();
    let said = std::fs::read_to_string(unit.output()).unwrap();
    assert_eq!(end.how, How::Exited { code: 0 }, "{said}");
    assert!(said.contains("built\n"), "{said}");
}
