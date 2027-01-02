//! Checks that the cost of a check grows in proportion to the program.
//!
//! Real programs are much larger than the programs of the other tests, so an algorithm that looks at the whole program
//! once per statement would only show at a user. Each test checks a generated program in three sizes, each twice as large
//! as the one before, and compares how much memory the compiler asks for. Unlike time, that number is the same in every
//! run and on every machine.

#[path = "../support/fixtures.rs"]
#[expect(dead_code, reason = "this target needs only a few of the shared fixtures")]
mod test_support;

mod allocation;
mod arithmetic;
mod bodies;
mod chains;
mod declarations;
mod tables;

use bray_compilation::{
    Compilation, CompilationOptions, CompilationRequest, PackageInterfaceExportRequest, SelectedTarget, WorkerBudget,
};
use bray_package_interface::{
    InterfaceLanguageRevision, InterfaceProductIdentity, InterfaceProductKind, PackageInterfaceIdentity,
};
use bray_symbols::{PackageVersion, ProductKind};

/// Checks the program that `source` gives for `size`, twice `size` and four times `size`.
fn assert_grows_with_the_program(size: usize, source: impl Fn(usize) -> String) {
    assert_grows(size, source, |compilation| {
        let diagnostics = compilation.check_diagnostics();

        assert!(diagnostics.is_empty(), "the generated program must be correct: {diagnostics:?}");
    });
}

/// Does some work for the program that `source` gives for `size`, twice `size` and four times `size`.
///
/// The step from the second to the third size adds twice as much program as the step from the first to the second, so it
/// must also need about twice as much memory. An algorithm that is quadratic in the size needs four times as much. A
/// little more than twice as much is fine, because tables grow in jumps. The comparison of steps leaves out what every
/// check needs, whatever the size of its program is.
fn assert_grows(size: usize, source: impl Fn(usize) -> String, work: impl Fn(&Compilation)) {
    let _alone = allocation::alone();

    // The first check of a process also builds what all later ones share.
    allocated_by(&source(1), &work);

    let [first, second, third] = [size, 2 * size, 4 * size].map(|size| allocated_by(&source(size), &work));

    let (small, large) = (second - first, third - second);

    assert!(
        large * 2 < small * 5,
        "the work for {size}, {} and {} parts must grow with their number, but it asked for {first}, {second} and {third} bytes",
        2 * size,
        4 * size,
    );
}

fn allocated_by(source: &str, work: impl Fn(&Compilation)) -> usize {
    let before = allocation::allocated();
    let compilation = library(source);

    work(&compilation);

    allocation::allocated() - before
}

/// Returns a library package with an interface for other packages.
fn library(source: &str) -> Compilation {
    let identity = PackageInterfaceIdentity::try_new(
        test_support::package_identity(),
        PackageVersion::try_new("0.0.0").expect("the version of the package is valid"),
        InterfaceProductIdentity::try_new("library").expect("the product identity is valid"),
        InterfaceProductKind::Library,
        "public",
    )
    .expect("the interface identity is valid");

    let options = CompilationOptions::new(WorkerBudget::serial(), ProductKind::Library, SelectedTarget::baseline())
        .with_native_link_inputs([test_support::native_library()]);

    Compilation::load(
        CompilationRequest::with_options(
            test_support::package_identity(),
            test_support::source_inputs(&[source]),
            options,
        )
        .with_package_interface_export(PackageInterfaceExportRequest::new(identity, InterfaceLanguageRevision::new(0))),
    )
}

/// Returns `count` numbered parts of a program, each on a line of its own.
fn repeated(count: usize, part: impl Fn(usize) -> String) -> String {
    (0..count).map(part).collect::<Vec<_>>().join("\n")
}
