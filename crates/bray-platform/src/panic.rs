use std::ffi::c_int;

/// The exit code of a Rust program whose main thread panics.
const PANIC_EXIT_CODE: c_int = 101;

#[expect(unsafe_code, reason = "the standard library can't end the process without the cleanup of native libraries")]
// SAFETY: The C library of every supported host has `_exit` with this signature. It takes no memory and is safe to call
// from any thread.
unsafe extern "C" {
    /// Ends the process at once. `std::process::exit` would destroy the global data of LLVM first, while other threads
    /// still use it.
    safe fn _exit(code: c_int) -> !;
}

/// Makes a panic on any thread end the process right after it is reported.
///
/// A panic in a command-line tool is a bug that nothing recovers from. Ending the process here gives the same exit code
/// in every build, also where the profile aborts on a panic. No destructor runs, so files must only become visible
/// under their final name when they are complete.
pub fn exit_on_panic() {
    let report = std::panic::take_hook();

    std::panic::set_hook(Box::new(move |info| {
        report(info);
        _exit(PANIC_EXIT_CODE);
    }));
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::exit_on_panic;

    const CHILD: &str = "BRAY_TEST_EXIT_ON_PANIC_CHILD";

    #[test]
    fn a_panic_on_any_thread_is_reported_and_ends_the_process() {
        let output = Command::new(std::env::current_exe().expect("the test executable has a path"))
            .args([
                "--exact",
                "panic::tests::panicking_child",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("the child process starts");

        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(101), "{stderr}");
        assert!(stderr.contains("panic.rs") && stderr.contains("injected panic"), "{stderr}");
    }

    #[test]
    fn panicking_child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }

        exit_on_panic();

        let _ = std::thread::spawn(|| panic!("injected panic")).join();

        // Reached only when the panic did not end the process.
        std::process::exit(0);
    }
}
