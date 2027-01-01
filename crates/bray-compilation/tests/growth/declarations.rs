use crate::{assert_grows, assert_grows_with_the_program, repeated};

#[test]
fn functions_that_call_each_other_in_a_circle() {
    assert_grows_with_the_program(250, |size| {
        let functions = repeated(size, |index| {
            let next = (index + 1) % size;

            format!("func f{index}(pos n: u32) -> u32 {{ if n == 0 {{ return 0; }} return f{next}(n - 1); }}")
        });

        format!("module app;\n\n{functions}\n\nfunc main() {{}}\n")
    });
}

#[test]
fn methods_of_one_trait() {
    assert_grows_with_the_program(250, |size| {
        let methods = repeated(size, |index| format!("    func m{index}() -> u32;"));
        let implementations = repeated(size, |index| format!("    func m{index}() -> u32 {{ return self.n; }}"));

        format!(
            "module app;\n\ntrait Big\n{{\n{methods}\n}}\n\nstruct S {{ n: u32; }}\n\nimpl S(Big)\n{{\n{implementations}\n}}\n\nfunc main() {{}}\n"
        )
    });
}

#[test]
fn the_interface_of_generic_functions_that_call_each_other() {
    for last in ["f0", "end"] {
        assert_grows(
            100,
            |size| {
                let functions = repeated(size, |index| {
                    let next = if index + 1 == size {
                        last.to_owned()
                    } else {
                        format!("f{}", index + 1)
                    };

                    format!("public func f{index}<T>(pos n: u32) {{ if n != 0 {{ {next}<T>(n - 1); }} }}")
                });

                format!("module app;\n\npublic func end<T>(pos n: u32) {{}}\n\n{functions}\n")
            },
            |compilation| {
                let interface = compilation
                    .package_interface_export_bundle()
                    .expect("the package exports its interface");

                assert!(interface.is_ok(), "the interface must be complete: {interface:?}");
            },
        );
    }
}
