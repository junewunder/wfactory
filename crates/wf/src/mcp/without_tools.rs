use crate::declared_names::ReadFromFiles;
use crate::install::Install;

const SERVED_AS: &str = "mcp__wf__";
const GOES_ON_ABOUT_IT: [&str; 2] = ["call it ", "run it "];
const HEADING: &str = "The tools of this repository's harness do not reach this session, so use none of them. Its rules, without what is said of those tools:";

#[derive(Debug, Clone, Default)]
pub struct ToolsOffered {
    pub factory: String,
    pub install: Option<Install>,
    pub ground_rules: Vec<String>,
    pub tools: Vec<String>,
    pub script_tools: Vec<String>,
    pub from_files: ReadFromFiles,
    pub to_owners_sessions: Vec<&'static str>,
}

impl ToolsOffered {
    pub fn follows_jobs_with_a_tool(&self) -> bool {
        self.to_owners_sessions.contains(&lane::JOB_TOOL)
    }

    pub fn rules_without_tools(&self) -> Option<String> {
        let mut names: Vec<&str> = super::harness_tools().collect();
        names.extend(
            self.tools
                .iter()
                .chain(&self.script_tools)
                .map(String::as_str),
        );
        let rules: Vec<String> = self
            .ground_rules
            .iter()
            .flat_map(|rules| rules.lines())
            .map(|line| without(&names, line))
            .filter(|line| !line.is_empty())
            .collect();
        (!rules.is_empty()).then(|| format!("{HEADING}\n{}", rules.join("\n")))
    }
}

fn without(names: &[&str], line: &str) -> String {
    let mut kept = Vec::new();
    let mut left_out_before = false;
    for sentence in line.split_inclusive(". ") {
        let goes_on = left_out_before
            && GOES_ON_ABOUT_IT
                .iter()
                .any(|about| sentence.to_lowercase().contains(about));
        left_out_before = goes_on || names.iter().any(|name| is_named(name, sentence));
        if !left_out_before {
            kept.push(sentence);
        }
    }
    kept.concat().trim_end().to_owned()
}

fn is_named(tool: &str, sentence: &str) -> bool {
    let is_no_common_word = tool.contains('_');
    let words: Vec<&str> = sentence.split_whitespace().collect();
    words.iter().enumerate().any(|(at, word)| {
        let bare = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        let served = bare.strip_prefix(SERVED_AS);
        if served.unwrap_or(bare) != tool {
            return false;
        }
        let before = at.checked_sub(1).and_then(|before| words.get(before));
        let is_called =
            before.is_some_and(|before| matches!(before.to_lowercase().as_str(), "call" | "calls"));
        let ends_the_sentence = at + 1 == words.len()
            && before.is_some_and(|before| matches!(*before, "to" | "with" | "through"));
        is_no_common_word
            || served.is_some()
            || word.contains('`')
            || is_called
            || ends_the_sentence
    })
}

#[cfg(test)]
mod tests {
    use super::{HEADING, ToolsOffered};

    #[test]
    fn a_sentence_that_names_a_script_tool_is_left_out_too() {
        let offered = ToolsOffered {
            ground_rules: vec![String::from("Call say_when first. Fold by hand.")],
            script_tools: vec![String::from("say_when")],
            ..ToolsOffered::default()
        };
        assert_eq!(
            offered.rules_without_tools(),
            Some(format!("{HEADING}\nFold by hand."))
        );
    }

    fn left_of(rules: &str) -> Option<String> {
        let offered = ToolsOffered {
            ground_rules: vec![rules.to_owned()],
            tools: vec![String::from("fold_map")],
            ..ToolsOffered::default()
        };
        let said = offered.rules_without_tools()?;
        Some(said.strip_prefix(HEADING).unwrap().trim_start().to_owned())
    }

    #[test]
    fn a_sentence_that_names_a_tool_is_left_out_and_the_others_stay_as_they_are() {
        assert_eq!(
            left_of(
                "Read AGENTS.md first. To run one test, call start_job with test. For a build, call it with build. Pass the id to job. Check with run_check. Never run it in the shell. A target with no job may run in the shell.\nUse `fold_map` (or mcp__wf__take). Take care to submit a clean diff."
            )
            .as_deref(),
            Some(
                "Read AGENTS.md first. A target with no job may run in the shell.\nTake care to submit a clean diff."
            )
        );
    }

    #[test]
    fn with_no_rule_left_there_is_nothing_to_tell_the_agent() {
        assert_eq!(left_of("Call fold_map before you fold."), None);
    }
}
