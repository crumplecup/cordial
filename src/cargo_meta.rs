//! What `cargo metadata` says of a project, asked once and kept while the manifests it was made from are as they were.
//!
//! A run asked it about twenty times (the crate targets, each plugin that lists the workspace's members, the features of a dependency, the
//! version of a member, whether `amenable` is a dependency), and each answer is a resolution of the whole graph: 6.1 s for cordial, and 1.0 s
//! when cargo is told not to look at the registry (`--offline`), which it does when it can, since a project with a `Cargo.lock` has what it
//! asks for. One call that does not touch the network, kept for the run and made again when a manifest or the lock changes, is what a run
//! needs of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use cargo_metadata::{CargoOpt, Metadata, MetadataCommand};
use tracing::instrument;

/// Which answer is asked for: the same project has one of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetadataKind {
    /// The packages and what they depend on, as the default features say.
    Default,
    /// The same with every feature of the workspace turned on.
    AllFeatures,
    /// The packages of the workspace and not what they depend on.
    NoDependencies,
}

/// A manifest or the lock, with when it last changed: what an answer was made from.
type Stamp = Vec<(PathBuf, Option<SystemTime>)>;

struct Kept {
    stamp: Stamp,
    metadata: Arc<Metadata>,
}

/// The answers kept, by the directory they were asked in and their kind.
static KEPT: Mutex<Option<HashMap<(PathBuf, MetadataKind), Kept>>> = Mutex::new(None);

fn stamp_of(root: &Path, metadata: &Metadata) -> Stamp {
    let mut files: Vec<PathBuf> = vec![root.join("Cargo.toml"), root.join("Cargo.lock"), metadata.workspace_root.join("Cargo.lock").into_std_path_buf()];
    files.extend(metadata.workspace_packages().iter().map(|package| package.manifest_path.clone().into_std_path_buf()));
    files.sort();
    files.dedup();
    files.into_iter().map(|file| (file.clone(), std::fs::metadata(&file).and_then(|found| found.modified()).ok())).collect()
}

fn still_as_it_was(stamp: &Stamp) -> bool {
    stamp.iter().all(|(file, was)| std::fs::metadata(file).and_then(|found| found.modified()).ok() == *was)
}

/// One call of cargo: without the registry when `offline`.
fn ask(cargo: Option<&Path>, root: &Path, kind: MetadataKind, offline: bool) -> Result<Metadata, cargo_metadata::Error> {
    let mut command = MetadataCommand::new();
    command.current_dir(root);
    if let Some(cargo) = cargo {
        command.cargo_path(cargo);
    }
    match kind {
        MetadataKind::Default => {}
        MetadataKind::AllFeatures => {
            command.features(CargoOpt::AllFeatures);
        }
        MetadataKind::NoDependencies => {
            command.no_deps();
        }
    }
    if offline {
        command.other_options(vec!["--offline".to_owned()]);
    }
    command.exec()
}

/// What `cargo metadata` says of the project in `root`, kept for as long as its manifests and lock are as they were.
///
/// # Errors
///
/// Cargo's own, when it cannot say, offline or not.
#[instrument(level = "debug", err(level = "warn"))]
pub fn workspace_metadata(root: &Path, kind: MetadataKind) -> Result<Arc<Metadata>, cargo_metadata::Error> {
    workspace_metadata_using(None, root, kind)
}

/// [`workspace_metadata`] with the cargo to ask, for a test that counts what it is asked.
///
/// # Errors
///
/// Cargo's own, when it cannot say, offline or not.
#[instrument(level = "debug", err(level = "warn"))]
pub fn workspace_metadata_using(cargo: Option<&Path>, root: &Path, kind: MetadataKind) -> Result<Arc<Metadata>, cargo_metadata::Error> {
    let key = (root.to_path_buf(), kind);
    if let Some(kept) = KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().and_then(|all| all.get(&key))
        && still_as_it_was(&kept.stamp)
    {
        return Ok(Arc::clone(&kept.metadata));
    }
    // A project with a lock has what it asks for, and cargo asked not to look at the registry says so in a sixth of the time; one that
    // does not (a dependency not downloaded yet) is asked again as it was.
    let metadata = match ask(cargo, root, kind, true) {
        Ok(metadata) => metadata,
        Err(offline) => {
            tracing::debug!(target: "cordial::cargo_meta", %offline, "cargo could not say offline: asked as it was");
            ask(cargo, root, kind, false)?
        }
    };
    let metadata = Arc::new(metadata);
    let stamp = stamp_of(root, &metadata);
    KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(key, Kept { stamp, metadata: Arc::clone(&metadata) });
    Ok(metadata)
}
