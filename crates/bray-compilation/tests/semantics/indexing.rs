use crate::support::fixtures::{assert_source_errors, custom_index_storage_compilation, source_errors};
use crate::test_support::{compilation, source_callable_body_key, source_function_body_key};
use bray_bound_tree::{
    BoundExpression, ConversionTarget, IndexTarget, SelectedOperation, SemanticSelection, StorageAccessRoot,
    StorageIdentity,
};
use bray_compiler_known::CompilerKnownOperationRole;
use bray_diagnostics::{
    Diagnostic, DiagnosticArg, DiagnosticArgName, DiagnosticArgValue, DiagnosticKind, DiagnosticNoteKind,
};
use bray_messages::DiagnosticRenderer;
use bray_symbols::BorrowKind;
use bray_testing::assert_goal_state_diagnostic_kind;

#[test]
fn built_in_index_and_conversion_selections_retain_exact_rules() {
    let compilation = compilation(concat!(
        "module app;\n",
        "func main(pos values: [i32; 2])\n",
        "{\n",
        "    let widened = values[0] as i64;\n",
        "}\n",
    ));

    let key = source_callable_body_key(&compilation);

    let selections = match compilation.semantic_selections(key) {
        Ok(selections) => selections,
        Err(error) => panic!("operation selections must publish: {error:?}"),
    };

    assert!(selections.value().entries().iter().any(|entry| {
        matches!(
            entry.selection(),
            SemanticSelection::Operation(SelectedOperation::Index { target: IndexTarget::ArrayElement, .. })
        )
    }));

    assert!(selections.value().entries().iter().any(|entry| {
        matches!(
            entry.selection(),
            SemanticSelection::Operation(SelectedOperation::Conversion(conversion))
                if matches!(conversion.target(), ConversionTarget::BuiltInScalar)
        )
    }));

    assert!(selections.diagnostics().is_empty(), "{:?}", selections.diagnostics());
}

#[test]
fn source_index_selections_preserve_slice_bounds_and_custom_storage() {
    let compilation = compilation(
        r#"module app;

struct Values
{
    value: i32;
}

impl Values(SliceIndex<i32>)
{
    type Output = i32;

    func slice(pos start: i32?, pos end: i32?) -> &i32
    {
        return &self.value;
    }
}

func select(pos values: Values) -> i32
{
    let lower = values[1..];
    let upper = values[..2];

    return values[1..2];
}
"#,
    );

    let key = source_callable_body_key(&compilation);

    let selections = compilation
        .semantic_selections(key.clone())
        .unwrap_or_else(|error| panic!("custom slice selection must publish: {error:?}"));

    assert!(selections.diagnostics().is_empty(), "{selections:?}");

    assert_eq!(
        selections
            .value()
            .entries()
            .iter()
            .filter(|entry| {
                matches!(
                    entry.selection(),
                    SemanticSelection::Operation(SelectedOperation::Index { target: IndexTarget::Custom { .. }, .. })
                )
            })
            .count(),
        3
    );

    let storage = compilation
        .storage_plan(key)
        .unwrap_or_else(|error| panic!("custom slice storage must publish: {error:?}"));

    let custom_roots = storage
        .value()
        .accesses()
        .iter()
        .filter(|access| access.projections().is_empty())
        .filter_map(|access| match access.root() {
            StorageAccessRoot::BorrowedStorage { storage: identity, .. } => storage.value().identity(identity),
            _ => None,
        })
        .filter(|identity| matches!(identity, StorageIdentity::CustomIndexBorrow(_)))
        .count();

    assert!(custom_roots >= 3, "{storage:?}");
}

#[test]
fn live_shared_custom_index_borrow_conflicts_with_mutable_indexing() {
    let compilation = custom_index_storage_compilation(
        r#"func exercise(pos input: Values)
{
    let mut values: Values = input;
    let selected: &Item = &values[0];
    values[0] = Item { value = 1 };
    _ = selected;
}
"#,
    );

    assert!(
        compilation
            .check_diagnostics()
            .by_kind(DiagnosticKind::CheckingConflictingBorrow)
            .next()
            .is_some()
    );
}

