use std::sync::Arc;

use bray_compilation::{Compilation, DependencyInterfaceInput, SelectedTarget};
use bray_package_interface::{InterfaceLanguageRevision, PackageImplementationArtifact, encode_package_interface};
use bray_target::NativeTarget;

use super::command::BuildError;

/// Checks every native target at the same time and reports the errors in target order.
pub(super) fn try_for_each_native_target(
    operation: &str,
    check: impl Fn(NativeTarget, &SelectedTarget) -> Result<(), BuildError> + Sync,
) -> Result<(), BuildError> {
    // Target compilations are independent. Running them together keeps every worker busy through the serial stretches
    // of each compilation.
    std::thread::scope(|scope| {
        let checks = NativeTarget::ALL.map(|target| {
            let check = &check;

            scope.spawn(move || {
                xtask::progress::run(&format!("Checking {operation} for {}", target.as_str()), || {
                    check(target, &SelectedTarget::for_native(target))
                })
            })
        });

        // Join every thread before reporting a failure. On Windows, a process with LLVM loaded can hang if it exits
        // while another thread is still exiting.
        let results = checks.map(|check| check.join());

        results
            .into_iter()
            .try_for_each(|result| result.unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// Returns a checked library as an input of the packages that use it. It carries the bodies that they evaluate at compile
/// time, but no native code.
pub(crate) fn dependency_input(compilation: &Compilation, name: &str) -> Result<DependencyInterfaceInput, String> {
    let bundle = compilation
        .package_interface_export_bundle()
        .expect("the compilation of a library source check exports its interface")
        .as_ref()
        .map_err(|error| format!("could not export the package interface: {error:?}"))?;

    let interface = encode_package_interface(bundle)
        .map_err(|error| format!("could not encode the package interface: {error:?}"))?;

    let implementation = PackageImplementationArtifact::try_from_export_bundle(&interface, bundle)
        .map_err(|error| format!("could not encode the package implementation: {error:?}"))?;

    Ok(DependencyInterfaceInput::new(
        interface.identity().package().clone(),
        interface.identity().product().clone(),
        format!("{name}.brayi"),
        interface.shared_bytes(),
        InterfaceLanguageRevision::new(0),
    )
    .with_implementation_artifact(format!("{name}.brayimpl"), Arc::new(implementation)))
}
