mod completion;
mod diagnostics;
mod documentation;
mod identifiers;
mod keyword;
mod lookup;
mod paths;
mod position;
mod references;
mod semantic;

#[cfg(test)]
mod tests;

pub use completion::CompletionCandidate;
pub use identifiers::IdentifierMeaning;
pub use lookup::SemanticAvailability;
pub(super) use lookup::declaration_containers;
pub use position::CompletionPosition;
pub(super) use references::SourceReferenceIndex;
pub(super) use references::VisitEnd;
