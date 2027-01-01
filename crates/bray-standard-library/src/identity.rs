use bray_symbols::PackageIdentity;

/// Canonical public standard library package identity.
pub const PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY: &str = "std";

/// Identity of the package with the declarations that the language rules rely on.
pub const CORE_PACKAGE_IDENTITY: &str = "core";

/// The packages that a toolchain gives to every program, each after the ones that it depends on.
pub const TOOLCHAIN_LIBRARY_PACKAGES: [&str; 2] = [
    CORE_PACKAGE_IDENTITY,
    PUBLIC_STANDARD_LIBRARY_PACKAGE_IDENTITY,
];

/// Canonical public standard library product identity.
pub const PUBLIC_STANDARD_LIBRARY_PRODUCT_IDENTITY: &str = "library";

/// Native package that supplies the compiler builtins generated code can call.
pub const COMPILER_SUPPORT_PACKAGE_IDENTITY: &str = "native.bray_compiler_support";

/// Canonical public standard library surface identity.
pub const PUBLIC_STANDARD_LIBRARY_SURFACE_IDENTITY: &str = "public";

/// Returns whether a toolchain gives a package to every program.
pub fn is_toolchain_library_package(package: &PackageIdentity) -> bool {
    TOOLCHAIN_LIBRARY_PACKAGES.contains(&package.as_str())
}

/// Returns whether only a toolchain may declare a package, because its identity starts with that of a package which
/// every program gets.
pub fn is_reserved_standard_library_package(package: &PackageIdentity) -> bool {
    let root = package.as_str().split('.').next();

    root.is_some_and(|root| TOOLCHAIN_LIBRARY_PACKAGES.contains(&root))
}

#[cfg(test)]
mod tests {
    use bray_symbols::PackageIdentity;

    use super::{is_reserved_standard_library_package, is_toolchain_library_package};

    #[test]
    fn the_names_below_the_library_packages_are_reserved() {
        for public in ["core", "std"].map(package) {
            assert!(is_toolchain_library_package(&public));
            assert!(is_reserved_standard_library_package(&public));
        }

        for support in ["core.runtime", "std.runtime"].map(package) {
            assert!(!is_toolchain_library_package(&support));
            assert!(is_reserved_standard_library_package(&support));
        }

        assert!(!is_reserved_standard_library_package(&package("stdish.runtime")));
        assert!(!is_reserved_standard_library_package(&package("corelib")));
    }

    fn package(value: &str) -> PackageIdentity {
        PackageIdentity::try_new(value).unwrap_or_else(|| panic!("test package identity must be valid: {value}"))
    }
}
