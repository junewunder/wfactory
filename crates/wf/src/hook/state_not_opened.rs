use store::NotOpened;

pub const DIR: &str = "hook-state-not-opened";

pub fn is_why(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<store::Error>(),
            Some(
                store::Error::SchemaTooNew { .. }
                    | store::Error::RunOnAnotherBuild { .. }
                    | store::Error::MovingBack
                    | store::Error::Moved(_)
            )
        )
    })
}

pub fn text(not_opened: &NotOpened, factory: &str, build: Option<&[String]>) -> String {
    let NotOpened { found, open_run } = not_opened;
    let understood = store::SCHEMA_VERSION;
    let build = build.map_or_else(
        || String::from("build the factory there"),
        |words| format!("run `{}` there", words.join(" ")),
    );
    let (why, fix) = match open_run {
        Some(run) if *found < understood => (
            format!(", and the build that run {run} is open on is gone"),
            String::from("Run up from the main checkout, which moves the run onto its build"),
        ),
        _ => (
            String::new(),
            format!("Bring this checkout to the newest commit of the default branch and {build}"),
        ),
    };
    format!(
        "The guards of this repository's harness, {factory}, that need its state do not work in this session, and neither does anything else its hooks read there: no build here can open the state, which is at store version {found}, while this build is at {understood}{why}. A call such a guard would stop goes through. {fix}: the next call then has them again. This is said once."
    )
}