#[test]
fn live_mutable_custom_index_borrow_conflicts_with_shared_indexing() {
    let compilation = custom_index_storage_compilation(
        r#"func exercise(pos input: Values)
{
    let mut values: Values = input;
    let selected: &mut Item = &mut values[0];
    let observed: i32 = values[0].value;
    _ = selected;
}
"#,
    );

    let diagnostics = compilation.check_diagnostics();

    // Indexing borrows the whole collection, so that borrow is what conflicts.
    let access = diagnostics
        .by_kind(DiagnosticKind::CheckingConflictingBorrow)
        .flat_map(|diagnostic| diagnostic.args())
        .find_map(|arg| match (arg.name(), arg.value()) {
            (DiagnosticArgName::StorageAccess, DiagnosticArgValue::StorageAccess(access)) => Some(access),
            _ => None,
        })
        .expect("the conflict names its access");

    assert_eq!(access.place.structured_output_source(), "values");

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingConflictingBorrow);
}

#[test]
fn a_method_borrows_the_element_of_a_custom_index_as_it_declares() {
    let compilation = custom_index_storage_compilation(
        r#"impl Item
{
    func read() -> i32
    {
        return self.value;
    }

    mut func change()
    {
        self.value = 1;
    }
}

func exercise(pos input: Values) -> i32
{
    let mut values: Values = input;
    values[0].change();
    return values[0].read();
}
"#,
    );

    let diagnostics = compilation.check_diagnostics();

    assert!(!diagnostics.has_errors(), "{diagnostics:#?}");

    let selections = compilation
        .semantic_selections(source_function_body_key(&compilation, "exercise"))
        .unwrap_or_else(|error| panic!("index selections must publish: {error:?}"));

    let borrows = selections
        .value()
        .entries()
        .iter()
        .filter_map(|entry| match entry.selection() {
            SemanticSelection::Operation(SelectedOperation::Index {
                target: IndexTarget::Custom { borrow_kind, .. },
                ..
            }) => Some(*borrow_kind),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(borrows, [BorrowKind::Mutable, BorrowKind::Shared]);
}

#[test]
fn a_custom_index_gives_a_borrow_that_the_value_stores() {
    for body in [
        "let first = rows[0]; return first.value;",
        "let mut first = rows[0]; first = rows[1]; return first.value;",
        "let first: &Item = rows[0]; return first.value;",
        "return read(rows[0]);",
        "return rows[0].value;",
        "return read(kept(rows));",
        "let pair = (rows[0], 1); return pair.0.value;",
        "let holder = Holder { item = rows[0] }; return holder.item.value;",
        "let item = if rows.item.value > 0 { yield rows[0]; } else { yield rows[1]; }; return item.value;",
        "let (item, count) = pairs(rows)[0]; return item.value + count;",
    ] {
        assert_eq!(
            source_errors(&format!(
                r#"
                module app;

                struct Item {{ value: i32; }}
                struct Rows {{ item: &Item; }}
                struct Pairs {{ pair: (&Item, i32); }}
                struct Holder {{ item: &Item; }}

                impl Rows(ElementIndex<i32>)
                {{
                    type Output = &Item;

                    func index(pos selector: &i32) -> &&Item {{ return &self.item; }}
                }}

                impl Pairs(ElementIndex<i32>)
                {{
                    type Output = (&Item, i32);

                    func index(pos selector: &i32) -> &(&Item, i32) {{ return &self.pair; }}
                }}

                func read(pos item: &Item) -> i32 {{ return item.value; }}
                func kept(pos rows: &Rows) -> &Item borrows(rows.item) {{ return rows[0]; }}
                func pairs(pos rows: &Rows) -> Pairs borrows(rows.item) {{ return Pairs {{ pair = (rows.item, 1) }}; }}
                func exercise(pos rows: &Rows) -> i32 {{ {body} }}
                "#
            )),
            [],
            "{body}"
        );
    }
}

#[test]
fn a_mutable_borrow_that_a_value_stores_is_lent_on_from_a_custom_index() {
    let errors = |rows: &str, body: &str| {
        source_errors(&format!(
            r#"
            module app;

            struct Item {{ mut value: i32; }}
            struct Rows {{ mut item: &mut Item; }}
            struct Holder {{ mut item: &mut Item; }}

            impl Rows(ElementIndex<i32>)
            {{
                type Output = &mut Item;

                func index(pos selector: &i32) -> &&mut Item {{ return &self.item; }}
            }}

            impl Rows(MutableElementIndex<i32>)
            {{
                type Output = &mut Item;

                mut func index(pos selector: &i32) -> &mut &mut Item {{ return &mut self.item; }}
            }}

            func change(pos item: &mut Item) {{ item.value = 1; }}
            func exercise(pos rows: {rows}) -> i32 {{ {body} }}
            "#
        ))
        .into_iter()
        .map(|(kind, _)| kind)
        .collect::<Vec<_>>()
    };

    let changes = "change(rows[0]); change(rows[1]); return rows[0].value;";

    for (rows, body) in [
        ("&mut Rows", changes),
        ("&mut Rows", "let item = rows[0]; item.value = 1; return item.value;"),
        ("&mut Rows", "let item: &mut Item = rows[0]; change(item); return item.value;"),
        (
            "&mut Rows",
            "let holder = Holder { item = rows[0] }; change(holder.item); return 0;",
        ),
        ("&mut Rows", "let pair = (rows[0], 1); change(pair.0); return pair.1;"),
        // Reading what lies behind the borrow only needs to share it.
        ("&Rows", "return rows[0].value;"),
        ("&Rows", "let item = &rows[0]; return item.*.value;"),
        ("&Rows", "match rows[0] { case item { return item.value; } }"),
    ] {
        assert_eq!(errors(rows, body), [], "{rows}: {body}");
    }

    assert_eq!(
        errors("&Rows", "change(rows[0]); return 0;"),
        [DiagnosticKind::CheckingMissingMutationAuthority]
    );
}

#[test]
fn a_mutable_method_on_an_element_of_a_value_that_cannot_change_is_an_error() {
    let compilation = custom_index_storage_compilation(
        r#"impl Item
{
    mut func change()
    {
        self.value = 1;
    }
}

func exercise(pos values: &Values)
{
    values[0].change();
}
"#,
    );

    assert!(compilation.check_diagnostics().has_errors());
}

#[test]
fn operation_selection_reports_invalid_indexing() {
    let compilation = compilation(
        r#"module app;

func select(pos value: i32) -> i32
{
    return value[0];
}
"#,
    );

    let key = source_callable_body_key(&compilation);

    let semantics = compilation
        .expression_types(key)
        .unwrap_or_else(|error| panic!("invalid indexing must remain checkable: {error:?}"));

    assert!(semantics.diagnostics().has_errors());
}

#[test]
fn mutable_custom_indexing_requires_the_mutable_protocol() {
    let source = r#"module app;

struct Value
{
    mut element: i32;
}

impl Value(ElementIndex<i32>)
{
    type Output = i32;

    func index(pos selector: &i32) -> &i32
    {
        return &self.element;
    }
}

func mutate(pos input: Value)
{
    let mut value: Value = input;
    value[0] = 1;
}
"#;

    let compilation = compilation(source);

    let diagnostics = compilation.check_diagnostics();

    let kinds = diagnostics.iter().map(Diagnostic::kind).collect::<Vec<_>>();

    assert_eq!(
        kinds,
        [DiagnosticKind::CheckingMutableIndexContractRequired],
        "{diagnostics:#?}"
    );

    let diagnostic = bray_testing::single_diagnostic(diagnostics);

    assert_eq!(
        diagnostic.args(),
        &[DiagnosticArg::referenced_name(
            bray_testing::diagnostic_name(CompilerKnownOperationRole::MutableElementIndex.as_str())
        )]
    );

    let key = source_function_body_key(&compilation, "mutate");

    let unit = compilation
        .bound_unit(key)
        .unwrap_or_else(|error| panic!("mutate unit must publish: {error:?}"));

    let anchor = unit
        .value()
        .tree()
        .expressions()
        .find_map(|(_, expression)| match expression {
            BoundExpression::Structured(structured)
                if structured.kind() == bray_bound_tree::BoundStructuredExpressionKind::ElementIndex =>
            {
                Some(structured.origin().source_anchor())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("mutable index expression must be bound"));

    assert_eq!(diagnostic.primary_span(), Some(anchor.span()));

    assert_eq!(
        DiagnosticRenderer::english().render(diagnostic).message(),
        "mutable indexing requires an implementation of 'MutableElementIndex'"
    );

    assert_goal_state_diagnostic_kind(diagnostics, DiagnosticKind::CheckingMutableIndexContractRequired);
}

#[test]
fn a_built_in_index_of_another_integer_type_is_an_error() {
    for body in [
        "let values: [u32; 2] = [3, 4]; let at = 1; _ = values[at];",
        "let values: [u32; 2] = [3, 4]; let at: u8 = 1; _ = values[at];",
        "let values: [u32; 2] = [3, 4]; let part: &[u32] = &values[..]; let at: i32 = 1; _ = part[at];",
        "let values: [u32; 2] = [3, 4]; for index in 0..2 { _ = values[index]; }",
    ] {
        let application = compilation(&format!("module app; func caller() {{ {body} }}"));

        assert_goal_state_diagnostic_kind(
            application.check_diagnostics(),
            DiagnosticKind::CheckingIncompatibleExpressionType,
        );
    }
}

/// Declares a type with an element contract for each selector type and a slice contract for each bound type.
fn indexed(selectors: &[&str], bounds: &[&str]) -> String {
    let elements = selectors.iter().map(|selector| {
        format!(
            "impl Element_{selector} = Values(ElementIndex<{selector}>)
            {{
                type Output = i32;
                func index(pos selector: &{selector}) -> &i32 {{ return &self.value; }}
            }}"
        )
    });

    let slices = bounds.iter().map(|bound| {
        format!(
            "impl Slice_{bound} = Values(SliceIndex<{bound}>)
            {{
                type Output = i32;
                func slice(pos start: {bound}?, pos end: {bound}?) -> &i32 {{ return &self.value; }}
            }}"
        )
    });

    let contracts = elements.chain(slices).collect::<String>();

    let families = [("Element", selectors), ("Slice", bounds)].map(|(name, types)| {
        let members = types.iter().map(|ty| format!("{name}_{ty}")).collect::<Vec<_>>();

        if members.len() > 1 {
            format!("overload Values({name}Index) = {{ {} }}", members.join(", "))
        } else {
            String::new()
        }
    });

    format!("module app; struct Values {{ value: i32; }} {contracts} {}", families.concat())
}

#[test]
fn a_literal_index_gets_the_selector_type_of_the_only_contract() {
    for (selector, index) in [
        ("usize", "3"),
        ("u8", "1 + 2"),
        ("i64", "-1"),
        ("i32", "3"),
        ("r32", "1.5"),
    ] {
        let source = format!(
            "{} func read(pos values: &Values) -> i32 {{ return values[{index}]; }}",
            indexed(&[selector], &[])
        );

        assert_eq!(source_errors(&source), [], "{source}");
    }
}

#[test]
fn a_literal_index_that_fits_several_contracts_is_ambiguous() {
    let declarations = indexed(&["i32", "usize"], &["i32", "usize"]);

    for (index, is_ambiguous) in [
        ("values[3]", true),
        ("values[1..3]", true),
        ("values[..]", true),
        ("values[at]", false),
        ("values[at..3]", false),
        ("values[..at]", false),
    ] {
        let source = format!("{declarations} func read(pos values: &Values, pos at: usize) {{ _ = {index}; }}");

        let expected = is_ambiguous.then(|| (DiagnosticKind::CheckingAmbiguousCandidate, index.to_owned()));

        assert_eq!(source_errors(&source), Vec::from_iter(expected), "{source}");
    }
}

#[test]
fn a_literal_bound_gets_the_bound_type_of_the_contract() {
    let declarations = indexed(&[], &["usize"]);

    for index in ["1..3", "1..", "..3", "at..3", "1..at", ".."] {
        let source = format!(
            "{declarations} func read(pos values: &Values, pos at: usize) -> i32 {{ return values[{index}]; }}"
        );

        assert_eq!(source_errors(&source), [], "{source}");
    }
}

#[test]
fn a_literal_index_that_no_contract_takes_is_an_error() {
    for (selector, index) in [("usize", "1.5"), ("r64", "3"), ("bool", "1")] {
        let source = format!(
            "{} func read(pos values: &Values) {{ _ = values[{index}]; }}",
            indexed(&[selector], &[])
        );

        assert_source_errors(
            &source,
            &[(DiagnosticKind::CheckingIncompatibleExpressionType, index)],
            "another type",
        );
    }
}

#[test]
fn a_literal_index_keeps_its_own_type_for_a_generic_contract() {
    let compilation = compilation(
        r#"
        module app;

        struct Values
        {
            value: i32;
        }

        impl Values(ElementIndex<Selector>)
        {
            type Output = i32;

            func index(pos selector: &Selector) -> &i32
            {
                return &self.value;
            }
        }

        func read(pos values: &Values) -> i32
        {
            return values[3];
        }
        "#,
    );

    assert!(
        !compilation.check_diagnostics().has_errors(),
        "{:?}",
        compilation.check_diagnostics()
    );
}

#[test]
fn a_literal_index_gets_the_selector_type_of_a_constraint() {
    let source = "module app;
        func read<T>(pos values: &T) with(T: ElementIndex<usize>) { _ = &values[3]; }
        func either<T>(pos values: &T) with(T: ElementIndex<usize>) with(T: ElementIndex<u8>) { _ = &values[3]; }";

    assert_eq!(
        source_errors(source),
        [(DiagnosticKind::CheckingAmbiguousCandidate, "values[3]".to_owned())]
    );
}

#[test]
fn an_index_without_bounds_selects_the_only_slice_contract() {
    let generic = "module app;
        struct Values<T> { value: T; }
        impl Values<T>(SliceIndex<Bound>) with(disposable<Bound>())
        {
            type Output = T;
            func slice(pos start: Bound?, pos end: Bound?) -> &T { return &self.value; }
        }
        func read(pos values: &Values<i32>) { _ = values[..]; }";

    let mutable = "module app;
        struct Values<T> { mut value: T; }
        impl Shared = Values<T>(SliceIndex<usize>)
        {
            type Output = T;
            func slice(pos start: usize?, pos end: usize?) -> &T { return &self.value; }
        }
        impl Mutable = Values<T>(MutableSliceIndex<usize>)
        {
            type Output = T;
            mut func slice(pos start: usize?, pos end: usize?) -> &mut T { return &mut self.value; }
        }
        func read<T>(pos values: &Values<T>) -> &T { return &values[..]; }
        func change(pos values: &mut Values<i32>) { let value = &mut values[..]; value.* = 1; }";

    let stated = "module app;
        func read<T>(pos values: &T) with(T: SliceIndex<usize>) { _ = &values[..]; }
        func either<T>(pos values: &T) with(T: SliceIndex<usize>) with(T: SliceIndex<u8>) { _ = &values[..]; }";

    for (source, expected) in [
        // Nothing says which bound type the contract gets.
        (generic, Some(DiagnosticKind::CheckingNoApplicableCandidate)),
        (mutable, None),
        (stated, Some(DiagnosticKind::CheckingAmbiguousCandidate)),
    ] {
        let expected = expected.map(|kind| (kind, "values[..]".to_owned()));

        assert_eq!(source_errors(source), Vec::from_iter(expected), "{source}");
    }
}

#[test]
fn an_index_of_a_value_without_elements_names_the_members_that_find_them() {
    let compilation = compilation("module app; func first(pos text: string) -> char { return text[0]; }");

    let [error] = compilation.check_diagnostics().errors().collect::<Vec<_>>()[..] else {
        panic!("the index has one error: {:#?}", compilation.check_diagnostics());
    };

    assert_eq!(error.kind(), DiagnosticKind::CheckingNoApplicableCandidate);

    let [note] = error.notes() else {
        panic!("the error has one help: {error:#?}");
    };

    assert_eq!(note.kind(), DiagnosticNoteKind::FindElementByMember);
}

#[test]
fn an_index_of_another_type_names_the_type_that_the_only_index_contract_takes() {
    let source = "module app;
        struct Values { first: i32; }
        impl ValuesIndex = Values(ElementIndex<usize>)
        {
            type Output = i32;
            func index(pos selector: &usize) -> &i32 { return &self.first; }
        }
        impl ValuesSlice = Values(SliceIndex<usize>)
        {
            type Output = i32;
            func slice(pos start: usize?, pos end: usize?) -> &i32 { return &self.first; }
        }
        func element(pos values: &Values, pos place: i32) -> i32 { return values[place]; }
        func range(pos values: &Values, pos from: i32, pos to: usize) -> i32 { return values[from..to]; }
        func fits(pos values: &Values, pos place: usize) -> i32 { return values[place]; }";

    assert_source_errors(
        source,
        &[
            (DiagnosticKind::CheckingIncompatibleExpressionType, "place"),
            (DiagnosticKind::CheckingIncompatibleExpressionType, "from"),
        ],
        "one contract",
    );
}

#[test]
fn an_index_that_fits_none_of_several_contracts_has_no_candidate() {
    let source = "module app;
        struct Values { first: i32; }
        impl ByPlace = Values(ElementIndex<usize>)
        {
            type Output = i32;
            func index(pos selector: &usize) -> &i32 { return &self.first; }
        }
        impl ByLetter = Values(ElementIndex<char>)
        {
            type Output = i32;
            func index(pos selector: &char) -> &i32 { return &self.first; }
        }
        overload Values(ElementIndex) = { ByPlace, ByLetter }
        func element(pos values: &Values, pos place: bool) -> i32 { return values[place]; }";

    assert_source_errors(
        source,
        &[(DiagnosticKind::CheckingNoApplicableCandidate, "values[place]")],
        "two contracts",
    );
}
