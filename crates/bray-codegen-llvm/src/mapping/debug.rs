use bray_codegen::{CodegenMappings, DebugInformationMode};
use bray_ir::MirSourceAnchor;
use bray_target::ObjectFormat;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::debug_info::{
    AsDIScope, DICompileUnit, DIFlags, DIFlagsConstants, DISubprogram, DWARFEmissionKind, DWARFSourceLanguage,
    DebugInfoBuilder,
};
use inkwell::module::{FlagBehavior, Module};
use inkwell::values::FunctionValue;

pub(crate) struct LlvmDebugInfo<'context> {
    context: &'context Context,
    builder: DebugInfoBuilder<'context>,
    compile_unit: DICompileUnit<'context>,
    mappings: &'context CodegenMappings,
    optimized: bool,
}

impl<'context> LlvmDebugInfo<'context> {
    pub(crate) fn attach_function(
        &self,
        function: FunctionValue<'context>,
        display_name: &str,
        linkage_name: &str,
        source: &MirSourceAnchor,
    ) -> Option<DISubprogram<'context>> {
        let position = self.mappings.debug_location(source)?.position();
        let file = self.builder.create_file(position.document().as_str(), "");
        let line = position.position().line();

        let function_type = self.builder.create_subroutine_type(file, None, &[], DIFlags::ZERO);

        let subprogram = self.builder.create_function(
            self.compile_unit.as_debug_info_scope(),
            display_name,
            Some(linkage_name),
            file,
            line,
            function_type,
            false,
            true,
            line,
            DIFlags::ZERO,
            self.optimized,
        );

        function.set_subprogram(subprogram);

        Some(subprogram)
    }

    pub(crate) fn set_location(
        &self,
        builder: &Builder<'context>,
        scope: DISubprogram<'context>,
        source: &MirSourceAnchor,
    ) {
        let Some(location) = self.mappings.debug_location(source) else {
            builder.unset_current_debug_location();

            return;
        };

        let position = location.position().position();

        let location = self.builder.create_debug_location(
            self.context,
            position.line(),
            position.column(),
            scope.as_debug_info_scope(),
            None,
        );

        builder.set_current_debug_location(location);
    }

    pub(crate) fn finalize(self) {
        self.builder.finalize();
    }
}

pub(crate) fn create_debug_metadata<'context>(
    context: &'context Context,
    module: &Module<'context>,
    mappings: &'context CodegenMappings,
    mode: DebugInformationMode,
    optimized: bool,
    object_format: ObjectFormat,
) -> Option<LlvmDebugInfo<'context>> {
    if mode == DebugInformationMode::None {
        return None;
    }

    let source_file = mappings
        .debug_locations()
        .first()
        .map(|location| location.position().document().as_str())
        .unwrap_or("generated.bray");

    let emission = match mode {
        DebugInformationMode::None => return None,
        DebugInformationMode::LineTables => DWARFEmissionKind::LineTablesOnly,
        DebugInformationMode::Full => DWARFEmissionKind::Full,
    };

    module.add_basic_value_flag(
        "Debug Info Version",
        FlagBehavior::Warning,
        context.i32_type().const_int(3, false),
    );

    if object_format == ObjectFormat::Coff {
        module.add_basic_value_flag("CodeView", FlagBehavior::Warning, context.i32_type().const_int(1, false));
    }

    let (builder, compile_unit) = module.create_debug_info_builder(
        true,
        DWARFSourceLanguage::C,
        source_file,
        "",
        "Bray compiler",
        optimized,
        "",
        0,
        "",
        emission,
        0,
        false,
        false,
        "",
        "",
    );

    Some(LlvmDebugInfo {
        context,
        builder,
        compile_unit,
        mappings,
        optimized,
    })
}

#[cfg(test)]
mod tests {
    use bray_codegen::test_support::codegen_request;
    use bray_codegen::{DebugInformationMode, OptimizationLevel};
    use inkwell::context::Context;

    use super::create_debug_metadata;

    #[test]
    fn debug_metadata_uses_exact_mapped_source_files() {
        let fixture = codegen_request();
        let context = Context::create();
        let module = context.create_module("debug");

        let Some(debug) = create_debug_metadata(
            &context,
            &module,
            fixture.request().mappings(),
            DebugInformationMode::LineTables,
            fixture.request().options().optimization() != OptimizationLevel::None,
            bray_target::ObjectFormat::Coff,
        ) else {
            panic!("line-table debug information must create metadata");
        };

        let function_type = context.void_type().fn_type(&[], false);
        let function = module.add_function("main", function_type, None);
        let block = context.append_basic_block(function, "entry");
        let builder = context.create_builder();

        builder.position_at_end(block);

        let source = fixture.request().mappings().debug_locations()[0].anchor();

        let Some(subprogram) = debug.attach_function(function, "display", "linkage", source) else {
            panic!("mapped source must attach a function subprogram");
        };

        debug.set_location(&builder, subprogram, source);

        builder
            .build_return(None)
            .unwrap_or_else(|error| panic!("debug test return must build: {error}"));

        debug.finalize();

        let text = module.print_to_string().to_string();

        assert!(text.contains("!DICompileUnit"));
        assert!(text.contains("!DISubprogram"));
        assert!(text.contains("!DILocation"));
        assert!(text.contains("!dbg"));
        assert!(text.contains("test.bray"));
        assert!(text.contains("!\"CodeView\""));
        assert!(text.contains("name: \"display\", linkageName: \"linkage\""));
    }
}
