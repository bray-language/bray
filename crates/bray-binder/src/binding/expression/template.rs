use bray_bound_tree::{
    BoundArgument, BoundCallExpression, BoundExpression, BoundExpressionId, BoundLiteralExpression, BoundLiteralKind,
    BoundNodeOrigin, BoundReferenceTarget, BoundStructuredExpression, BoundStructuredExpressionKind,
};
use bray_compiler_known::RecognizedStandardLibraryDeclarationKey;
use bray_source::TextRange;
use bray_symbols::{BorrowKind, LocalScopeId, SymbolName};
use bray_syntax::{SourceSyntaxNode, TemplateExpressionSyntax, TemplateOptionsSyntax, TemplateValueSyntax};

use super::super::BindingResult;
use super::ExpressionBinder;
use super::core::NameUse;
use super::support::names_storage;
use crate::BindingQueryContext;
use crate::binder::Binder;
use crate::lookup::{NameAccess, NameReference, unresolved_name};

/// The declarations of the standard library that make the value of a template literal.
#[derive(Clone, Copy)]
enum TemplateDeclaration {
    /// Makes the template of its parts.
    Template,
    /// Makes a part of text and an owned value.
    Value,
    /// Makes a part of text and a borrowed value.
    Borrow,
    /// Joins two parts.
    Pair,
    /// Combines a value with its formatting options.
    Argument,
    /// The formatting options.
    Options,
}

impl TemplateDeclaration {
    const fn key(self) -> &'static str {
        match self {
            Self::Template => "StandardTemplate",
            Self::Value => "StandardTemplateValue",
            Self::Borrow => "StandardTemplateBorrow",
            Self::Pair => "StandardTemplatePair",
            Self::Argument => "StandardTemplateArgument",
            Self::Options => "StandardFormatOptions",
        }
    }
}

impl ExpressionBinder {
    /// Binds a template literal to the calls that make its value.
    ///
    /// `f"a{b}c{d()}e"` stands for
    /// `template(template_pair(template_borrow("a", &b), template_value("c", d())), "e")`, which evaluates the values in
    /// source order. The pairs form a balanced tree, so the type of the template is only as deep as it has to be.
    pub(super) fn bind_template<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &TemplateExpressionSyntax,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let mut values = Vec::new();

        for value in syntax.template_values() {
            values.push((value.clone(), self.bind_template_value(binder, scope, &value)?));
        }

        let Some(texts) = syntax.texts() else {
            return self.push_error(binder, Some(syntax));
        };

        let origin = binder.source_origin(syntax);

        let kind = BoundLiteralKind::TemplateText { indentation: texts.indentation() };

        let (last, texts) = texts.ranges().split_last().expect("a template has text after its last value");

        let mut parts = Vec::with_capacity(values.len());

        for ((value_syntax, value), text) in values.iter().zip(texts) {
            let origin = binder.source_origin(value_syntax);
            let text = self.push_template_text(binder, syntax, *text, kind)?;

            let (value, function) = match value {
                TemplateValue::Borrowed(value) => (*value, TemplateDeclaration::Borrow),
                TemplateValue::Owned(value) => (*value, TemplateDeclaration::Value),
            };

            parts.push(self.push_template_call(binder, origin, function, [text, value])?);
        }

        while parts.len() > 1 {
            let mut joined = Vec::with_capacity(parts.len().div_ceil(2));

            for pair in parts.chunks(2) {
                joined.push(match *pair {
                    [first, second] => {
                        self.push_template_call(binder, origin, TemplateDeclaration::Pair, [first, second])?
                    }
                    _ => pair[0],
                });
            }

            parts = joined;
        }

        let parts = match parts.pop() {
            Some(parts) => parts,
            None => {
                let unit = BoundStructuredExpressionKind::Unit;
                let unit = BoundStructuredExpression::new(origin, unit, [], [], [], None, false);

                self.push(binder, BoundExpression::Structured(unit))?
            }
        };

