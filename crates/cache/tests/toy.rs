#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use cache::{Cache, Entry, Key};
use machines::entry::State;
use store::Store;
use uuid::Uuid;

const ROLE: &str = "CACHE_TOY_ROLE";
const ROOT: &str = "CACHE_TOY_ROOT";
const STOP_AFTER: &str = "CACHE_TOY_STOP_AFTER_GROUPS";
const ANALYSER: &str = "CACHE_TOY_ANALYSER";
const GROUP_TAKES: &str = "CACHE_TOY_GROUP_MS";
const KILLED: i32 = 9;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new(graph: &[(&str, &[&str], &[&str])]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        drop(Store::open(&state.join(cache::STATE_DATABASE), Uuid::from_u128(1)).unwrap());
        for (node, deps, lines) in graph {
            let at = dir.path().join("graph").join(node);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("deps"), deps.join("\n")).unwrap();
            std::fs::write(at.join("source.txt"), lines.join("\n")).unwrap();
        }
        World { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn run(&self, run: &str, env: &[(&str, &str)]) -> Child {
        let mut command = Command::new(std::env::args().next().unwrap());
        command
            .args(["--exact", "toy_walk", "--nocapture", "--test-threads", "1"])
            .env(ROLE, run)
            .env(ROOT, self.root())
            .stdout(std::process::Stdio::null());
        for (name, value) in env {
            command.env(name, value);
        }
        command.spawn().unwrap()
    }

    fn walk(&self, run: &str, env: &[(&str, &str)]) -> i32 {
        self.run(run, env).wait().unwrap().code().unwrap_or(-1)
    }

    fn events(&self, run: &str) -> Vec<String> {
        std::fs::read_to_string(self.root().join("events").join(run))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn written(&self, run: &str) -> Vec<String> {
        self.events(run)
            .into_iter()
            .filter_map(|event| event.strip_prefix("wrote ").map(String::from))
            .collect()
    }
}

fn graph_of(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut graph = BTreeMap::new();
    for found in std::fs::read_dir(root.join("graph")).unwrap() {
        let found = found.unwrap();
        let deps = std::fs::read_to_string(found.path().join("deps")).unwrap();
        graph.insert(
            found.file_name().to_string_lossy().into_owned(),
            deps.lines()
                .filter(|dep| !dep.is_empty())
                .map(String::from)
                .collect(),
        );
    }
    graph
}

struct Walk {
    root: PathBuf,
    out: PathBuf,
    cache: Cache,
    events: std::fs::File,
    keys: BTreeMap<String, Key>,
    groups_left: Option<u32>,
}

impl Walk {
    fn say(&mut self, event: &str) {
        writeln!(self.events, "{event}").unwrap();
    }

    fn node(&mut self, node: &str, graph: &BTreeMap<String, Vec<String>>) {
        if self.keys.contains_key(node) {
            return;
        }
        for dep in &graph[node] {
            self.node(dep, graph);
        }
        let source = self.root.join("graph").join(node).join("source.txt");
        let analyser = std::env::var(ANALYSER).unwrap_or_else(|_| String::from("1"));
        let mut builder = self
            .cache
            .key("summary")
            .unwrap()
            .file(&source)
            .value("analyser", &analyser);
        for dep in &graph[node] {
            builder = builder.depends_on_copy(self.out.join(dep));
        }
        let key = builder.build().unwrap();
        let out = self.out.join(node);
        let _ = std::fs::remove_dir_all(&out);
        let mut groups_left = self.groups_left;
        let mut said = Vec::new();
        match self.cache.entry(&key).unwrap() {
            Entry::Hit(hit) => {
                hit.copy_to(&out).unwrap();
                said.push(format!("hit {node}"));
            }
            Entry::Miss(writer) => {
                let scratch = writer.scratch_dir().unwrap();
                let lines: Vec<String> = std::fs::read_to_string(&source)
                    .unwrap()
                    .lines()
                    .map(String::from)
                    .collect();
                let mut summary = String::new();
                for (at, line) in lines.iter().enumerate() {
                    let group = scratch.join(format!("group-{at}"));
                    if group.exists() {
                        said.push(format!("resumed {node} {at}"));
                    } else {
                        if groups_left == Some(0) {
                            for event in &said {
                                writeln!(self.events, "{event}").unwrap();
                            }
                            std::process::exit(KILLED);
                        }
                        groups_left = groups_left.map(|left| left - 1);
                        if let Ok(ms) = std::env::var(GROUP_TAKES) {
                            std::thread::sleep(std::time::Duration::from_millis(
                                ms.parse().unwrap(),
                            ));
                        }
                        let partial = scratch.join(format!(".group-{at}.partial"));
                        std::fs::write(&partial, line.to_uppercase()).unwrap();
                        std::fs::rename(&partial, &group).unwrap();
                    }
                    summary.push_str(&std::fs::read_to_string(&group).unwrap());
                    summary.push('\n');
                }
                std::fs::create_dir_all(&out).unwrap();
                std::fs::write(out.join("summary.txt"), summary).unwrap();
                std::fs::write(out.join("made-by"), std::process::id().to_string()).unwrap();
                writer.commit(&out).unwrap();
                said.push(format!("wrote {node}"));
            }
        }
        self.groups_left = groups_left;
        for event in said {
            self.say(&event);
        }
        self.keys.insert(node.to_owned(), key);
    }
}

#[test]
fn toy_walk() {
    let Ok(run) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(std::env::var(ROOT).unwrap());
    std::fs::create_dir_all(root.join("events")).unwrap();
    let events = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("events").join(&run))
        .unwrap();
    let mut walk = Walk {
        cache: Cache::open(&root.join("state")).unwrap(),
        root: root.clone(),
        out: root.join("out").join(&run),
        events,
        keys: BTreeMap::new(),
        groups_left: std::env::var(STOP_AFTER)
            .ok()
            .map(|left| left.parse().unwrap()),
    };
    let graph = graph_of(&root);
    for node in graph.keys() {
        walk.node(node, &graph);
    }
}

