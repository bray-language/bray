use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use bray_standard_library::{StandardLibraryArtifact, StandardLibraryArtifactKind, decode_standard_library_manifest};

use super::model::RetainedInput;

/// Finds the parts of the standard library that a linked program keeps.
pub(super) struct StandardLibraryProvenance {
    packages: Vec<PackageProvenance>,
    provider_symbols: BTreeMap<String, &'static str>,
}

/// The names by which a link map shows one package of the standard library.
struct PackageProvenance {
    identity: String,
    /// File names of the package implementation and of the static library.
    files: [String; 2],
    symbols: BTreeSet<String>,
}

impl StandardLibraryProvenance {
    pub(super) fn load(root: &Path, target: bray_target::NativeTarget) -> Result<Self, String> {
        let manifest_path = root.join(bray_standard_library::STANDARD_LIBRARY_MANIFEST_FILE_NAME);

        let bytes = std::fs::read(&manifest_path)
            .map_err(|error| format!("could not read {}: {error}", manifest_path.display()))?;

        let manifest = decode_standard_library_manifest(&bytes)
            .map_err(|error| format!("performance standard library is invalid: {error:?}"))?;

        let selected = manifest
            .targets()
            .iter()
            .find(|candidate| candidate.target().as_str() == target.as_str())
            .ok_or_else(|| "performance standard library does not contain the target".to_owned())?;

        let packages = selected
            .packages()
            .map(|package| {
                let implementation = package.implementation();
                let path = root.join(implementation.path());

                let archive = selected
                    .artifacts()
                    .iter()
                    .filter(|artifact| artifact.kind() == StandardLibraryArtifactKind::StaticLibrary)
                    .map(StandardLibraryArtifact::path)
                    .find(|path| library_name(path) == Some(package.identity()))
                    .ok_or_else(|| format!("missing static library of {}", package.identity()))?;

                let index = bray_package_interface::PackageArtifactInput::file(&path, None)
                    .load_implementation()
                    .map_err(|error| format!("could not load {}: {error:?}", path.display()))?
                    .native_artifact()
                    .map_err(|error| format!("could not read native index {}: {error:?}", path.display()))?
                    .ok_or_else(|| format!("missing native index {}", path.display()))?;

                let symbols = index
                    .units()
                    .iter()
                    .flat_map(|unit| unit.summary().defined_symbols().chain(unit.summary().fallback_symbols()))
                    .map(|name| name.as_str().to_owned())
                    .collect();

                Ok(PackageProvenance {
                    identity: package.identity().to_owned(),
                    files: [implementation.path().to_owned(), archive.to_owned()],
                    symbols,
                })
            })
            .collect::<Result<_, String>>()?;

        let provider_symbols = bray_runtime_interface::PlatformServiceRole::ALL
            .iter()
            .copied()
            .map(|role| {
                (
                    target.object_symbol_name(role.native_symbol()).into_owned(),
                    platform_provider_identity(role.family()),
                )
            })
            .collect();

        Ok(Self { packages, provider_symbols })
    }

    pub(super) fn retained_provenance(&self, map: &str, retained_inputs: &[RetainedInput]) -> Vec<String> {
        let symbols = crate::link_map::symbol_tokens(map).collect::<HashSet<_>>();

        let mut provenance = retained_inputs
            .iter()
            .filter_map(retained_input_identity)
            .collect::<BTreeSet<_>>();

        for package in &self.packages {
            let mut retained = retained_inputs
                .iter()
                .any(|input| package.files.iter().any(|file| input_matches_path(input, file)));

            for symbol in package.symbols.iter().filter(|symbol| symbols.contains(symbol.as_str())) {
                retained = true;

                if let Some(provider) = self.provider_symbols.get(symbol.as_str()) {
                    provenance.insert((*provider).to_owned());
                }
            }

            if retained {
                // The provenance outlives the library that it describes.
                provenance.insert(package.identity.clone());
            }
        }

        provenance.into_iter().collect()
    }
}

const fn platform_provider_identity(family: bray_runtime_interface::PlatformServiceFamily) -> &'static str {
    use bray_runtime_interface::PlatformServiceFamily as Family;

    match family {
        Family::Core => "bray_platform_core",
        Family::StandardStreams => "bray_platform_standard_streams",
        Family::Filesystem => "bray_platform_filesystem",
        Family::Process => "bray_platform_process",
        Family::Thread => "bray_platform_thread",
        Family::Temporal => "bray_platform_temporal",
        Family::DynamicLibrary => "bray_platform_dynamic",
    }
}

fn input_matches_path(input: &RetainedInput, expected: &str) -> bool {
    let actual = Path::new(&input.artifact).file_name();
    let expected = Path::new(expected);

    actual == expected.file_name() || actual == expected.file_stem()
}

fn retained_input_identity(input: &RetainedInput) -> Option<String> {
    input.member.as_ref()?;

    library_name(&input.artifact).filter(|name| !name.is_empty()).map(str::to_owned)
}

/// Returns the name of a static library without the prefix and the extension of its platform.
fn library_name(path: &str) -> Option<&str> {
    let stem = Path::new(path).file_stem()?.to_str()?;

    Some(stem.strip_prefix("lib").unwrap_or(stem))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{PackageProvenance, StandardLibraryProvenance, platform_provider_identity};
    use crate::performance::retention::retained_inputs_for_test;

    #[test]
    fn logical_provenance_uses_definitions_after_thin_lto_imports() {
        let library = StandardLibraryProvenance {
            packages: vec![PackageProvenance {
                identity: "std".to_owned(),
                files: ["std.brayimpl".to_owned(), "std.lib".to_owned()],
                symbols: BTreeSet::from(["bray_platform_standard_output_write".to_owned()]),
            }],
            provider_symbols: BTreeMap::from([(
                "bray_platform_standard_output_write".to_owned(),
                "bray_platform_standard_streams",
            )]),
        };

        let map = "LOAD bray_platform_process.lib\n\
            bray_platform_filesystem.lib(hash-filesystem.o)\n\
            0000 bray_platform_standard_output_write application.obj";

        let inputs = retained_inputs_for_test(map);

        assert_eq!(
            library.retained_provenance(map, &inputs),
            [
                "bray_platform_filesystem".to_owned(),
                "bray_platform_standard_streams".to_owned(),
                "std".to_owned(),
            ]
        );
    }

    #[test]
    fn platform_symbols_resolve_to_capability_families() {
        use bray_runtime_interface::PlatformServiceFamily as Family;

        let cases = [
            (Family::Core, "bray_platform_core"),
            (Family::StandardStreams, "bray_platform_standard_streams"),
            (Family::Filesystem, "bray_platform_filesystem"),
            (Family::Process, "bray_platform_process"),
            (Family::Thread, "bray_platform_thread"),
            (Family::Temporal, "bray_platform_temporal"),
            (Family::DynamicLibrary, "bray_platform_dynamic"),
        ];

        for (family, provider) in cases {
            assert_eq!(platform_provider_identity(family), provider);
        }
    }
}
