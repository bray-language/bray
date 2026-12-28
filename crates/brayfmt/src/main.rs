#![forbid(unsafe_code)]

mod command;
mod configuration;
mod diagnostic;

use std::process::ExitCode;

fn main() -> ExitCode {
    bray_platform::exit_on_panic();

    command::run(std::env::args_os())
}
