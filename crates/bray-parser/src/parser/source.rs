use bray_syntax::{SourceUnitSyntax, SourceUnitSyntaxBuilder, SyntaxKind};

use super::pieces::ParsedPieces;
use super::state::Parser;

const SOURCE_UNIT_ITEM_TERMINATORS: [SyntaxKind; 1] = [SyntaxKind::EndOfFileToken];

impl Parser {
    /// Parses a whole source, and takes over the pieces of it that were read before.
    pub(super) fn parse_source_unit(&mut self, mut pieces: ParsedPieces) -> SourceUnitSyntax {
        let mut builder = SourceUnitSyntax::builder(self.syntax_source());

        if !self.should_parse_block_module_declaration() {
            let declaration = self.parse_source_unit_module_declaration();

            builder.push_source_unit_module_declaration(declaration);

            while self.at_source_unit_item() {
                if !self.take_piece(&mut pieces, &mut builder) {
                    self.parse_source_unit_item(&mut builder);
                }
            }
        }

        self.parse_block_module_declarations(&mut builder);
        builder.push_token(self.expect(SyntaxKind::EndOfFileToken));

        builder.build()
    }

    /// Whether another item of the module that the whole source declares can follow.
    pub(super) fn at_source_unit_item(&mut self) -> bool {
        !self.at(SyntaxKind::EndOfFileToken) && !self.should_parse_block_module_declaration()
    }

    pub(super) fn parse_source_unit_item(&mut self, builder: &mut SourceUnitSyntaxBuilder) {
        self.parse_module_item(builder, &SOURCE_UNIT_ITEM_TERMINATORS);
    }
}
