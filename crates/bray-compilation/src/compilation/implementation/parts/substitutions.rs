//! Under which generic arguments the constraints of a declaration have to hold.

use bray_symbols::{
    CheckedConstraintKind, GenericConstraintTemplate, GenericSubstitutionId, TypeExpressionTemplate, TypeId,
};

/// The generic arguments under which the constraints of a declaration have to hold.
///
/// An implementation for types that get its trait from their parts has one constraint on a part, which has to hold for
/// each part. Every other constraint has to hold once, also for a type without parts.
pub(in crate::compilation) struct ConstraintSubstitutions {
    whole: GenericSubstitutionId,
    parts: Option<PartSubstitutions>,
}

struct PartSubstitutions {
    /// The type that stands for a part, or nothing when each constraint is about a part.
    part: Option<TypeId>,
    each: Vec<GenericSubstitutionId>,
}

impl ConstraintSubstitutions {
    /// All constraints have to hold under the same arguments.
    pub(super) const fn shared(whole: GenericSubstitutionId) -> Self {
        Self { whole, parts: None }
    }

    /// The constraints on `part` have to hold under the arguments for `each` part, and the others under `whole`.
    pub(super) const fn for_parts(
        whole: GenericSubstitutionId,
        part: Option<TypeId>,
        each: Vec<GenericSubstitutionId>,
    ) -> Self {
        Self {
            whole,
            parts: Some(PartSubstitutions { part, each }),
        }
    }

    /// Returns the arguments under which a constraint has to hold.
    pub(in crate::compilation) fn of_constraint(
        &self,
        constraint: &GenericConstraintTemplate,
    ) -> &[GenericSubstitutionId] {
        let subject = match constraint {
            GenericConstraintTemplate::TraitSatisfaction {
                subject: TypeExpressionTemplate::Resolved(subject), ..
            } => Some(*subject),
            GenericConstraintTemplate::Resolved(constraint) => match constraint.kind() {
                CheckedConstraintKind::TraitSatisfaction { subject, .. } => Some(subject),
                _ => None,
            },
            _ => None,
        };

        self.of_subject(subject)
    }

    /// Returns the arguments under which a constraint on `subject` has to hold.
    pub(in crate::compilation) fn of_subject(&self, subject: Option<TypeId>) -> &[GenericSubstitutionId] {
        match &self.parts {
            Some(parts) if parts.part.is_none() || parts.part == subject => &parts.each,
            _ => std::slice::from_ref(&self.whole),
        }
    }

    /// Returns the arguments for each part, or the arguments of the declaration where nothing is asked of a part.
    pub(in crate::compilation) fn into_each(self) -> Vec<GenericSubstitutionId> {
        match self.parts {
            Some(parts) if !parts.each.is_empty() => parts.each,
            _ => vec![self.whole],
        }
    }
}
