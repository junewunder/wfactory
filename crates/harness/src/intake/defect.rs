mod fingerprint;

use serde::Deserialize;

const OBSERVED: &str = "Observed";
const TO_REPRODUCE: &str = "To reproduce";
const EXPECTED: &str = "Expected";
const SUSPECTED_CAUSE: &str = "Suspected cause (not verified)";
const COMMAND_IN_TITLE: usize = 80;
const OUTPUT_IN_TITLE: usize = 120;
const SHORTEST_FENCE: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Defect {
    pub observed: Observed,
    pub reproduce: Reproduce,
    pub expected: String,
    #[serde(default)]
    pub suspected_cause: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Observed {
    pub command: String,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reproduce {
    #[serde(default)]
    pub setup: Option<String>,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedDefect(Defect);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefectIssue {
    pub title: String,
    pub body: String,
}

impl Defect {
    pub fn check(self) -> Result<CheckedDefect, String> {
        let required = [
            (
                "observed.command",
                &self.observed.command,
                "write the command that was run, word for word",
            ),
            (
                "observed.output",
                &self.observed.output,
                "paste what the command printed, word for word, or give its exit status if it printed nothing",
            ),
            (
                "reproduce.command",
                &self.reproduce.command,
                "write the command that shows the defect again, which may be the one that was run",
            ),
            (
                "expected",
                &self.expected,
                "write what the command should have done",
            ),
        ];
        let optional = [
            ("reproduce.setup", &self.reproduce.setup),
            ("suspectedCause", &self.suspected_cause),
        ];
        let refusals: Vec<String> = required
            .into_iter()
            .filter(|(_, text, _)| is_blank(text))
            .map(|(field, _, fix)| format!("the defect's `{field}` is blank: {fix}"))
            .chain(
                optional
                    .into_iter()
                    .filter(|(_, text)| text.as_deref().is_some_and(is_blank))
                    .map(|(field, _)| {
                        format!("the defect's `{field}` is blank: write it, or leave it out")
                    }),
            )
            .collect();
        if refusals.is_empty() {
            Ok(CheckedDefect(self))
        } else {
            Err(refusals.join("\n"))
        }
    }
}

impl CheckedDefect {
    pub fn render(&self) -> DefectIssue {
        let Defect {
            observed,
            reproduce,
            expected,
            suspected_cause,
        } = &self.0;
        let setup = reproduce
            .setup
            .as_deref()
            .map(|setup| format!("{}\n\n", quote(setup)))
            .unwrap_or_default();
        let mut sections = vec![
            (
                OBSERVED,
                format!(
                    "This command was run:\n\n{}\n\nIt gave:\n\n{}",
                    fenced(&observed.command),
                    fenced(&observed.output)
                ),
            ),
            (
                TO_REPRODUCE,
                format!("{setup}{}", fenced(&reproduce.command)),
            ),
            (EXPECTED, quote(expected)),
        ];
        sections.extend(
            suspected_cause
                .as_deref()
                .map(|cause| (SUSPECTED_CAUSE, quote(cause))),
        );
        DefectIssue {
            title: title(observed),
            body: sections
                .into_iter()
                .map(|(heading, text)| format!("## {heading}\n\n{text}\n"))
                .collect::<Vec<String>>()
                .join("\n"),
        }
    }

    pub fn fingerprint(&self) -> String {
        fingerprint::of(
            &self.0.reproduce.command,
            first_line(&self.0.observed.output),
        )
    }
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn first_line(output: &str) -> &str {
    output
        .lines()
        .find(|line| !is_blank(line))
        .unwrap_or_default()
}

fn title(observed: &Observed) -> String {
    format!(
        "`{}`: {}",
        shortened(&observed.command, COMMAND_IN_TITLE),
        shortened(first_line(&observed.output), OUTPUT_IN_TITLE)
    )
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<&str>>().join(" ")
}

fn shortened(text: &str, most: usize) -> String {
    let text = on_one_line(text);
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

fn fenced(text: &str) -> String {
    let longest_run = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(SHORTEST_FENCE.max(longest_run + 1));
    format!("{fence}\n{}\n{fence}", text.trim_end())
}

fn quote(text: &str) -> String {
    text.trim()
        .lines()
        .map(|line| format!("> {line}").trim_end().to_owned())
        .collect::<Vec<String>>()
        .join("\n")
}

#[cfg(test)]
mod tests;
