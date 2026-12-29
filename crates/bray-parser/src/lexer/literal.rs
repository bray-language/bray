mod numeric;
mod quoted;

pub(super) use numeric::{scan_numeric_literal, scan_tuple_element_index_token};
pub(super) use quoted::{
    LiteralTextForm, scan_character_literal, scan_literal_text, scan_multiline_string_literal, scan_string_literal,
    string_ends_on_its_line,
};
