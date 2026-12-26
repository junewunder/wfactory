use std::collections::BTreeMap;
use std::path::Path;

use lane::KeptTexts;
use serde::Deserialize;

const OPEN: &str = "open";

#[derive(Debug, Clone, Deserialize)]
pub struct Standing {
    state: String,
    #[serde(default)]
    pull_request: Option<PullRequest>,
}

#[derive(Debug, Clone, Deserialize)]
struct PullRequest {
    merged_at: Option<String>,
}

impl Standing {
    pub fn is_closed(&self) -> bool {
        self.state != OPEN
    }

    pub fn merged_at(&self) -> Option<&str> {
        self.pull_request.as_ref()?.merged_at.as_deref()
    }

    pub fn is_a_pull_request(&self) -> bool {
        self.pull_request.is_some()
    }
}

pub struct OnGithub<'a> {
    gh: wf::Gh,
    root: &'a Path,
    never_asked: Option<String>,
    known: BTreeMap<u64, Result<Standing, String>>,
}

impl<'a> OnGithub<'a> {
    pub fn new(gh: &wf::Gh, root: &'a Path, state_dir: &Path) -> OnGithub<'a> {
        let never_asked = match KeptTexts::in_state_dir(state_dir) {
            Ok(None) => None,
            Ok(Some(_)) => Some(String::from(
                "this state directory is a trial's, which never reaches GitHub",
            )),
            Err(why) => Some(why),
        };
        OnGithub {
            gh: gh.impatient(),
            root,
            never_asked,
            known: BTreeMap::new(),
        }
    }

    pub fn standing(&mut self, number: u64) -> Result<Standing, String> {
        if let Some(why) = &self.never_asked {
            return Err(why.clone());
        }
        if let Some(known) = self.known.get(&number) {
            return known.clone();
        }
        let path = format!("repos/{{owner}}/{{repo}}/issues/{number}");
        let asking = self.gh.asking_about("issue", [number]);
        let read = match asking.run(self.root, &["api", &path]) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| {
                format!("GitHub's answer about #{number} cannot be read: {error}")
            }),
            Err(error) => {
                let why = one_line(&error.to_string());
                if error.says_nothing_about_the_work() {
                    self.never_asked = Some(why.clone());
                }
                Err(why)
            }
        };
        self.known.insert(number, read.clone());
        read
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
