use std::io::ErrorKind;
use std::path::{Component, Path};

use crate::Memory;

const OWN_CGROUPS: &str = "/proc/self/cgroup";
pub(crate) const OF_THE_MOUNT_ALONE: &str = "";
const NO_LIMIT: &str = "max";
const SO_HIGH_IT_IS_NO_LIMIT: u64 = 1 << 60;

struct Hierarchy {
    controller: &'static str,
    limit: &'static str,
    in_use: &'static str,
    given_back_when_needed: &'static [&'static str],
}

const HIERARCHIES: [Hierarchy; 2] = [
    Hierarchy {
        controller: "",
        limit: "memory.max",
        in_use: "memory.current",
        given_back_when_needed: &["active_file", "inactive_file", "slab_reclaimable"],
    },
    Hierarchy {
        controller: "memory",
        limit: "memory.limit_in_bytes",
        in_use: "memory.usage_in_bytes",
        given_back_when_needed: &["total_active_file", "total_inactive_file"],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Allowed {
    pub(crate) limit: u64,
    pub(crate) left: u64,
}

pub(crate) type AllowedOrNot = Result<Option<Allowed>, String>;

pub(crate) fn own_cgroups() -> String {
    std::fs::read_to_string(OWN_CGROUPS).unwrap_or_default()
}

pub(crate) fn allowed_in(mount: &Path, own_cgroups: &str) -> AllowedOrNot {
    let mut smallest: Option<Allowed> = None;
    for hierarchy in &HIERARCHIES {
        let mount = mount.join(hierarchy.controller);
        for group in hierarchy.own_group(own_cgroups).ancestors() {
            if let Some(found) = hierarchy.allowed_at(&mount.join(group))? {
                smallest = Some(smallest.map_or(found, |before| Allowed {
                    limit: before.limit.min(found.limit),
                    left: before.left.min(found.left),
                }));
            }
        }
    }
    Ok(smallest)
}

pub(crate) fn no_more_than(
    machines: Memory,
    allowed: AllowedOrNot,
    of: impl Fn(Allowed) -> u64,
) -> Memory {
    match (machines, allowed) {
        (Memory::Known { bytes }, Ok(Some(allowed))) => Memory::Known {
            bytes: bytes.min(of(allowed)),
        },
        (Memory::Known { .. }, Err(why)) => Memory::Unknown { why },
        (machines, _) => machines,
    }
}

impl Hierarchy {
    fn own_group<'text>(&self, own_cgroups: &'text str) -> &'text Path {
        let group = own_cgroups.lines().find_map(|line| {
            let (controllers, group) = line.split_once(':')?.1.split_once(':')?;
            controllers
                .split(',')
                .any(|controller| controller == self.controller)
                .then(|| Path::new(group.trim_start_matches('/')))
        });
        group
            .filter(|group| {
                group
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            })
            .unwrap_or(Path::new(""))
    }

    fn allowed_at(&self, group: &Path) -> AllowedOrNot {
        let Some(limit) = read_if_there(&group.join(self.limit))? else {
            return Ok(None);
        };
        if limit.trim() == NO_LIMIT {
            return Ok(None);
        }
        let limit = bytes_in(&limit, &group.join(self.limit))?;
        if limit >= SO_HIGH_IT_IS_NO_LIMIT {
            return Ok(None);
        }
        let in_use = group.join(self.in_use);
        let in_use = match read_if_there(&in_use)? {
            Some(text) => bytes_in(&text, &in_use)?,
            None => return Err(format!("{} is not there", in_use.display())),
        };
        let stat = read_if_there(&group.join(crate::MEMORY_STAT))?.unwrap_or_default();
        let given_back = stat
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(name, _)| self.given_back_when_needed.contains(name))
            .filter_map(|(_, bytes)| bytes.trim().parse::<u64>().ok())
            .fold(0, u64::saturating_add);
        Ok(Some(Allowed {
            limit,
            left: limit.saturating_sub(in_use.saturating_sub(given_back)),
        }))
    }
}

fn read_if_there(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

fn bytes_in(text: &str, path: &Path) -> Result<u64, String> {
    let text = text.trim();
    text.parse()
        .map_err(|_| format!("{} gave {text:?}, not a number of bytes", path.display()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Allowed, allowed_in, no_more_than};
    use crate::Memory;

    fn group(mount: &Path, group: &str, files: &[(&str, &str)]) {
        let dir = mount.join(group);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }

    #[test]
    fn the_smallest_limit_from_the_own_group_up_to_the_mount_counts_and_files_are_given_back() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path();
        assert_eq!(allowed_in(mount, "0::/a/b\n"), Ok(None));
        group(
            mount,
            "a/b",
            &[("memory.max", "max\n"), ("memory.current", "9\n")],
        );
        assert_eq!(allowed_in(mount, "0::/a/b\n"), Ok(None));
        group(
            mount,
            "a",
            &[
                ("memory.max", "1000\n"),
                ("memory.current", "300\n"),
                (
                    "memory.stat",
                    "anon 100\nfile 200\ninactive_file 150\nactive_file 40\n",
                ),
            ],
        );
        let of_a = Allowed {
            limit: 1000,
            left: 890,
        };
        assert_eq!(allowed_in(mount, "0::/a/b\n"), Ok(Some(of_a)));
        assert_eq!(allowed_in(mount, "0::/c\n"), Ok(None));
        group(
            mount,
            "",
            &[("memory.max", "1200\n"), ("memory.current", "1100\n")],
        );
        let both = Allowed {
            limit: 1000,
            left: 100,
        };
        assert_eq!(allowed_in(mount, "0::/a/b\n"), Ok(Some(both)));
        for outside in ["0::/../../a\n", ""] {
            let of_the_mount = allowed_in(mount, outside).unwrap().unwrap();
            assert_eq!(of_the_mount.limit, 1200, "{outside:?}");
        }
    }

    #[test]
    fn a_container_with_the_older_hierarchies_has_its_limit_at_the_mount_of_the_memory_one() {
        let dir = tempfile::tempdir().unwrap();
        let own = "9:cpu,cpuacct:/docker/made-up\n4:memory:/docker/made-up\n0::/\n";
        let files = |limit| {
            [
                ("memory.limit_in_bytes", limit),
                ("memory.usage_in_bytes", "50\n"),
                ("memory.stat", "inactive_file 1\ntotal_inactive_file 20\n"),
            ]
        };
        group(dir.path(), "memory", &files("9223372036854771712\n"));
        assert_eq!(allowed_in(dir.path(), own), Ok(None));
        group(dir.path(), "memory", &files("100\n"));
        let allowed = Allowed {
            limit: 100,
            left: 70,
        };
        assert_eq!(allowed_in(dir.path(), own), Ok(Some(allowed)));
    }

    #[test]
    fn the_smaller_of_machine_and_group_counts_and_a_limit_that_cannot_be_read_is_unknown() {
        let known = |bytes| Memory::Known { bytes };
        let allowed = Ok(Some(Allowed { limit: 9, left: 5 }));
        let left = |allowed: Allowed| allowed.left;
        assert_eq!(no_more_than(known(7), allowed.clone(), left), known(5));
        assert_eq!(no_more_than(known(3), allowed, left), known(3));
        assert_eq!(no_more_than(known(3), Ok(None), left), known(3));

        let dir = tempfile::tempdir().unwrap();
        group(dir.path(), "", &[("memory.max", "lots\n")]);
        let unread = no_more_than(known(3), allowed_in(dir.path(), ""), left);
        assert!(
            matches!(&unread, Memory::Unknown { why } if why.contains("memory.max gave \"lots\"")),
            "{unread:?}"
        );
    }
}
