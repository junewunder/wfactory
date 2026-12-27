use clap::Subcommand;
use tracker::{QuestionOption, QuestionRef};

use crate::unit_name::{UnitName, VALUE_NAME};

#[derive(Debug, Subcommand)]
pub enum QuestionCommand {
    #[command(
        about = "Add a question, open until answered or withdrawn; units name it as q:<name> or q:<id> in --needs",
        after_help = "A question with no options is answered with a note alone, as a sign-off. With options, the answer picks one of their keys, and each option says what choosing it changes."
    )]
    Add {
        #[arg(help = "What the operator is asked, such as \"Keep the old API?\"")]
        title: String,
        #[arg(
            long,
            help = "A name units can use instead of its id: lowercase letters, digits and dashes with a letter, such as api-review"
        )]
        name: Option<String>,
        #[arg(
            long,
            default_value = "",
            help = "What the operator needs to know to answer"
        )]
        detail: String,
        #[arg(
            long = "option",
            value_name = "KEY=LABEL::CHANGES",
            help = "One choice: its key, its label and what choosing it changes, such as keep=\"Keep it\"::\"callers stay as they are\"; two or more, or none"
        )]
        options: Vec<QuestionOption>,
        #[arg(
            long,
            value_name = "KEY",
            help = "The option to take if the operator has no view"
        )]
        default: Option<String>,
        #[arg(
            long = "blocks",
            value_name = VALUE_NAME,
            help = "A unit, by its id, its key, OWNER/REPO#N or issue:N, that needs this question resolved before it is claimed; repeat for more"
        )]
        blocks: Vec<UnitName>,
    },
    #[command(
        about = "List questions, open ones first, each with how many unfinished units wait on it"
    )]
    List,
    #[command(about = "Show one question: its options, its answer and the units that need it")]
    Show {
        #[arg(
            value_name = "QUESTION",
            help = "The question: its name or id, with or without q:"
        )]
        question: QuestionRef,
    },
}

impl QuestionCommand {
    pub fn name(&self) -> &'static str {
        match self {
            QuestionCommand::Add { .. } => "tracker question add",
            QuestionCommand::List => "tracker question list",
            QuestionCommand::Show { .. } => "tracker question show",
        }
    }
}
