use clap::Args;
use clap::builder::NonEmptyStringValueParser;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::opened::{Draft, Opened, Section, open};
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::title_property;

pub const TITLE: &str = "For open: the title, in the form this repository's titles have. A call without a title and sections renews only the part on what was checked, for the newest commit of the pull request that is open";
const SECTIONS: &str = "For open: one text for each section of the repository's description template, or without a template for What changed, Why and How to try it. A call that leaves some out changes nothing and names them. Say nothing here of which checks passed: wf adds that from its record";
pub const BASE: &str = "The branch a pull request would merge into. Without it, the default branch, or for open and behind the one an open pull request already has";
const TEMPLATE: &str =
    "For open: the path of the template to fill, where the repository has several";
const CLOSES: &str = "For open: the number of the issue that merging it closes. In a later call another number takes the place of the one wf wrote, and without a number that one stays";
const READY: &str = "For open: mark a draft ready for review. Only after the person said yes to it";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    #[arg(long, help = TITLE)]
    #[serde(default)]
    title: Option<String>,
    #[arg(long = "section", value_name = "HEADING=TEXT", help = SECTIONS, value_parser = section)]
    #[serde(default)]
    sections: Vec<Section>,
    #[arg(long, value_name = "BRANCH", help = BASE, value_parser = NonEmptyStringValueParser::new())]
    #[serde(default)]
    base: Option<String>,
    #[arg(long, value_name = "PATH", help = TEMPLATE)]
    #[serde(default)]
    template: Option<String>,
    #[arg(long, value_name = "ISSUE", help = CLOSES, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    closes: Option<u64>,
    #[arg(long, help = READY)]
    #[serde(default)]
    ready: bool,
}

fn section(given: &str) -> Result<Section, String> {
    let (heading, text) = given
        .split_once('=')
        .ok_or("give the section's heading, = and its text")?;
    Ok(Section {
        heading: heading.to_owned(),
        text: text.to_owned(),
    })
}

impl Verb for Open {
    const NAME: &'static str = "open";
    const ABOUT: &'static str = "Push this branch and open its pull request in the repository's own form, or update the one that is open, with a part on what was checked on exactly this commit that wf writes from its record. What a person wrote in the description stays. Without a title and sections it renews that part alone";

    fn properties() -> Value {
        json!({
            "title": title_property(),
            "sections": {
                "type": "array",
                "description": SECTIONS,
                "items": {
                    "type": "object",
                    "properties": {
                        "heading": {"type": "string", "description": "The section's heading, as the template has it"},
                        "text": {"type": "string", "description": "What stands under it, in Markdown"},
                    },
                    "required": ["heading", "text"],
                    "additionalProperties": false,
                },
            },
            "base": {"type": "string", "minLength": 1, "description": BASE},
            "template": {"type": "string", "description": TEMPLATE},
            "closes": {"type": "integer", "minimum": 1, "description": CLOSES},
            "ready": {"type": "boolean", "default": false, "description": READY},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        let opened = opened(
            checkout,
            &Draft {
                title: self.title.clone(),
                sections: self.sections.clone(),
                base: self.base.clone(),
                template: self.template.clone(),
                closes: self.closes,
                ready: self.ready,
            },
        )?;
        Ok(Said {
            answer: opened.human().into(),
            json: serde_json::to_value(&opened)?,
            exit: 0,
        })
    }
}

pub fn opened(checkout: &Checkout<'_>, draft: &Draft) -> anyhow::Result<Opened> {
    open(checkout, draft)
}