        let last = self.push_template_text(binder, syntax, *last, kind)?;

        self.push_template_call(binder, origin, TemplateDeclaration::Template, [parts, last])
    }

    fn bind_template_value<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &TemplateValueSyntax,
    ) -> BindingResult<TemplateValue, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let written = syntax.expression();
        let mut value = self.bind_expression(binder, scope, Some(&written))?;
        let is_borrowed = names_storage(binder.unit_view(), value);

        if is_borrowed {
            let borrow = BoundStructuredExpression::new(
                binder.source_origin(&written),
                BoundStructuredExpressionKind::Borrow,
                [value],
                [],
                [],
                None,
                written.is_recovered(),
            );

            value = self.push(binder, BoundExpression::Structured(borrow.with_borrow_kind(BorrowKind::Shared)))?;
        }

        let Some(options) = syntax.template_options().next() else {
            return Ok(if is_borrowed {
                TemplateValue::Borrowed(value)
            } else {
                TemplateValue::Owned(value)
            });
        };

        let options = self.bind_template_options(binder, scope, &options)?;
        let origin = binder.source_origin(syntax);

        self.push_template_call(binder, origin, TemplateDeclaration::Argument, [value, options])
            .map(TemplateValue::Owned)
    }

    fn bind_template_options<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        scope: LocalScopeId,
        syntax: &TemplateOptionsSyntax,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let arguments = self.bind_arguments(binder, scope, syntax.arguments(), NameUse::Value)?;
        let origin = binder.source_origin(syntax);

        self.push_template_declaration_call(binder, origin, TemplateDeclaration::Options, arguments)
    }

    fn push_template_text<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        syntax: &TemplateExpressionSyntax,
        range: TextRange,
        kind: BoundLiteralKind,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        self.push(
            binder,
            BoundExpression::Literal(BoundLiteralExpression::new(
                binder.source_origin(syntax),
                syntax.source().layout().stable_range(range),
                kind,
                None,
                false,
            )),
        )
    }

    fn push_template_call<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        origin: BoundNodeOrigin,
        function: TemplateDeclaration,
        arguments: impl IntoIterator<Item = BoundExpressionId>,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let arguments = arguments.into_iter().map(|argument| BoundArgument::new(argument, None, false));

        self.push_template_declaration_call(binder, origin, function, arguments.collect())
    }

    fn push_template_declaration_call<C>(
        &mut self,
        binder: &mut Binder<'_, C>,
        origin: BoundNodeOrigin,
        declaration: TemplateDeclaration,
        arguments: Vec<BoundArgument>,
    ) -> BindingResult<BoundExpressionId, C::UpstreamError>
    where
        C: BindingQueryContext + ?Sized,
    {
        let key = RecognizedStandardLibraryDeclarationKey::try_new(declaration.key())
            .expect("the keys of the template declarations are valid");

        // Nothing else can make a template, so the literal has an error without the standard library.
        let Some(symbol) = binder.binding_context().standard_library_declaration(&key)? else {
            if matches!(declaration, TemplateDeclaration::Template) {
                let name = SymbolName::try_new("Template").expect("the name of the type is an identifier");
                let span = origin.source_anchor().span();

                binder.add_diagnostic(unresolved_name(&NameReference::declared(&name, span)));
            }

            return self.push_error_at(binder, origin);
        };

        let callee = BoundReferenceTarget::Surface(symbol);
        let callee = self.push_resolved_reference(binder, origin, false, callee, NameAccess::Internal)?;

        self.push(
            binder,
            BoundExpression::Call(BoundCallExpression::pending(origin, callee, [], arguments)),
        )
    }
}

/// How a template keeps a value.
enum TemplateValue {
    /// As a borrow of the storage that the value names.
    Borrowed(BoundExpressionId),
    /// As its own.
    Owned(BoundExpressionId),
}
