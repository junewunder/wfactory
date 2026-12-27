use std::process::ExitCode;

use wf::Factory;

fn main() -> ExitCode {
    Factory::new("file-factory")
        .built_from("examples/file-factory/Cargo.toml", env!("CARGO_BIN_NAME"))
        .reads_wf_toml()
        .giving_guides_with(Some(guides::register))
        .main(wf::revision!())
}
