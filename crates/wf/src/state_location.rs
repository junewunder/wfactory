use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
enum Location {
    Fine,
    Synced,
    Guarded,
}

impl Location {
    fn on_mac(state_dir: &Path, home: &Path) -> Self {
        let state_dir = state_dir
            .canonicalize()
            .unwrap_or_else(|_| state_dir.to_owned());
        let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
        let mobile = home.join("Library/Mobile Documents");
        if state_dir.starts_with(&mobile) {
            return Self::Synced;
        }
        for folder in ["Documents", "Desktop"] {
            if state_dir.starts_with(home.join(folder)) {
                return if mobile.join("com~apple~CloudDocs").join(folder).is_dir() {
                    Self::Synced
                } else {
                    Self::Guarded
                };
            }
        }
        if state_dir.starts_with(home.join("Downloads")) {
            return Self::Guarded;
        }
        Self::Fine
    }

    fn warning(&self) -> Option<&'static str> {
        match self {
            Self::Fine => None,
            Self::Synced => Some(
                "warning: iCloud Drive syncs wf's state and can damage its database, so move the checkout or set WF_STATE_DIR to a folder outside iCloud Drive.",
            ),
            Self::Guarded => Some(
                "macOS guards the folder holding wf's state and sessions over ssh may be refused, so move the checkout or set WF_STATE_DIR to a folder outside Documents, Desktop and Downloads.",
            ),
        }
    }
}

pub fn warning(state_dir: &Path) -> Option<&'static str> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    let home = Path::new(&home);
    if !home.is_absolute() {
        return None;
    }
    Location::on_mac(state_dir, home).warning()
}

pub fn warn(state_dir: &Path) {
    if let Some(line) = warning(state_dir) {
        crate::output::step(line);
    }
}

#[cfg(test)]
mod tests {
    use std::fs::create_dir_all;
    use std::os::unix::fs::symlink;

    use super::Location::{self, Fine, Guarded, Synced};

    #[test]
    fn only_the_home_folders_macos_guards_and_icloud_syncs_need_a_warning() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let location = |folder: &str| {
            let state = home.join(folder).join("repo/.wf");
            create_dir_all(&state).unwrap();
            Location::on_mac(&state, home)
        };
        for folder in ["Documents", "Desktop", "Downloads"] {
            assert_eq!(location(folder), Guarded, "{folder}");
        }
        for folder in [
            "Documents-old",
            "work/Documents",
            "Library/Mobile Documents-old",
        ] {
            assert_eq!(location(folder), Fine, "{folder}");
        }
        assert_eq!(location("Library/Mobile Documents/other"), Synced);
        let drive = home.join("Library/Mobile Documents/com~apple~CloudDocs");
        for folder in ["Documents", "Desktop", "Downloads"] {
            create_dir_all(drive.join(folder)).unwrap();
        }
        assert_eq!(location("Documents"), Synced);
        assert_eq!(location("Desktop"), Synced);
        assert_eq!(location("Downloads"), Guarded);
    }

    #[test]
    fn follow_the_checkout_link_and_the_state_link_to_where_the_database_lives() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let repo = home.join("Documents/repo");
        create_dir_all(repo.join(".wf")).unwrap();
        let link = home.join("checkout");
        symlink(&repo, &link).unwrap();
        assert_eq!(Location::on_mac(&link.join(".wf"), home), Guarded);
        let outside = home.join("state");
        create_dir_all(&outside).unwrap();
        symlink(&outside, repo.join("elsewhere")).unwrap();
        assert_eq!(Location::on_mac(&link.join("elsewhere"), home), Fine);
    }

    #[test]
    fn one_sentence_names_the_risk_and_both_ways_out() {
        assert_eq!(Fine.warning(), None);
        for (location, risk) in [
            (Synced, "damage"),
            (Guarded, "sessions over ssh may be refused"),
        ] {
            let line = location.warning().unwrap();
            assert!(line.contains(risk), "{line}");
            assert!(
                line.contains("move the checkout or set WF_STATE_DIR"),
                "{line}"
            );
            assert_eq!(line.matches('.').count(), 1, "{line}");
            assert_eq!(line.lines().count(), 1, "{line}");
        }
    }
}
