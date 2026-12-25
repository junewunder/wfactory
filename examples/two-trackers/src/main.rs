use std::process::ExitCode;

fn main() -> ExitCode {
    two_trackers::factory(env!("CARGO_BIN_NAME")).main(wf::revision!())
}
