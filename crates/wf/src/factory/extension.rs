use serde::Serialize;

use super::Factory;

#[derive(Debug, Clone, Serialize)]
pub(super) struct Extension {
    pub(super) name: String,
    pub(super) wf_lacks: String,
}

impl Factory {
    #[track_caller]
    pub fn extends_wf(
        mut self,
        name: &str,
        wf_lacks: &str,
        register: impl FnOnce(Factory) -> Factory,
    ) -> Factory {
        assert!(
            !name.trim().is_empty() && !wf_lacks.trim().is_empty(),
            "extends_wf({name:?}, {wf_lacks:?}, ..) has to name the extension and say what wf lacks, so that someone can tell later whether wf has it"
        );
        assert!(
            self.extensions.iter().all(|other| other.name != name),
            "extends_wf({name:?}, ..) is called twice: give each extension a name of its own"
        );
        self.extensions.push(Extension {
            name: name.to_owned(),
            wf_lacks: wf_lacks.to_owned(),
        });
        register(self)
    }
}
