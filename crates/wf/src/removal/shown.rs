use os::DiskUse;
use serde::Serialize;

use crate::disk_usage::in_words;
use crate::output::Render;

const NAMED_OF_A_KIND: usize = 5;
const MIB: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Entries,
    Launcher,
    GitHook,
    Service,
    Harness,
    Private,
    WorkTree,
    Branch,
    Ref,
    BuildFolder,
    Program,
    Settings,
    Readings,
    JobRecords,
    Cached,
    MachineList,
    FileTrust,
    State,
}

impl Kind {
    fn in_words(self) -> &'static str {
        match self {
            Kind::Entries => "entries in agent apps' settings",
            Kind::Launcher => "launchers",
            Kind::GitHook => "git hooks",
            Kind::Service => "services",
            Kind::Harness => "the harness",
            Kind::Private => "your private harness, in the state directory",
            Kind::WorkTree => "work trees, in the state directory",
            Kind::Branch => "branches of units",
            Kind::Ref => "refs of wf",
            Kind::BuildFolder => "output of builds, in the git directory",
            Kind::Program => "program on the PATH",
            Kind::Settings => "machine settings",
            Kind::Readings => "usage and GitHub readings",
            Kind::JobRecords => "records of jobs on this machine",
            Kind::Cached => "cached programs and build digests",
            Kind::MachineList => "entry in this machine's list of factories",
            Kind::FileTrust => "acceptance of the commands in wf.toml",
            Kind::State => "state directory",
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct Item {
    pub(super) kind: Kind,
    pub(super) what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) used: Option<DiskUse>,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Removal {
    pub(super) removed: bool,
    #[serde(skip)]
    pub(super) machine: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) repositories: Vec<String>,
    pub(super) items: Vec<Item>,
    pub(super) in_the_way: Vec<String>,
    pub(super) stays: Vec<String>,
}

fn lines(under: &str, each: &[String]) -> String {
    if each.is_empty() {
        return String::new();
    }
    let each: String = each.iter().map(|one| format!("  {one}\n")).collect();
    format!("{under}\n{each}")
}

impl Removal {
    pub(super) fn refusal(&self) -> String {
        lines("removed nothing, because of this:", &self.in_the_way)
            .trim_end()
            .to_owned()
    }

    fn of_each_kind(&self) -> String {
        let limit = if self.machine {
            usize::MAX
        } else {
            NAMED_OF_A_KIND
        };
        self.items
            .chunk_by(|one, next| one.kind == next.kind)
            .map(|of_a_kind| {
                let mut used = DiskUse::default();
                for item in of_a_kind.iter().filter_map(|item| item.used.as_ref()) {
                    used.add(item);
                }
                let has_a_size = of_a_kind.iter().any(|item| item.used.is_some());
                let size = if has_a_size {
                    match used.unread {
                        0 if used.bytes < MIB => String::from(", less than 1 MiB"),
                        _ => format!(", {}", in_words(&used)),
                    }
                } else {
                    String::new()
                };
                let named: String = of_a_kind
                    .iter()
                    .take(limit)
                    .map(|item| format!("    {}\n", item.what))
                    .collect();
                let more = match of_a_kind.len().saturating_sub(limit) {
                    0 => String::new(),
                    more => format!("    and {more} more, which --json names\n"),
                };
                format!(
                    "  {}: {}{size}\n{named}{more}",
                    of_a_kind[0].kind.in_words(),
                    of_a_kind.len()
                )
            })
            .collect()
    }
}

impl Render for Removal {
    fn human(&self) -> String {
        let repositories = lines(
            "repositories that keep their harness and how to remove it:",
            &self.repositories,
        );
        let stays = lines("stays:", &self.stays);
        if self.items.is_empty() && self.in_the_way.is_empty() {
            return format!("{repositories}there is nothing of wf to remove here\n{stays}");
        }
        let found = self.of_each_kind();
        if self.removed {
            return format!("{repositories}removed:\n{found}{stays}");
        }
        let in_the_way = lines(
            "in the way, so --yes removes nothing until it is settled:",
            &self.in_the_way,
        );
        let next = if self.in_the_way.is_empty() {
            "nothing was changed: --yes removes this\n"
        } else {
            "nothing was changed\n"
        };
        format!("{repositories}would remove:\n{found}{stays}{in_the_way}{next}")
    }
}
