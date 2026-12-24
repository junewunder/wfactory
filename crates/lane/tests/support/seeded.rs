use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use store::Store;
use uuid::Uuid;

use super::{GREETING, STORE_ID, git};

pub const ORIGIN: &str = "origin.git";
pub const FACTORY: &str = "factory";

struct Seeded {
    built_in: String,
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, Vec<u8>)>,
}

static REPOSITORIES: LazyLock<Seeded> = LazyLock::new(|| {
    let built = tempfile::tempdir().unwrap();
    let dir = built.path();
    let origin = dir.join(ORIGIN);
    let seed = dir.join("seed");
    let factory = dir.join(FACTORY);
    git(dir, &["init", "-q", "--bare", ORIGIN]);
    never_collects_garbage(&origin);
    git(dir, &["init", "-q", "seed"]);
    std::fs::write(seed.join(GREETING), "hello").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "seed"]);
    git(&seed, &["push", "-q", origin.to_str().unwrap(), "main"]);
    git(dir, &["clone", "-q", origin.to_str().unwrap(), FACTORY]);
    never_collects_garbage(&factory);
    let mut seeded = Seeded {
        built_in: dir.to_str().unwrap().to_owned(),
        dirs: Vec::new(),
        files: Vec::new(),
    };
    for repository in [ORIGIN, FACTORY] {
        seeded.keep(dir, Path::new(repository));
    }
    seeded
});

fn never_collects_garbage(repository: &Path) {
    git(repository, &["config", "maintenance.auto", "false"]);
    git(repository, &["config", "receive.autogc", "false"]);
}

impl Seeded {
    fn keep(&mut self, root: &Path, dir: &Path) {
        self.dirs.push(dir.to_owned());
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let entry = entry.unwrap();
            let path = dir.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                self.keep(root, &path);
            } else if path.extension().is_none_or(|kind| kind != "sample") {
                let content = std::fs::read(root.join(&path)).unwrap();
                self.files.push((path, content));
            }
        }
    }
}

pub fn repositories_in(dir: &Path) {
    copy_into(dir, ORIGIN, ORIGIN);
    clone_in(dir, FACTORY);
}

pub fn clone_in(dir: &Path, name: &str) {
    copy_into(dir, FACTORY, name);
    let config = dir.join(name).join(".git").join("config");
    let named = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        named.replace(&REPOSITORIES.built_in, dir.to_str().unwrap()),
    )
    .unwrap();
}

fn copy_into(dir: &Path, repository: &str, name: &str) {
    let to = dir.join(name);
    let inside = |path: &Path| path.strip_prefix(repository).ok().map(|path| to.join(path));
    for made in REPOSITORIES.dirs.iter().filter_map(|made| inside(made)) {
        std::fs::create_dir_all(made).unwrap();
    }
    for (path, content) in &REPOSITORIES.files {
        if let Some(path) = inside(path) {
            std::fs::write(path, content).unwrap();
        }
    }
}

static STORE: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let built = tempfile::tempdir().unwrap();
    let db = built.path().join("state.db");
    drop(Store::open(&db, Uuid::from_u128(STORE_ID)).unwrap());
    std::fs::read(&db).unwrap()
});

pub fn store_at(db: &Path) {
    std::fs::write(db, &*STORE).unwrap();
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "UPDATE meta SET value = lower(hex(randomblob(?2))) WHERE key = ?1",
            rusqlite::params![store::BRANCH_TAG_KEY, store::BRANCH_TAG_BYTES],
        )
        .unwrap();
}
