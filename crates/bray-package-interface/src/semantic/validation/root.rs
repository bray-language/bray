use crate::{InterfaceSemantics, InterfaceValidationError, PackageInterfaceSurface};

impl InterfaceSemantics {
    pub(crate) fn validate(&self, surface: &PackageInterfaceSurface) -> Result<(), InterfaceValidationError> {
        let symbol_count = surface.symbols().symbols().len();
        let dependency_count = surface.dependencies().len();

        self.validate_value_graph(symbol_count, dependency_count)?;
        self.validate_surface_semantics(surface, symbol_count, dependency_count)?;

        self.validate_template_semantics(surface)
    }
}

pub(in crate::semantic) fn saturating_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

pub(in crate::semantic) fn checked_index(
    field: crate::InterfaceValidationField,
    raw: u32,
    length: usize,
) -> Result<usize, InterfaceValidationError> {
    usize::try_from(raw)
        .ok()
        .filter(|index| *index < length)
        .ok_or_else(|| crate::semantic::codec::missing_slot(field, raw, length))
}