const GRAPH: &[(&str, &[&str], &[&str])] = &[
    ("core", &[], &["a", "b", "c", "d"]),
    ("alloc", &["core"], &["e", "f"]),
    ("std", &["alloc", "core"], &["g", "h", "i"]),
    ("app", &["std"], &["j"]),
];

fn sorted(mut nodes: Vec<String>) -> Vec<String> {
    nodes.sort();
    nodes
}

#[test]
fn a_cold_walk_writes_every_node_and_a_second_writes_none() {
    let world = World::new(GRAPH);
    assert_eq!(world.walk("cold", &[]), 0);
    assert_eq!(
        sorted(world.written("cold")),
        ["alloc", "app", "core", "std"]
    );
    assert_eq!(world.walk("warm", &[]), 0);
    assert!(
        world.written("warm").is_empty(),
        "{:?}",
        world.events("warm")
    );
    assert_eq!(world.events("warm").len(), 4);
    assert_eq!(
        std::fs::read_to_string(world.root().join("out/warm/std/summary.txt")).unwrap(),
        "G\nH\nI\n"
    );
}

#[test]
fn a_walk_killed_partway_leaves_no_entry_for_its_node_and_the_next_walk_resumes_it_from_its_scratch_folder()
 {
    let world = World::new(GRAPH);
    assert_eq!(world.walk("killed", &[(STOP_AFTER, "8")]), KILLED);
    assert_eq!(sorted(world.written("killed")), ["alloc", "core"]);
    let cache_state = world.root().join("state");
    let store = Store::open(&cache_state.join(cache::STATE_DATABASE), Uuid::from_u128(1)).unwrap();
    let building: Vec<(String, String)> = store
        .sql()
        .unwrap()
        .prepare("SELECT name, state FROM build_entry WHERE state != 'published'")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        building,
        [(String::from("summary"), State::Building.to_string())]
    );
    assert_eq!(world.walk("after", &[]), 0);
    assert_eq!(sorted(world.written("after")), ["app", "std"]);
    let resumed: Vec<String> = world
        .events("after")
        .into_iter()
        .filter(|event| event.starts_with("resumed"))
        .collect();
    assert_eq!(resumed, ["resumed std 0", "resumed std 1"]);
    assert!(
        !cache::Entries::of(&cache_state)
            .scratch(world_key_of_std(&world).as_str())
            .exists()
    );
}

fn world_key_of_std(world: &World) -> String {
    let store = Store::open(
        &world.root().join("state").join(cache::STATE_DATABASE),
        Uuid::from_u128(1),
    )
    .unwrap();
    let marker = world
        .root()
        .join("out/after/std")
        .join(cache::COPIED_KEY_FILE);
    let key = std::fs::read_to_string(marker).unwrap();
    assert_eq!(
        cache::state_of(store.sql().unwrap(), &key).unwrap(),
        State::Published
    );
    key
}

#[test]
fn two_walks_started_together_write_each_node_once() {
    let world = World::new(GRAPH);
    let first = world.run("first", &[(GROUP_TAKES, "40")]);
    let second = world.run("second", &[(GROUP_TAKES, "40")]);
    for mut child in [first, second] {
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }
    let mut written = world.written("first");
    written.extend(world.written("second"));
    assert_eq!(sorted(written), ["alloc", "app", "core", "std"]);
    let mut hits = world.events("first");
    hits.extend(world.events("second"));
    assert_eq!(
        hits.iter().filter(|event| event.starts_with("hit")).count(),
        4
    );
}

#[test]
fn a_dependency_written_again_with_other_bytes_leaves_what_depends_on_it_a_hit() {
    let world = World::new(GRAPH);
    assert_eq!(world.walk("first", &[]), 0);
    let core = std::fs::read_to_string(
        world
            .root()
            .join("out/first/core")
            .join(cache::COPIED_KEY_FILE),
    )
    .unwrap();
    let state = world.root().join("state");
    let mut store = Store::open(&state.join(cache::STATE_DATABASE), Uuid::from_u128(1)).unwrap();
    let mut change = store.change().unwrap();
    cache::change_entry(
        &mut change,
        &core,
        cache::EntryChange::Prune {
            unused_since: jiff::Timestamp::MAX,
        },
        "test",
        "",
        jiff::Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    change.commit().unwrap();
    std::fs::remove_dir_all(cache::Entries::of(&state).entry(&core)).unwrap();
    assert_eq!(world.walk("second", &[]), 0);
    assert_eq!(world.written("second"), ["core"]);
    let made_by = |run: &str| {
        std::fs::read_to_string(world.root().join("out").join(run).join("core/made-by")).unwrap()
    };
    assert_ne!(made_by("first"), made_by("second"));
}

#[test]
fn a_new_analyser_writes_every_node_again() {
    let world = World::new(GRAPH);
    assert_eq!(world.walk("old", &[]), 0);
    assert_eq!(world.walk("new", &[(ANALYSER, "2")]), 0);
    assert_eq!(world.written("new").len(), 4);
}

#[test]
fn a_changed_source_writes_its_node_and_what_depends_on_it_and_nothing_else() {
    let world = World::new(GRAPH);
    assert_eq!(world.walk("before", &[]), 0);
    std::fs::write(world.root().join("graph/alloc/source.txt"), "e\nchanged").unwrap();
    assert_eq!(world.walk("after", &[]), 0);
    assert_eq!(sorted(world.written("after")), ["alloc", "app", "std"]);
}
