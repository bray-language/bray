use std::path::{Path, PathBuf};

use bray_base::{Cancellation, CompletedStagedFile, FileReplacementMode};

use super::locator::GenerationLocator;
use super::retention::{remove_empty_bundle, remove_published_file};
use super::transaction::ManagedLayout;
use super::transaction::storage_failure;
use crate::publication::diagnostic::OutputFailure;
use crate::publication::diagnostic::PublicationErrorKind;
use crate::publication::operation::{ArtifactPublicationFailure, PreparedArtifact, artifact_failure, output_failure};
use crate::publication::staging::replacement_mode;
use crate::storage::{create_managed_path, stage_owned_copy};
use crate::{OutputSink, PlannedArtifactDestination, ReplacementPolicy};

pub(super) struct CommittedPublicProjection {
    destination: PathBuf,
    backup: Option<CompletedStagedFile>,
}

pub(super) struct PreparedPublicProjection<'plan> {
    planned: &'plan crate::PlannedArtifact,
    destination: PathBuf,
    staged: Option<CompletedStagedFile>,
    backup: Option<CompletedStagedFile>,
}

pub(super) fn prepare_public_projections<'plan>(
    layout: &ManagedLayout,
    locator: GenerationLocator,
    prepared: &'plan [PreparedArtifact<'_, '_>],
    stale_paths: impl IntoIterator<Item = PathBuf>,
    replacement: ReplacementPolicy,
    cancellation: &dyn Cancellation,
) -> Result<Vec<PreparedPublicProjection<'plan>>, ArtifactPublicationFailure> {
    let generation = layout.metadata.join(locator.to_hex());
    let mut projections = Vec::with_capacity(prepared.len());

    for artifact in prepared {
        if cancellation.is_cancelled() {
            return Err(ArtifactPublicationFailure::Cancelled);
        }

        let PlannedArtifactDestination::Publish(OutputSink::ManagedFilesystem {
            artifact: relative, published, ..
        }) = artifact.planned.destination()
        else {
            return Err(artifact_failure(artifact.planned, PublicationErrorKind::InvalidContribution));
        };

        if replacement == ReplacementPolicy::RequireAbsent && published.exists() {
            return Err(output_failure(
                artifact.planned,
                OutputFailure::Commit(std::io::ErrorKind::AlreadyExists),
            ));
        }

        let source = generation.join(relative.to_path_buf());

        let backup = prepare_public_backup(&layout.staging, published, artifact.planned, cancellation)?;

        let staged = copy_public_projection(
            &source,
            &layout.staging,
            published,
            replacement_mode(replacement),
            artifact.planned,
            cancellation,
        )?;

        projections.push(PreparedPublicProjection {
            planned: artifact.planned,
            destination: published.clone(),
            staged: Some(staged),
            backup,
        });
    }

    for destination in stale_paths {
        let backup = prepare_public_backup(&layout.staging, &destination, prepared[0].planned, cancellation)?;

        if backup.is_some() {
            projections.push(PreparedPublicProjection {
                planned: prepared[0].planned,
                destination,
                staged: None,
                backup,
            });
        }
    }

    Ok(projections)
}

/// Replaces the public files. A removed debug bundle keeps its directories, so that a rollback can restore its file.
pub(super) fn commit_public_projections(
    root: &Path,
    projections: Vec<PreparedPublicProjection<'_>>,
    cancellation: &dyn Cancellation,
) -> Result<Vec<CommittedPublicProjection>, ArtifactPublicationFailure> {
    let mut committed = Vec::with_capacity(projections.len());

    for projection in projections {
        if cancellation.is_cancelled() {
            rollback_public_projections(committed, projection.planned)?;

            return Err(ArtifactPublicationFailure::Cancelled);
        }

        let promotion = match projection.staged {
            Some(staged) => create_public_directory(root, &projection.destination, projection.planned).and_then(|()| {
                staged
                    .promote(&projection.destination)
                    .map_err(|error| output_failure(projection.planned, OutputFailure::Commit(error.kind())))
            }),
            None => std::fs::remove_file(&projection.destination)
                .map_err(|error| output_failure(projection.planned, OutputFailure::Commit(error.kind()))),
        };

        if let Err(error) = promotion {
            // The failed promotion is the cause to report.
            let _ = remove_empty_bundle(&projection.destination);

            rollback_public_projections(committed, projection.planned)?;

            return Err(error);
        }

        committed.push(CommittedPublicProjection {
            destination: projection.destination,
            backup: projection.backup,
        });
    }

    Ok(committed)
}

pub(super) fn rollback_public_projections(
    projections: Vec<CommittedPublicProjection>,
    planned: &crate::PlannedArtifact,
) -> Result<(), ArtifactPublicationFailure> {
    for projection in projections.into_iter().rev() {
        match projection.backup {
            Some(backup) => backup
                .promote(&projection.destination)
                .map_err(|error| output_failure(planned, OutputFailure::Commit(error.kind())))?,
            None => match remove_published_file(&projection.destination) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(output_failure(planned, OutputFailure::Commit(error.kind())));
                }
            },
        }
    }

    Ok(())
}

/// Removes the debug bundles whose files a committed publication removed.
pub(super) fn remove_stale_bundles(committed: &[CommittedPublicProjection]) -> Result<(), crate::StorageError> {
    committed.iter().try_for_each(|projection| {
        remove_empty_bundle(&projection.destination)
            .map_err(|error| crate::StorageError::io(&projection.destination, crate::StorageOperation::Remove, error))
    })
}

/// Creates the directory of a companion that lies in a bundle beside the product.
fn create_public_directory(
    root: &Path,
    destination: &Path,
    planned: &crate::PlannedArtifact,
) -> Result<(), ArtifactPublicationFailure> {
    let directory = destination
        .strip_prefix(root)
        .ok()
        .and_then(Path::parent)
        .ok_or_else(|| artifact_failure(planned, PublicationErrorKind::InvalidContribution))?;

    create_managed_path(root, directory)
        .map(|_| ())
        .map_err(|error| storage_failure(planned, error))
}

fn prepare_public_backup(
    staging_directory: &Path,
    destination: &Path,
    planned: &crate::PlannedArtifact,
    cancellation: &dyn Cancellation,
) -> Result<Option<CompletedStagedFile>, ArtifactPublicationFailure> {
    match std::fs::symlink_metadata(destination) {
        Ok(metadata) if metadata.file_type().is_file() => copy_public_projection(
            destination,
            staging_directory,
            destination,
            FileReplacementMode::ReplaceExisting,
            planned,
            cancellation,
        )
        .map(Some),
        Ok(_) => Err(artifact_failure(planned, PublicationErrorKind::InvalidContribution)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(artifact_failure(planned, PublicationErrorKind::Read(error.kind()))),
    }
}

fn copy_public_projection(
    source: &Path,
    staging_directory: &Path,
    destination: &Path,
    replacement: FileReplacementMode,
    planned: &crate::PlannedArtifact,
    cancellation: &dyn Cancellation,
) -> Result<CompletedStagedFile, ArtifactPublicationFailure> {
    stage_owned_copy(source, staging_directory, destination, replacement, cancellation)
        .map_err(|error| storage_failure(planned, error))
}
