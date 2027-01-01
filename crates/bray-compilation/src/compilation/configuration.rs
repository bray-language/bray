use bray_codegen::{CodegenOptions, DebugInformationMode, OptimizationLevel, RuntimeObservationMode, SizePreference};
use bray_symbols::ProductKind;

impl super::Compilation {
    pub(super) fn package_implementation_configuration(
        &self,
        selected_runtime: Option<bray_runtime_interface::RuntimeIdentity>,
    ) -> Result<bray_package_interface::PackageImplementationConfiguration, bray_codegen::CodegenTargetBuildError> {
        let selected_target = self.selected_target();
        let codegen_target = selected_target.codegen_target()?;

        // The target profile and panic ABI are immutable identity values owned by the bundle.
        Ok(bray_package_interface::PackageImplementationConfiguration::for_mir_target(
            &self.mir_target(),
            selected_runtime,
            codegen_target.panic_abi().clone(),
        ))
    }

    /// Returns the target that the bodies of this compilation are lowered for.
    pub(in crate::compilation) fn mir_target(&self) -> bray_ir::MirTargetContract {
        // The units and keys of generated code own their share of the target.
        self.selected_target().mir().clone()
    }
}

/// Coherent generation and linking policy for one native product build.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum BuildConfiguration {
    /// Favor fast generation and source-level debugging.
    #[default]
    Development,
    /// Favor generated-code performance and omit debug information.
    Release,
    /// Preserve release behavior while observing generated memory work.
    ObservedRelease,
    /// Preserve release behavior while observing repeated executable-entry work.
    TimedRelease {
        /// Number of entry-body executions included in the observed interval.
        inner_iterations: std::num::NonZeroU64,
    },
}

impl BuildConfiguration {
    /// Returns the stable build-profile name used in metadata and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Development => "debug",
            Self::Release => "release",
            Self::ObservedRelease => "observed_release",
            Self::TimedRelease { .. } => "timed_release",
        }
    }

    /// Returns whether linked debug information uses a companion artifact.
    pub const fn requires_linked_debug_companion(self, object_format: bray_target::ObjectFormat) -> bool {
        matches!(self, Self::Development)
            && matches!(
                object_format,
                bray_target::ObjectFormat::Coff | bray_target::ObjectFormat::MachO
            )
    }

    pub(super) const fn codegen_options(self) -> CodegenOptions {
        match self {
            Self::Development => CodegenOptions::new(
                OptimizationLevel::Basic,
                SizePreference::None,
                DebugInformationMode::LineTables,
                bray_codegen::ReproducibilityLevel::ByteForByte,
                RuntimeObservationMode::None,
            ),
            Self::Release => CodegenOptions::new(
                OptimizationLevel::Full,
                SizePreference::None,
                DebugInformationMode::None,
                bray_codegen::ReproducibilityLevel::ByteForByte,
                RuntimeObservationMode::None,
            ),
            Self::ObservedRelease => CodegenOptions::new(
                OptimizationLevel::Full,
                SizePreference::None,
                DebugInformationMode::None,
                bray_codegen::ReproducibilityLevel::ByteForByte,
                RuntimeObservationMode::Memory,
            ),
            Self::TimedRelease { inner_iterations } => CodegenOptions::new(
                OptimizationLevel::Full,
                SizePreference::None,
                DebugInformationMode::None,
                bray_codegen::ReproducibilityLevel::ByteForByte,
                RuntimeObservationMode::PerformanceInterval { inner_iterations },
            ),
        }
    }

    pub(super) const fn preserves_unused_link_content(self) -> bool {
        matches!(self, Self::Development)
    }

    /// Returns whether the linker optimizes the `units` of the product together.
    ///
    /// A single unit has nothing to be combined with, because libraries and the runtime are linked as machine code. A
    /// library publishes its units as native objects, because its consumers link them without optimizing them again.
    pub(super) const fn uses_thin_lto(self, product: ProductKind, units: usize) -> bool {
        match self {
            Self::Development => false,
            Self::Release | Self::ObservedRelease | Self::TimedRelease { .. } => {
                units > 1 && !matches!(product, ProductKind::Library)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bray_codegen::{DebugInformationMode, OptimizationLevel};

    use bray_symbols::ProductKind;

    use super::BuildConfiguration;

    #[test]
    fn configurations_select_distinct_codegen_policy() {
        let development = BuildConfiguration::Development.codegen_options();
        let release = BuildConfiguration::Release.codegen_options();
        let observed = BuildConfiguration::ObservedRelease.codegen_options();

        let timed = BuildConfiguration::TimedRelease { inner_iterations: std::num::NonZeroU64::MIN }.codegen_options();

        assert_eq!(development.optimization(), OptimizationLevel::Basic);

        assert_eq!(development.debug_information(), DebugInformationMode::LineTables);

        assert_eq!(release.optimization(), OptimizationLevel::Full);
        assert_eq!(release.debug_information(), DebugInformationMode::None);

        assert!(BuildConfiguration::Release.uses_thin_lto(ProductKind::Executable, 2));
        assert!(!BuildConfiguration::Release.uses_thin_lto(ProductKind::Executable, 1));
        assert!(!BuildConfiguration::Release.uses_thin_lto(ProductKind::Library, 2));
        assert!(!BuildConfiguration::Development.uses_thin_lto(ProductKind::Executable, 2));

        assert_eq!(observed.runtime_observations(), bray_codegen::RuntimeObservationMode::Memory);

        assert_eq!(
            timed.runtime_observations(),
            bray_codegen::RuntimeObservationMode::PerformanceInterval { inner_iterations: std::num::NonZeroU64::MIN }
        );
    }

    #[test]
    fn only_coff_and_mach_o_development_builds_require_debug_companions() {
        let development = BuildConfiguration::Development;

        assert!(development.requires_linked_debug_companion(bray_target::ObjectFormat::Coff));
        assert!(development.requires_linked_debug_companion(bray_target::ObjectFormat::MachO));
        assert!(!development.requires_linked_debug_companion(bray_target::ObjectFormat::Elf));

        assert!(!BuildConfiguration::Release.requires_linked_debug_companion(bray_target::ObjectFormat::Coff));
        assert!(!BuildConfiguration::Release.requires_linked_debug_companion(bray_target::ObjectFormat::MachO));

        assert!(!BuildConfiguration::ObservedRelease.requires_linked_debug_companion(bray_target::ObjectFormat::Coff));

        assert!(
            !BuildConfiguration::TimedRelease { inner_iterations: std::num::NonZeroU64::MIN }
                .requires_linked_debug_companion(bray_target::ObjectFormat::Coff)
        );
    }
}
