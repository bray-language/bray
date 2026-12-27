use bray_compiler_known::RepresentationRole;

use super::shape::AbiField;

pub(super) const OBSERVATION_FIELDS: &[AbiField] = &[
    AbiField::Scalar(RepresentationRole::ScalarI32),
    AbiField::Scalar(RepresentationRole::ScalarU32),
];

pub(super) const RESOLUTION_FIELDS: &[AbiField] = &[
    AbiField::Scalar(RepresentationRole::ScalarU32),
    AbiField::Scalar(RepresentationRole::ScalarU32),
    AbiField::Scalar(RepresentationRole::ScalarI64),
    AbiField::Scalar(RepresentationRole::ScalarI64),
];
