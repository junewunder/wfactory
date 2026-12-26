use std::path::Path;

use wf::{
    Factory, FreshReviewer, PermissionMode, Plan, SessionEnv, Transcript, Worker, WorkerChoice,
};

pub const REVIEWER_ENV: &str = "TOOL_FACTORY_REVIEWER";
pub const HIT_THE_LIMIT: &str = "the usage limit is reached";
const READER: &str = "reader";
const LOOKS_FOR: &str = "Look for a greeting that greets nobody.";

struct Reader {
    script: String,
}

impl Worker for Reader {
    fn plan(&self) -> Option<Plan> {
        Some(Plan::Claude)
    }

    fn command(&self, _prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        match env.choice.permission_mode {
            Some(PermissionMode::ReadOnly) => Ok(vec![String::from("sh"), self.script.clone()]),
            other => Err(format!(
                "a reviewer only reads, and was started as {other:?}"
            )),
        }
    }

    fn read(&self, output: &Path) -> Transcript {
        let said = std::fs::read_to_string(output).unwrap_or_default();
        Transcript {
            limit_ended: said
                .contains(HIT_THE_LIMIT)
                .then(|| String::from(HIT_THE_LIMIT)),
            ..Transcript::default()
        }
    }
}

pub fn register(factory: Factory) -> Factory {
    let Ok(script) = std::env::var(REVIEWER_ENV) else {
        return factory;
    };
    factory
        .named_worker(READER, Reader { script })
        .offers_reviews(FreshReviewer::new(LOOKS_FOR).worker(WorkerChoice::named(READER)))
}
