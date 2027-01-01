use std::cmp::Ordering;
use std::sync::Arc;

use crate::{ModulePathKey, PackageIdentity, SymbolKind, SymbolName, SymbolOrdinal, SynthesizedSymbolRole};

/// The external identity rule used for a declaration under a semantic owner.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ExternalDeclarationIdentity {
    /// Identity is determined by the declaration's ordinary name.
    Name(SymbolName),
    /// Identity is determined by a stable owner-relative ordinal.
    Ordinal(SymbolOrdinal),
}

/// What identifies a symbol among the symbols of its owner.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ExternalSymbolIdentity {
    /// A package root, which has no owner.
    Package(PackageIdentity),
    /// A logical module with its complete package-relative path.
    Module(ModulePathKey),
    /// A declaration.
    Declaration {
        /// The exact semantic category of the declaration.
        kind: SymbolKind,
        /// The category-specific owner-relative identity rule.
        identity: ExternalDeclarationIdentity,
    },
    /// A symbol that the compiler derives from its owner.
    Synthesized {
        /// The closed synthesized role.
        role: SynthesizedSymbolRole,
        /// The owner-relative ordinal required by repeated synthesized roles.
        ordinal: Option<SymbolOrdinal>,
    },
}

impl ExternalSymbolIdentity {
    /// Returns the exact semantic kind of the symbol.
    pub const fn kind(&self) -> SymbolKind {
        match self {
            Self::Package(_) => SymbolKind::Package,
            Self::Module(_) => SymbolKind::Module,
            Self::Declaration { kind, .. } => *kind,
            Self::Synthesized { role, .. } => role.kind(),
        }
    }

    /// Returns the name of a declaration that has one.
    pub const fn name(&self) -> Option<&SymbolName> {
        match self {
            Self::Declaration {
                identity: ExternalDeclarationIdentity::Name(name), ..
            } => Some(name),
            _ => None,
        }
    }

    /// Returns whether a declaration or a synthesized symbol has a kind and an ordinal that a key can have.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Package(_) | Self::Module(_) => true,
            Self::Declaration { kind, .. } => can_be_external_declaration(*kind),
            Self::Synthesized { role, ordinal } => role.check_ordinal(*ordinal).is_ok(),
        }
    }

    /// Orders two symbols as their keys do: by form, then by owner, then by identity.
    ///
    /// The owners can be anything that has the order of their keys.
    pub(crate) fn cmp_with_owners<O: Ord>(&self, owner: &O, other: &Self, other_owner: &O) -> Ordering {
        self.form()
            .cmp(&other.form())
            .then_with(|| owner.cmp(other_owner))
            .then_with(|| self.cmp(other))
    }

    const fn form(&self) -> u8 {
        match self {
            Self::Package(_) => 0,
            Self::Module(_) => 1,
            Self::Declaration { .. } => 2,
            Self::Synthesized { .. } => 3,
        }
    }
}

/// A cheaply cloned structured identity for an interface-addressable symbol.
///
/// The key contains semantic ownership and category-specific identity components. It never
/// contains source paths, source ranges, declaration IDs, or compilation-local IDs.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ExternalSymbolKey(Arc<ExternalSymbolKeyData>);

#[derive(Debug, Eq, Hash, PartialEq)]
struct ExternalSymbolKeyData {
    owner: Option<ExternalSymbolKey>,
    identity: ExternalSymbolIdentity,
}

impl Ord for ExternalSymbolKey {
    fn cmp(&self, other: &Self) -> Ordering {
        // Most keys that are compared share the keys of their owners, which `Arc` checks only for equality.
        if Arc::ptr_eq(&self.0, &other.0) {
            Ordering::Equal
        } else {
            self.identity().cmp_with_owners(&self.0.owner, other.identity(), &other.0.owner)
        }
    }
}

impl PartialOrd for ExternalSymbolKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl ExternalSymbolKey {
    /// Creates the key of a symbol from the key of its owner. Only a package has no owner, and only a package owns
    /// modules.
    pub fn new(owner: Option<Self>, identity: ExternalSymbolIdentity) -> Option<Self> {
        let has_valid_owner = match (&identity, &owner) {
            (ExternalSymbolIdentity::Package(_), owner) => owner.is_none(),
            (ExternalSymbolIdentity::Module(_), owner) => {
                owner.as_ref().is_some_and(|owner| owner.kind() == SymbolKind::Package)
            }
            (_, owner) => owner.is_some(),
        };

        (has_valid_owner && identity.is_valid()).then(|| Self(Arc::new(ExternalSymbolKeyData { owner, identity })))
    }

    /// Creates an external package-root key.
    pub fn package(identity: PackageIdentity) -> Self {
        Self(Arc::new(ExternalSymbolKeyData {
            owner: None,
            identity: ExternalSymbolIdentity::Package(identity),
        }))
    }

    /// Creates a module key when the owner is a package root.
    pub fn module(package: ExternalSymbolKey, path: ModulePathKey) -> Option<Self> {
        Self::new(Some(package), ExternalSymbolIdentity::Module(path))
    }

    /// Creates a named declaration key when the kind can be interface-addressable.
    pub fn named(owner: ExternalSymbolKey, kind: SymbolKind, name: SymbolName) -> Option<Self> {
        let identity = ExternalDeclarationIdentity::Name(name);

        Self::new(Some(owner), ExternalSymbolIdentity::Declaration { kind, identity })
    }

    /// Creates an owner-relative ordinal declaration key.
    ///
    /// This form covers parameters and independently identified declarations such as overload
    /// arms. The producer remains responsible for selecting the language-defined identity form.
    pub fn ordinal(owner: ExternalSymbolKey, kind: SymbolKind, ordinal: SymbolOrdinal) -> Option<Self> {
        let identity = ExternalDeclarationIdentity::Ordinal(ordinal);

        Self::new(Some(owner), ExternalSymbolIdentity::Declaration { kind, identity })
    }

