use super::built_fixture::BuiltFixture;
use super::core::{BuildMode, NativeAuditTarget, build_fixtures, product_output};

/// The reports of `panic-places.bray`. Its functions say in their names which places the callee keeps.
const PLACES: &str = "\
panic at panic-places.bray:204:5: first
panic at panic-places.bray:120:9: raised
panic at panic-places.bray:125:9: integer overflow: the result of the addition does not fit in u8
panic at panic-places.bray:130:9: raised
panic at panic-places.bray:49:12: raised
panic at panic-places.bray:49:12: raised
panic at panic-places.bray:29:9: raised
panic at panic-places.bray:150:5: too many
panic at panic-places.bray:155:9: raised
panic at panic-places.bray:165:9: raised
panic at panic-places.bray:175:9: raised
panic at panic-places.bray:107:21: raised
";

const AWAITED: &str = "panic at awaited-panic-places.bray:22:15: raised\n";

/// Checks that an index or a range outside its array or slice panics, that the panic runs cleanup and that a catch block
/// receives it.
pub(super) fn audit_index_checks(native: NativeAuditTarget<'_>) -> Result<(), String> {
    audit_both_modes(
        native,
        "xtask/fixtures/native-execution/sync-index-checks.bray",
        "index checks",
        0,
        "",
    )
}

/// Checks that the report of a panic names the caller of a callable with `@track_caller`, and the place of the panic for
/// every other callable.
pub(super) fn audit_panic_places(native: NativeAuditTarget<'_>) -> Result<(), String> {
    audit_both_modes(
        native,
        "xtask/fixtures/native-execution/panic-places.bray",
        "places of panics",
        1,
        PLACES,
    )?;

    audit_both_modes(
        native,
        "xtask/fixtures/native-execution/awaited-panic-places.bray",
        "places of awaited panics",
        1,
        AWAITED,
    )
}

fn audit_both_modes(
    native: NativeAuditTarget<'_>,
    source: &str,
    name: &str,
    status: i32,
    stderr: &str,
) -> Result<(), String> {
    for mode in [BuildMode::Debug, BuildMode::Release] {
        let fixture = BuiltFixture::build("bray-native-build-modes-", native.target, |output| {
            build_fixtures(native, output, mode, None, &[source])
        })?;

        let output = product_output(fixture.executable(), name)?;
        let written = String::from_utf8_lossy(&output.stderr);

        // The C runtime of Windows ends lines with a carriage return too.
        if output.status.code() != Some(status) || !written.lines().eq(stderr.lines()) {
            return Err(xtask::command::failure(
                &format!("{name} in a {mode:?} build ({})", fixture.executable().display()),
                &output,
            ));
        }
    }

    Ok(())
}
