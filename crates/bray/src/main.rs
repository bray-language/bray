#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    bray_platform::exit_on_panic();

    bray::run(std::env::args_os())
}
