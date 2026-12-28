//! Child processes of the compiler tools, the typed failures of their operations, and the end of a tool that panics.

#![deny(unsafe_code)]

mod error;
mod panic;
mod process;

pub use error::{PlatformError, PlatformErrorKind, PlatformOperation};
pub use panic::exit_on_panic;
pub use process::{
    NativeChildProcess, NativeExitStatus, NativePipeReader, NativePipeWriter, NativeProcessCommand,
    NativeProcessOutput, NativeStdio,
};