    /// Creates a synthesized key when the role and ordinal shape agree.
    pub fn synthesized(
        owner: ExternalSymbolKey,
        role: SynthesizedSymbolRole,
        ordinal: Option<SymbolOrdinal>,
    ) -> Result<Self, crate::SynthesizedOrdinalError> {
        role.check_ordinal(ordinal)?;

        let identity = ExternalSymbolIdentity::Synthesized { role, ordinal };

        Ok(Self(Arc::new(ExternalSymbolKeyData { owner: Some(owner), identity })))
    }

    /// Returns what identifies the symbol among the symbols of its owner.
    pub fn identity(&self) -> &ExternalSymbolIdentity {
        &self.0.identity
    }

    /// Returns the exact symbol kind represented by this key.
    pub fn kind(&self) -> SymbolKind {
        self.identity().kind()
    }

    /// Returns the immediate semantic owner, or `None` for a package root.
    pub fn owner(&self) -> Option<&Self> {
        self.0.owner.as_ref()
    }

    /// Returns this key and the keys of its owners up to the package.
    pub fn ancestors(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |key| key.owner())
    }

    /// Returns the defining package identity.
    pub fn package_identity(&self) -> &PackageIdentity {
        self.ancestors()
            .find_map(|key| match key.identity() {
                ExternalSymbolIdentity::Package(identity) => Some(identity),
                _ => None,
            })
            .expect("the owners of every key lead to a package")
    }
}

const fn can_be_external_declaration(kind: SymbolKind) -> bool {
    kind.has_compilation_wide_id()
        && !matches!(
            kind,
            SymbolKind::CompilerKnownEnvironment
                | SymbolKind::Package
                | SymbolKind::Module
                | SymbolKind::ReceiverParameter
                | SymbolKind::CallableParameterDefaultProvider
                | SymbolKind::StructFieldDefaultProvider
                | SymbolKind::UnionPayloadDefaultProvider
        )
}

#[cfg(test)]
mod tests {
    use super::ExternalSymbolKey;
    use crate::{ModulePathKey, PackageIdentity, SymbolKind, SymbolName, SymbolOrdinal, SynthesizedSymbolRole};

    fn package_identity() -> PackageIdentity {
        match PackageIdentity::try_new("example.package") {
            Some(identity) => identity,
            None => panic!("test package identity must be valid"),
        }
    }

    fn name(value: &str) -> SymbolName {
        match SymbolName::try_new(value) {
            Some(name) => name,
            None => panic!("test symbol name must be valid"),
        }
    }

    fn package_key() -> ExternalSymbolKey {
        ExternalSymbolKey::package(package_identity())
    }

    fn module_key() -> ExternalSymbolKey {
        let Ok(path) = ModulePathKey::try_new(["example", "module"]) else {
            panic!("test module path must be valid");
        };

        match ExternalSymbolKey::module(package_key(), path) {
            Some(key) => key,
            None => panic!("package root must be a valid module owner"),
        }
    }

    #[test]
    fn external_keys_are_structured_and_deterministic() {
        let first = ExternalSymbolKey::named(module_key(), SymbolKind::Function, name("run"));
        let second = ExternalSymbolKey::named(module_key(), SymbolKind::Function, name("run"));

        assert_eq!(first, second);

        let Some(first) = first else {
            panic!("function must support named external identity");
        };

        assert_eq!(first.kind(), SymbolKind::Function);
        assert_eq!(first.package_identity(), &package_identity());

        assert_eq!(first.identity().name().map(SymbolName::as_str), Some("run"));
    }

    #[test]
    fn external_key_components_affect_identity() {
        let named = ExternalSymbolKey::named(module_key(), SymbolKind::Function, name("run"));

        let ordinal = ExternalSymbolKey::ordinal(module_key(), SymbolKind::Function, SymbolOrdinal::new(0));

        let other_kind = ExternalSymbolKey::named(module_key(), SymbolKind::Predicate, name("run"));

        assert_ne!(named, ordinal);
        assert_ne!(named, other_kind);
    }

    #[test]
    fn invalid_external_key_shapes_are_rejected() {
        assert_eq!(SymbolName::try_new(""), None);

        assert_eq!(
            ExternalSymbolKey::named(module_key(), SymbolKind::LocalBinding, name("local")),
            None
        );

        let Ok(path) = ModulePathKey::try_new(["nested"]) else {
            panic!("test module path must be valid");
        };

        assert_eq!(ExternalSymbolKey::module(module_key(), path), None);

        assert_eq!(
            ExternalSymbolKey::synthesized(
                module_key(),
                SynthesizedSymbolRole::ReceiverParameter,
                Some(SymbolOrdinal::new(0))
            ),
            Err(crate::SynthesizedOrdinalError::Forbidden)
        );
    }

    #[test]
    fn synthesized_keys_validate_role_ordinals() {
        let implementation =
            ExternalSymbolKey::ordinal(module_key(), SymbolKind::InherentImplementation, SymbolOrdinal::new(0));

        let Some(implementation) = implementation else {
            panic!("implementation must support owner-relative identity");
        };

        let inferred = ExternalSymbolKey::synthesized(
            implementation,
            SynthesizedSymbolRole::InferredImplementationTypeParameter,
            Some(SymbolOrdinal::new(1)),
        );

        let Ok(inferred) = inferred else {
            panic!("inferred parameter role requires an ordinal");
        };

        assert_eq!(inferred.kind(), SymbolKind::GenericTypeParameter);
    }

    #[test]
    fn external_keys_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<ExternalSymbolKey>();
        assert_send_sync::<SymbolName>();
    }
}
