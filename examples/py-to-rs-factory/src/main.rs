use std::process::ExitCode;

fn main() -> ExitCode {
    py_to_rs_factory::run_factory(
        env!("CARGO_BIN_NAME"),
        py_to_rs_factory::port,
        wf::revision!(),
    )
}
