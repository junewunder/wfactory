use std::path::{Path, PathBuf};
use std::process::ExitCode;

use py_to_rs_factory::{Listing, SOURCES};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Cx, Factory, Hand, Outcome, Stop, Unit, anyhow};

const NOTHING_TO_WORK: &str = "this factory lists what a Python library does, and works no unit";
const LIBRARY: &str = "library";

fn main() -> ExitCode {
    Factory::new("py-to-rs-factory")
        .built_from("examples/py-to-rs-factory/Cargo.toml", env!("CARGO_BIN_NAME"))
        .program("unit", works_nothing)
        .command(
            Command::new("functions")
                .about("List every public name of a Python library, callees first, with what it calls, what it raises and why it cannot be ported")
                .after_help("It reads the source with python3's ast and runs none of it. Names are public by __all__, or else by having no leading underscore, or by both where something can change __all__ in a way that is not read or where it is bound only under a condition; an import from the library is listed where a package or a star import exports it, and in any other module when the name it brings in is not listed where it is defined. A private name is listed when a listed name needs it. A function that is handed on to be called, as to map, as a sort key or as a decorator inside a function, counts as called; so does the replacement given to re.sub, unless the source shows it is text. Names that need each other are one group.\n\nA name can be ported when it is a plain function and everything it calls is understood: another name that can be ported, or a name outside the library that is on a short list of those that give the same answer every time. The list is short on purpose: it names single functions by their full path, such as math.floor or decimal.Decimal, and never a whole module, because most modules hold some function whose answer depends on the process, the clock or the zone. Everything else outside the library is not understood, and refusing a function that could be ported is no fault. That holds for an import inside a function too, by the full path it brings in, and for an exception class from the library that is raised: it is understood only when its bases are and it binds no constructor. To add a name, check that its answer depends on its arguments alone, then write its full path in THE_SAME_EVERY_TIME in src/functions.py, with builtins. before a built-in name. A method goes in METHODS_THE_SAME_EVERY_TIME by the path through its class, such as builtins.str.strip, and is then understood on any value. A name that calls an argument also goes in CALLS_AN_ARGUMENT, one that changes its first argument in CHANGES_ITS_FIRST_ARGUMENT, and one whose answer is used up by reading it in USED_UP_BY_READING.\n\nA set written in the source is not understood, except after in, because its order can differ from run to run. A function that sets an attribute of anything but a name bound inside it, which a parameter is not, cannot be ported. A library value that anything changes after it is bound, that a function uses up, as next does, or that is given to a call that is not understood, is not settled, and what reads it cannot be ported. A function that changes or uses up a parameter's default, which Python makes once, cannot be ported either, even where it first gives the parameter another value. A change made through a second name for such a value, or by a library function it is passed to, is not followed. A library module or class counts as changed when setattr, delattr or a call that is not understood is given it, and so does every name of a module where the name that is set is not written in the source. A name ending in .* stands for the names of a module that only running it, or another module that sets names on it, would show.\n\nWith --json it prints one object with the field groups, a list of lists of names. Each name has name, public, file, line, signature, calls, reads, raises (each with line, exception and written), portable and reasons (each with why, says and what it is about).")
                .arg(
                    Arg::new(LIBRARY)
                        .value_name("DIR")
                        .default_value(SOURCES)
                        .value_parser(value_parser!(PathBuf))
                        .help("The folder that holds the library's packages and modules"),
                ),
            functions,
        )
        .main()
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}

fn functions(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let library = matches
        .get_one::<PathBuf>(LIBRARY)
        .map_or(Path::new(SOURCES), PathBuf::as_path);
    let listing = Listing::of(library, Path::new("python3")).map_err(anyhow::Error::from_boxed)?;
    hand.show(&listing.to_string(), &serde_json::to_value(&listing)?)
}
