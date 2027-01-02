use super::fixtures::{compilation, export, implementation_dependency};
use crate::test_support::compilation_with_dependencies;

#[test]
fn imported_code_returns_borrows_of_constant_values() {
    let provider = compilation(
        r#"
        module tools;

        public struct Point { x: i32; y: i32; }

        public trait Limited { const MOST: i32; }

        public const TABLE: [i32; 3] = [4, 5, 6];

        public func text() -> &string { return &"text"; }

        public func point() -> &Point { return &Point { x = 1, y = 2 }; }

        public func entry(pos index: usize) -> &i32 { return &TABLE[index]; }

        public func most<T>() -> &i32 with(T: Limited) { return &T(Limited).MOST; }

        public func repeated<const N: usize>() -> &[i32; N] { return &[7; N]; }

        public func counted<const N: usize>() -> &(usize, i32) { return &(N, 3); }

        public func absent<T>() -> &T? with(disposable<T>()) { return &none; }
    "#,
    );

    assert!(
        !provider.check_diagnostics().has_errors(),
        "{:#?}",
        provider.check_diagnostics()
    );

    let consumer = compilation_with_dependencies(
        r#"
        module app;

        using example.package.tools;

        struct Small {}

        impl Small(example.package.tools.Limited) { const MOST: i32 = 9; }

        func last() -> &i32 { return &example.package.tools.TABLE[2]; }

        func use_value<T>(pos value: &T) {}

        func main()
        {
            use_value<string>(example.package.tools.text());
            use_value<example.package.tools.Point>(example.package.tools.point());
            use_value<i32>(example.package.tools.entry(1));
            use_value<i32>(example.package.tools.most<Small>());
            use_value<[i32; 4]>(example.package.tools.repeated<4>());
            use_value<(usize, i32)>(example.package.tools.counted<4>());
            use_value<(&i32)?>(example.package.tools.absent<&i32>());
            use_value<i32>(last());
        }
    "#,
        [implementation_dependency(export(&provider))],
    );

    assert!(
        !consumer.check_diagnostics().has_errors(),
        "{:#?}",
        consumer.check_diagnostics()
    );

    consumer
        .codegen_graph_for_test()
        .expect("the program must reach code generation");
}
