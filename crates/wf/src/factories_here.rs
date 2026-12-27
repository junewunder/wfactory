use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use store::Store;

use crate::commands::DATABASE_FILE;
use crate::logging::STATE_DIR_NAME;

mod shown;

pub use shown::show;
pub(crate) use shown::{counted, on_one_line};

const LIST: &str = "factories";
const IN_THE_HOME: &str = ".local/state/wf";
const ENTRY: &str = "json";
const DIGITS: usize = 16;
const SHARED_TEMPORARY: [&str; 2] = ["/tmp", "/var/tmp"];

static THIS_FACTORY: OnceLock<String> = OnceLock::new();

pub fn name_this_factory(name: &str) {
    THIS_FACTORY.get_or_init(|| name.to_owned());
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub factory: Option<String>,
    pub repository: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub store: String,
}

#[derive(Debug)]
pub struct Unreadable {
    pub file: PathBuf,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoriesHere {
    dir: PathBuf,
    of_a_test: bool,
}

pub(crate) struct KeptHere {
    pub(crate) dir: PathBuf,
    pub(crate) of_a_test: bool,
}

impl KeptHere {
    pub(crate) fn of_this_process() -> Option<KeptHere> {
        let (dir, of_a_test) = match os::Admits::asked(std::env::var_os(os::ADMISSION_DIR_ENV)) {
            os::Admits::ApartIn(world) => (PathBuf::from(world), true),
            os::Admits::Nothing { .. } => return None,
            os::Admits::WithTheMachine => {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|home| home.is_absolute())?;
                (home.join(IN_THE_HOME), false)
            }
        };
        Some(KeptHere { dir, of_a_test })
    }
}

impl FactoriesHere {
    pub fn of_this_process() -> Option<FactoriesHere> {
        let kept = KeptHere::of_this_process()?;
        Some(FactoriesHere {
            dir: kept.dir.join(LIST),
            of_a_test: kept.of_a_test,
        })
    }

    pub(crate) fn is_entry(&self, file: &Path) -> bool {
        file.parent() == Some(&self.dir)
            && file.extension() == Some(OsStr::new(ENTRY))
            && file.file_stem().is_some_and(|stem| {
                stem.len() == DIGITS && stem.as_bytes().iter().all(u8::is_ascii_hexdigit)
            })
    }

    pub fn file_of(&self, state_dir: &Path) -> PathBuf {
        let digest = format!("{:x}", Sha256::digest(state_dir.as_os_str().as_bytes()));
        self.dir.join(&digest[..DIGITS]).with_extension(ENTRY)
    }

    pub(crate) fn factory_of(&self, state_dir: &Path) -> Option<String> {
        read(&self.file_of(state_dir)).ok()?.factory
    }

    pub fn all(&self) -> std::io::Result<Vec<Result<Listed, Unreadable>>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut files = entries
            .map(|entry| Ok(entry?.path()))
            .collect::<std::io::Result<Vec<PathBuf>>>()?;
        files.retain(|file| file.extension() == Some(OsStr::new(ENTRY)));
        files.sort();
        Ok(files
            .into_iter()
            .map(|file| read(&file).map_err(|why| Unreadable { file, why }))
            .collect())
    }

    fn enter(
        &self,
        state_dir: &Path,
        store: &str,
        factory: Option<&str>,
        repository: impl FnOnce() -> Option<PathBuf>,
    ) -> anyhow::Result<()> {
        let file = self.file_of(state_dir);
        let before = read(&file).ok();
        let factory = factory
            .map(str::to_owned)
            .or_else(|| before.as_ref()?.factory.clone());
        let known = before
            .as_ref()
            .and_then(|before| before.repository.clone())
            .filter(|repository| repository.is_dir());
        let listed = Listed {
            factory,
            repository: known.or_else(repository),
            state_dir: state_dir.to_path_buf(),
            store: store.to_owned(),
        };
        if before.as_ref() == Some(&listed) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        let partial = tempfile::NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&partial, &listed)?;
        partial.persist(&file)?;
        tracing::info!(name: "factories_here.entered", file = %file.display(), "factories_here.entered");
        self.forget_where_it_was(&listed)
    }

    fn forget_where_it_was(&self, moved: &Listed) -> anyhow::Result<()> {
        for other in self.all()?.into_iter().flatten() {
            if other.store == moved.store
                && other.state_dir != moved.state_dir
                && !other.state_dir.join(DATABASE_FILE).exists()
            {
                std::fs::remove_file(self.file_of(&other.state_dir))?;
            }
        }
        Ok(())
    }

    fn takes(&self, state_dir: &Path, temporary: &[PathBuf]) -> bool {
        let is_temporary = |path: &Path| temporary.iter().any(|above| path.starts_with(above));
        let list = self
            .dir
            .ancestors()
            .find_map(|above| above.canonicalize().ok())
            .unwrap_or_else(|| self.dir.clone());
        let is_in_another_factory = state_dir
            .ancestors()
            .skip(1)
            .any(|above| above.join(DATABASE_FILE).exists());
        let would_be_a_change_in_a_checkout =
            self.of_a_test && list.ancestors().any(os::has_checkout);
        !is_in_another_factory
            && !would_be_a_change_in_a_checkout
            && (!is_temporary(state_dir) || is_temporary(&list))
    }
}

