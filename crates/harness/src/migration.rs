use experiments::{Migrated, Migrations, Record, Route, Slug};
use wf::anyhow::Result;
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, Value, json};

const NAME: &str = "migration";

#[derive(Subcommand)]
enum Migration {
    Show(Show),
}

#[derive(Args)]
#[command(
    about = "Show which implementation is authoritative for each route of one migration, one route a line",
    long_about = "Show which implementation is authoritative for each route of one migration, one route a line. A route is one situation both implementations serve. One on the new side is followed by the experiments that proved it, one on the old side by what would advance it. What is proved for one route says nothing about the others, nor about a situation that is not listed: add that as a route on the old side."
)]
struct Show {
    #[arg(help = "The migration's slug: the name of its file, without .toml")]
    slug: Slug,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Migration::augment_subcommands(
            Command::new(NAME)
                .about("Read which of two implementations to trust where, from this checkout's migrations")
                .after_help("A migration is one tracked file, experiments/migrations/<slug>.toml, written by hand: a title, an [old] and a [new] with a name and a path each, and a [[route]] for each situation, with a name and authoritative = \"old\" or \"new\". A route on the old side says in advance_when what would advance it. One on the new side lists in evidence the ids of experiments closed as supported. The gate checks each file."),
        )
        .subcommand_required(true)
        .arg_required_else_help(true),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    match Migration::from_arg_matches(matches)? {
        Migration::Show(show) => show.run(hand),
    }
}

impl Show {
    fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let migrated = Migrations::of_checkout(hand.root()?).read(&self.slug)?;
        let routes = &migrated.migration.routes;
        let lines: Vec<String> = std::iter::once(migrated.migration.titled())
            .chain(routes.iter().map(|route| line(&migrated, route)))
            .collect();
        hand.show(&lines.join("\n"), &as_json(&migrated)?)
    }
}

fn line(migrated: &Migrated, route: &Route) -> String {
    let side = route.side();
    let implementation = migrated.migration.implementation(side);
    let because = match route {
        Route::Old { advance_when, .. } => {
            format!("advances when: {}", on_one_line(advance_when))
        }
        Route::New { .. } => {
            let evidence: Vec<String> = migrated.evidence(route).map(Record::title).collect();
            format!("evidence: {}", evidence.join(", "))
        }
    };
    format!(
        "  {}  {side}: {} at {}  {because}",
        route.name(),
        on_one_line(&implementation.name),
        implementation.path
    )
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn as_json(migrated: &Migrated) -> Result<Value> {
    let migration = &migrated.migration;
    let routes = migration
        .routes
        .iter()
        .map(|route| {
            let mut shown = serde_json::to_value(route)?;
            if let Route::New { .. } = route {
                shown["evidence"] = migrated
                    .evidence(route)
                    .map(crate::experiment::named)
                    .collect();
            }
            Ok(shown)
        })
        .collect::<Result<Vec<Value>>>()?;
    Ok(json!({
        "slug": migration.slug(),
        "title": migration.titled(),
        "old": migration.old,
        "new": migration.new,
        "routes": routes,
    }))
}
