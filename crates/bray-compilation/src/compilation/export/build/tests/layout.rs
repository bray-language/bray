use super::fixtures::{export, implementation_dependency, standard_library_compilation_with_options};
use crate::test_support::{assert_boolean_constants, core_library_dependency, package_identity, source_input};
use crate::{Compilation, CompilationOptions, CompilationRequest, SelectedTarget, WorkerBudget};

const PROVIDER: &str = r#"
module std.layout_fixture;
using core.memory;

@layout(c)
struct Record
{
    byte: u8;
    word: u64;
}

@layout(c)
struct Trailing
{
    byte: u8;
    words: [u64; ..];
}

const SIZE: usize = core.memory.size_of<Record>();
const LAYOUT: Result<core.memory.MemoryLayout, core.memory.MemoryLayoutError> =
    core.memory.layout_of<Record>(count = 3);

const func size<T>() -> usize
{
    return core.memory.size_of<T>();
}

const func trailing(pos count: usize, bytes: usize) -> bool
{
    match core.memory.trailing_layout_of<Trailing>(count = count)
    {
        case Ok(layout) { return layout.bytes == bytes && layout.align == 8; }
        case Error(_) { return false; }
    }
}
"#;

const CONSUMER: &str = r#"
module app;
using std.layout_fixture;
using core.memory;
const IMPORTED_SIZE: bool = std.layout_fixture.SIZE == 16;
const GENERIC: bool = std.layout_fixture.size<[u16; 3]>() == 6;
const TRAILING: bool = std.layout_fixture.trailing(3, bytes = 32);

const func correct_layout() -> bool
{
    match std.layout_fixture.LAYOUT
    {
        case Ok(layout) { return layout.bytes == 48 && layout.align == 8; }
        case Error(_) { return false; }
    }
}

const IMPORTED_LAYOUT: bool = correct_layout();
"#;

#[test]
#[ignore = "tier:exhaustive"]
fn constant_layout_queries_and_values_preserve_compiled_library_identity() {
    for target in bray_target::NativeTarget::ALL {
        let options = CompilationOptions::new(
            WorkerBudget::serial(),
            bray_symbols::ProductKind::Library,
            SelectedTarget::for_native(target),
        );

        let provider = standard_library_compilation_with_options([PROVIDER], options.clone());

        assert!(
            !provider.check_diagnostics().has_errors(),
            "{target:?}: {:?}",
            provider.check_diagnostics()
        );

        let consumer = Compilation::load(
            CompilationRequest::with_options(package_identity(), vec![source_input(CONSUMER, 0)], options)
                .with_dependency_interfaces([
                    core_library_dependency(&SelectedTarget::for_native(target)),
                    implementation_dependency(export(&provider)),
                ]),
        );

        assert_boolean_constants(
            &consumer,
            &[
                ("IMPORTED_SIZE", true),
                ("GENERIC", true),
                ("TRAILING", true),
                ("IMPORTED_LAYOUT", true),
            ],
        );
    }
}