fn read(file: &Path) -> Result<Listed, String> {
    let text = std::fs::read(file).map_err(|error| error.to_string())?;
    serde_json::from_slice(&text).map_err(|error| error.to_string())
}

fn temporary_folders() -> Vec<PathBuf> {
    SHARED_TEMPORARY
        .iter()
        .map(PathBuf::from)
        .chain([std::env::temp_dir()])
        .filter_map(|folder| folder.canonicalize().ok())
        .collect()
}

fn repository_around(state_dir: &Path) -> Option<PathBuf> {
    state_dir
        .parent()
        .filter(|top| state_dir.ends_with(STATE_DIR_NAME) && os::has_checkout(top))
        .map(Path::to_path_buf)
        .or_else(|| crate::logging::main_checkout().ok())
}

pub fn enter(state_dir: &Path, store: &Store) {
    if std::env::var_os(os::OTHER_FACTORIES_ENV).is_some() {
        return;
    }
    let Some(here) = FactoriesHere::of_this_process() else {
        return;
    };
    let entered = state_dir
        .canonicalize()
        .map_err(anyhow::Error::from)
        .and_then(|state_dir| {
            if !here.takes(&state_dir, &temporary_folders()) {
                return Ok(());
            }
            here.enter(
                &state_dir,
                &store.id().to_string(),
                THIS_FACTORY.get().map(String::as_str),
                || repository_around(&state_dir),
            )
        });
    if let Err(error) = entered {
        tracing::info!(name: "factories_here.not_entered", why = format!("{error:#}"), "factories_here.not_entered");
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{FactoriesHere, Listed};

    const STORE: &str = "one";

    fn state_in(folder: &Path) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("state.db"), "").unwrap();
        folder.canonicalize().unwrap()
    }

    fn listed(here: &FactoriesHere) -> Vec<Listed> {
        here.all()
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_temporary_state_enters_only_a_temporary_list_and_one_inside_another_factory_enters_none() {
        let world = tempfile::tempdir().unwrap();
        let root = world.path().canonicalize().unwrap();
        let temporary = [root.join("tmp")];
        let of_the_person = FactoriesHere {
            dir: root.join("home/factories"),
            of_a_test: false,
        };
        let of_a_test = FactoriesHere {
            dir: root.join("tmp/world/factories"),
            of_a_test: true,
        };
        std::fs::create_dir_all(root.join("home")).unwrap();
        let of_a_tests_factory = state_in(&root.join("tmp/world/.wf"));
        let real = state_in(&root.join("home/project/.wf"));
        let of_a_trial = state_in(&real.join("trials/one"));
        assert!(!of_the_person.takes(&of_a_tests_factory, &temporary));
        assert!(of_a_test.takes(&of_a_tests_factory, &temporary));
        assert!(of_the_person.takes(&real, &temporary));
        assert!(!of_the_person.takes(&of_a_trial, &temporary));
    }

    #[test]
    fn a_test_whose_folder_is_in_a_git_checkout_has_no_list_and_a_home_that_is_one_keeps_its_list()
    {
        let world = tempfile::tempdir().unwrap();
        let root = world.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join(".git/refs")).unwrap();
        let state = state_in(&root.join(".wf"));
        for (dir, of_a_test, taken) in [
            ("factories", true, false),
            ("below/factories", true, false),
            (".local/state/wf/factories", false, true),
        ] {
            let here = FactoriesHere {
                dir: root.join(dir),
                of_a_test,
            };
            assert_eq!(here.takes(&state, &[]), taken, "{dir}");
        }
    }

    #[test]
    fn a_factory_keeps_its_name_and_repository_when_plain_wf_opens_it_from_elsewhere() {
        let world = tempfile::tempdir().unwrap();
        let here = FactoriesHere {
            dir: world.path().join("factories"),
            of_a_test: true,
        };
        let state = state_in(&world.path().join("state"));
        let repository = || Some(world.path().to_path_buf());
        here.enter(&state, STORE, Some("toy"), repository).unwrap();
        let first = listed(&here);
        here.enter(&state, STORE, None, || panic!("it is known"))
            .unwrap();
        assert_eq!(listed(&here), first);
        assert_eq!(first[0].factory.as_deref(), Some("toy"));
        assert_eq!(first[0].repository, repository());
    }

    #[test]
    fn a_factory_that_moved_is_listed_once_and_a_copy_beside_it_is_listed_too() {
        let world = tempfile::tempdir().unwrap();
        let here = FactoriesHere {
            dir: world.path().join("factories"),
            of_a_test: true,
        };
        let first = state_in(&world.path().join("first"));
        let copy = state_in(&world.path().join("copy"));
        for state in [&first, &copy] {
            here.enter(state, STORE, Some("toy"), || None).unwrap();
        }
        assert_eq!(listed(&here).len(), 2);
        let moved = world.path().canonicalize().unwrap().join("moved");
        std::fs::rename(&first, &moved).unwrap();
        here.enter(&moved, STORE, Some("toy"), || None).unwrap();
        let mut left: Vec<PathBuf> = listed(&here).into_iter().map(|at| at.state_dir).collect();
        left.sort();
        assert_eq!(left, [copy, moved]);
    }
}
