use experiments::{Id, Parent, Relation};
use wf::clap::{self, Args};

#[derive(Args)]
#[group(multiple = false)]
pub struct Link {
    #[arg(
        long,
        value_name = "ID",
        help = "The experiment this one builds on, such as E-001"
    )]
    extends: Option<Id>,
    #[arg(long, value_name = "ID", help = "The experiment this one runs again")]
    reproduces: Option<Id>,
    #[arg(
        long,
        value_name = "ID",
        help = "The experiment whose finding this one disputes"
    )]
    contradicts: Option<Id>,
    #[arg(
        long,
        value_name = "ID",
        help = "The closed experiment this one is to be read instead of; at most one can replace it"
    )]
    replaces: Option<Id>,
}

impl Link {
    pub fn parent(&self) -> Option<Parent> {
        [
            (self.extends, Relation::Extends),
            (self.reproduces, Relation::Reproduces),
            (self.contradicts, Relation::Contradicts),
            (self.replaces, Relation::Replaces),
        ]
        .into_iter()
        .find_map(|(id, relation)| Some(Parent { id: id?, relation }))
    }
}
