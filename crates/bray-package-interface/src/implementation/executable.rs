mod decoding;
mod encoding;
mod field;
mod support;

pub use decoding::{ExecutableTemplateDecodeError, decode_executable_template, executable_template_references};
pub use encoding::{
    ExecutableTemplateEncodeContext, ExecutableTemplateEncodeError, encode_codegen_mir, encode_executable_template,
};
pub use field::ExecutableTemplateField;
pub use support::ExecutableTemplateReferences;
pub(crate) use support::TemplateTable;
