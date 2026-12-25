use std::path::{Path, PathBuf};

use super::work_tree::{WorkTree, has_linked_trees};
use crate::hook::{Event, Moment};

const MOVES_TO_THE_NEXT_WORD: [&str; 3] = ["cd", "pushd", "-C"];
const HOME: [&str; 3] = ["~/", "$HOME/", "${HOME}/"];

pub fn trees(event: &Event, repository: Option<&str>) -> Vec<WorkTree> {
    let mut found: Vec<WorkTree> = WorkTree::around(&event.folder).into_iter().collect();
    let (Moment::BeforeTool(call) | Moment::AfterTool { call, .. }) = &event.moment else {
        return found;
    };
    if !repository.is_some_and(has_linked_trees) {
        return found;
    }
    let edited = event
        .app
        .edited_files(call)
        .into_iter()
        .map(|file| event.folder.join(file));
    let named = event
        .app
        .shell_command(call)
        .map(|command| places_named_in(command, &event.folder))
        .unwrap_or_default();
    for place in edited.into_iter().chain(named) {
        found.extend(WorkTree::around(&place));
    }
    found
}

fn places_named_in(command: &str, folder: &Path) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut at = folder.to_path_buf();
    let mut before = "";
    let mut places = Vec::new();
    let quoted = command.split(['"', '\'']);
    let words = command.split(|c: char| c.is_whitespace() || ";|&<>()\"'=`".contains(c));
    for word in words.filter(|word| !word.is_empty()) {
        let place = placed(word, &at, home.as_deref());
        if MOVES_TO_THE_NEXT_WORD.contains(&before) && place.is_dir() {
            at.clone_from(&place);
        }
        places.push(placed(word, folder, home.as_deref()));
        places.push(place);
        before = word;
    }
    places.extend(quoted.map(|text| placed(text, folder, home.as_deref())));
    places.sort_unstable();
    places.dedup();
    places.retain(|place| {
        place.parent().is_some_and(|parent| parent != folder) || place.join(".git").exists()
    });
    places
}

fn placed(word: &str, at: &Path, home: Option<&Path>) -> PathBuf {
    let below_home = HOME.iter().find_map(|named| word.strip_prefix(named));
    match (below_home, home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => at.join(word),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::places_named_in;

    #[test]
    fn a_command_names_a_folder_however_it_gets_there() {
        let world = tempfile::tempdir().unwrap();
        let (repo, other) = (world.path().join("repo"), world.path().join("other tree"));
        for folder in [&repo, &other] {
            std::fs::create_dir_all(folder.join("src")).unwrap();
        }
        let absolute = other.display();
        for command in [
            format!("cd '{absolute}' && make"),
            format!("cat > \"{absolute}/src/new.rs\" <<'END'\nfn main() {{}}\nEND"),
            String::from("git -C '../other tree' status"),
        ] {
            let named = places_named_in(&command, &repo);
            assert!(
                named.iter().any(|place| names(place, &other)),
                "{command}: {named:?}"
            );
        }
        std::fs::rename(&other, world.path().join("other")).unwrap();
        let other = world.path().join("other");
        for command in [
            "cd .. && touch other/src/a",
            "TREE=../other; cd $TREE",
            "git --work-tree=../other add .",
            "echo x >../other/src/a",
        ] {
            let named = places_named_in(command, &repo);
            assert!(
                named.iter().any(|place| names(place, &other)),
                "{command}: {named:?}"
            );
        }
    }

    fn names(place: &Path, tree: &Path) -> bool {
        place
            .ancestors()
            .filter_map(|folder| folder.canonicalize().ok())
            .any(|folder| folder == tree.canonicalize().unwrap())
    }
}
