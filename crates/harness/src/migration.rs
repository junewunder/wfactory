use experiments::{Id, Migrated, Migrations, OldImplementation, Record, Returned, Route, Slug};
use wf::anyhow::Result;
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, Value, json};

const NAME: &str = "migration";

#[derive(Subcommand)]
enum Migration {
    Show(Show),
    Advance(Advance),
    Return(Return),
}

#[derive(Args)]
#[command(
    about = "Show which implementation is authoritative for each route of one migration, one route a line",
    long_about = "Show which implementation is authoritative for each route of one migration, one route a line. A route is one situation both implementations serve. One on the new side is followed by the experiments that proved it, one on the old side by what would advance it. Each time a route was moved back is on a line below it, with the reason and the evidence it had. What is proved for one route says nothing about the others, nor about a situation that is not listed: add that as a route on the old side."
)]
struct Show {
    #[arg(help = "The migration's slug: the name of its file, without .toml")]
    slug: Slug,
}

#[derive(Args)]
#[command(
    about = "Move one route to the new implementation, by an experiment that proved it there",
    long_about = "Move one route to the new implementation, by an experiment that proved it there. The other routes stay where they are: each is advanced by a call of its own."
)]
struct Advance {
    #[arg(help = "The migration's slug: the name of its file, without .toml")]
    slug: Slug,
    #[arg(help = "The route to advance, as migration show names it")]
    route: Slug,
    #[arg(
        long,
        value_name = "ID",
        help = "The experiment that proved the new implementation on this route, closed as supported, such as E-001"
    )]
    evidence: Id,
}

#[derive(Args)]
#[command(
    about = "Move one route back to the old implementation, keeping the evidence it had beside the reason",
    long_about = "Move one route back to the old implementation, keeping the evidence it had beside the reason. This also works while the gate refuses the checkout, as when the experiment behind a route is reopened: only a move that would itself break a rule is refused."
)]
struct Return {
    #[arg(help = "The migration's slug: the name of its file, without .toml")]
    slug: Slug,
    #[arg(help = "The route to move back, as migration show names it")]
    route: Slug,
    #[arg(
        long,
        value_name = "TEXT",
        help = "Why the new implementation is no longer to be trusted on this route"
    )]
    reason: String,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Migration::augment_subcommands(
            Command::new(NAME)
                .about("Read which of two implementations to trust where, from this checkout's migrations, and move one route at a time")
                .after_help("A migration is one tracked file, experiments/migrations/<slug>.toml, written by hand: a title, an [old] and a [new] with a name and a path each, and a [[route]] for each situation, with a name and authoritative = \"old\" or \"new\". A route on the old side says in advance_when what would advance it. One on the new side lists in evidence the ids of experiments closed as supported. migration advance and migration return move a route and leave the rest of the file as it is. The gate checks each file, and refuses a retirement of the old path while any route is on the old side."),
        )
        .subcommand_required(true)
        .arg_required_else_help(true),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    match Migration::from_arg_matches(matches)? {
        Migration::Show(show) => show.run(hand),
        Migration::Advance(advance) => advance.run(hand),
        Migration::Return(back) => back.run(hand),
    }
}

impl Show {
    fn run(&self, hand: &Hand<'_>) -> Result<()> {
        shown(
            hand,
            &Migrations::of_checkout(hand.root()?).read(&self.slug)?,
        )
    }
}

impl Advance {
    fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let migrations = Migrations::of_checkout(hand.root()?);
        shown(
            hand,
            &migrations.advance(&self.slug, &self.route, self.evidence)?,
        )
    }
}

impl Return {
    fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let migrations = Migrations::of_checkout(hand.root()?);
        shown(
            hand,
            &migrations.return_to_old(&self.slug, &self.route, &self.reason)?,
        )
    }
}

fn shown(hand: &Hand<'_>, migrated: &Migrated) -> Result<()> {
    let migration = &migrated.migration;
    let lines: Vec<String> = std::iter::once(migration.titled())
        .chain(migration.routes.iter().flat_map(|route| {
            let returned = route.returned().iter();
            std::iter::once(line(migrated, route))
                .chain(returned.map(|returned| line_of_return(migrated, returned)))
        }))
        .chain(line_of_old(migrated))
        .collect();
    hand.show(&lines.join("\n"), &as_json(migrated)?)
}

fn line(migrated: &Migrated, route: &Route) -> String {
    let side = route.side();
    let implementation = migrated.migration.implementation(side);
    let because = match route {
        Route::Old { advance_when, .. } if advance_when.trim().is_empty() => String::new(),
        Route::Old { advance_when, .. } => {
            format!("  advances when: {}", on_one_line(advance_when))
        }
        Route::New { evidence, .. } => format!("  evidence: {}", titles(migrated, evidence)),
    };
    format!(
        "  {}  {side}: {} at {}{because}",
        route.name(),
        on_one_line(&implementation.name),
        implementation.path
    )
}

fn line_of_return(migrated: &Migrated, returned: &Returned) -> String {
    format!(
        "    moved back: {}  evidence until then: {}",
        on_one_line(&returned.reason),
        titles(migrated, &returned.evidence)
    )
}

fn line_of_old(migrated: &Migrated) -> Option<String> {
    let old = &migrated.migration.old;
    let old = format!(
        "the old implementation, {} at {},",
        on_one_line(&old.name),
        old.path
    );
    match &migrated.old {
        OldImplementation::Needed => None,
        OldImplementation::NoLongerNeeded => Some(format!(
            "every route is on the new side, so {old} can be retired: delete it, then record that with experiment retire --path {}",
            migrated.migration.old.path
        )),
        OldImplementation::Retired(retirement) => Some(format!(
            "{old} is retired by {}",
            on_one_line(&retirement.titled())
        )),
    }
}

fn titles(migrated: &Migrated, evidence: &[Id]) -> String {
    let titles: Vec<String> = migrated.cited(evidence).map(Record::title).collect();
    titles.join(", ")
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn as_json(migrated: &Migrated) -> Result<Value> {
    let migration = &migrated.migration;
    let named = |evidence: &[Id]| -> Value {
        migrated
            .cited(evidence)
            .map(crate::experiment::named)
            .collect()
    };
    let routes = migration
        .routes
        .iter()
        .map(|route| {
            let mut shown = serde_json::to_value(route)?;
            if let Route::New { evidence, .. } = route {
                shown["evidence"] = named(evidence);
            }
            for (at, returned) in route.returned().iter().enumerate() {
                shown["returned"][at]["evidence"] = named(&returned.evidence);
            }
            Ok(shown)
        })
        .collect::<Result<Vec<Value>>>()?;
    let mut old = serde_json::to_value(&migration.old)?;
    old["can_be_retired"] = json!(migrated.old == OldImplementation::NoLongerNeeded);
    if let OldImplementation::Retired(retirement) = &migrated.old {
        old["retired_by"] = json!({ "id": retirement.id(), "title": retirement.titled() });
    }
    Ok(json!({
        "slug": migration.slug(),
        "title": migration.titled(),
        "old": old,
        "new": migration.new,
        "routes": routes,
    }))
}
