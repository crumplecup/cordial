//! Canonical source inputs and semantic queries for the shared source loader.

mod compiled;
mod context;
mod inputs;
mod packages;
mod source;
mod sync;
mod workspace;

use std::path::Path;

pub use sync::SyncOutcome;

use super::{Reporter, SourceDatabase};
use ra_ap_hir::ChangeWithProcMacros;
use ra_ap_ide_db::base_db::SourceDatabase as RaSourceDatabase;
use ra_ap_vfs::{Vfs, VfsPath};
use tracing::instrument;

use crate::{CordialError, CordialResult};

impl SourceDatabase {
    /// Create the source-input owner before Cargo context is available.
    /// Existing syntax collectors consume these inputs during their migration.
    #[instrument(level = "debug")]
    #[hotpath::measure]
    pub(crate) fn new() -> Self {
        Self {
            db: super::scan_queries::empty_database(),
            vfs: Vfs::default(),
            revision: 1,
            workspace: None,
            external_packages: Vec::new(),
            cargo_options: None,
            proc_macro_server: None,
            reporter: Reporter::default(),
            saved: None,
            saved_once: false,
            persisted_at_load: salsa::persisted_executions(),
            persisted_at_save: salsa::persisted_executions(),
            saving_after_the_flips: false,
            targets_follow: false,
            kept_from_the_flips: 0,
            kept_by_context: std::collections::HashMap::new(),
            files_reached_by_the_flips: std::sync::atomic::AtomicU64::new(0),
            flip_layer: std::sync::Mutex::new(None),
            spill: None,
            restored: false,
            resume_contexts: None,
            #[cfg(feature = "cfg_hygiene")]
            workspace_root: None,
        }
    }

    /// Say whether the run projects more targets after the next. What a run keeps of its flips and has no use for is marked idle once, when its last target is done: marked
    /// after each, what one target keeps was marked for not being another's, and unmarked by the next run.
    #[instrument(level = "debug", skip(self))]
    pub fn more_targets_follow(&mut self, follow: bool) {
        self.targets_follow = follow;
    }

    /// Say future long phases through `reporter`.
    #[instrument(level = "trace", skip(self, reporter))]
    pub(crate) fn set_reporter(&mut self, reporter: Reporter) {
        self.reporter = reporter;
    }

    /// Register one source input and return the database-owned text snapshot.
    /// The source session freezes each input until the next analysis run.
    #[instrument(level = "debug", skip(self, path, text), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn capture(&mut self, path: &Path, text: &str) -> CordialResult<String> {
        let path = std::path::absolute(path)?;
        let text_path = path
            .to_str()
            .ok_or_else(|| CordialError::not_found(path.clone()))?;
        let vfs_path = VfsPath::new_real_path(text_path.to_owned());
        self.vfs
            .set_file_contents(vfs_path.clone(), Some(text.as_bytes().to_vec()));
        let (file, _) = self
            .vfs
            .file_id(&vfs_path)
            .ok_or_else(|| CordialError::not_found(path))?;
        // At the durability of the file's root, as every write of a text is: what was made from it assumed no less.
        let durability = ra_ap_ide_db::base_db::file_text_durability_of(&self.db, file);
        self.db.set_file_text_with_durability(file, text, durability);
        Ok(self.db.file_text(file).text(&self.db).to_string())
    }

    /// Freeze a loader input without parsing it. Repeated reads reuse the
    /// database value, including virtual revisions made by candidate analysis.
    #[cfg(feature = "cfg_hygiene")]
    #[instrument(level = "debug", skip(self, path), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn input_text(&mut self, path: &Path) -> CordialResult<Option<String>> {
        self.captured_text(path, None)
    }

    /// Return frozen database text, seeding an unseen input from supplied loader
    /// bytes before consulting disk. This path never requests a syntax tree.
    #[instrument(level = "debug", skip(self, path, supplied), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn captured_text(
        &mut self,
        path: &Path,
        supplied: Option<&str>,
    ) -> CordialResult<Option<String>> {
        use std::io::ErrorKind;
        let absolute = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == ErrorKind::NotFound => std::path::absolute(path)?,
            Err(error) => return Err(error.into()),
        };
        let text_path = absolute
            .to_str()
            .ok_or_else(|| CordialError::not_found(absolute.clone()))?;
        let vfs_path = VfsPath::new_real_path(text_path.to_owned());
        if let Some((file, _excluded)) = self.vfs.file_id(&vfs_path) {
            return Ok(Some(self.db.file_text(file).text(&self.db).to_string()));
        }
        if let Some(text) = supplied {
            return Ok(Some(self.capture(&absolute, text)?));
        }
        match std::fs::read_to_string(&absolute) {
            Ok(text) => Ok(Some(self.capture(&absolute, &text)?)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// What `id` stands for, as text that is the same in every process: where the
    /// definition's name is written, or a marker that it has no site of its own.
    #[instrument(level = "debug", skip(self, id))]
    #[hotpath::measure]
    pub fn describe_item(&self, id: crate::SemanticItemId) -> String {
        super::types::description(&self.db, id)
    }

    /// What the Salsa database holds now: memoised results per query, and slots, bytes and
    /// claimed slots per input, identity and tracked struct. It needs the database exclusively and
    /// walks every memo.
    #[cfg(feature = "hotpath")]
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure]
    pub fn salsa_footprint(&mut self) -> crate::SalsaFootprint {
        crate::storage::salsa_footprint(&mut self.db)
    }

    /// Whether `id` names a definition this database can find again from its
    /// description. A declaration only a cfg context has is not found this way
    /// from its context-independent identity: the context that has it finds it.
    #[instrument(level = "debug", skip(self, id))]
    #[hotpath::measure]
    pub fn knows_item(&self, id: crate::SemanticItemId) -> bool {
        super::types::definition(&self.db, id).is_some()
    }

    /// Change one already-loaded source input without reloading Cargo or writing
    /// the file. Unsupported/new paths fail before changing database state.
    #[instrument(level = "debug", skip(self, path, text), err(level = "warn"))]
    #[hotpath::measure]
    pub fn change_file(&mut self, path: &Path, text: String) -> CordialResult<()> {
        self.check_virtual_input(path)?;
        let file = self.file_id(path)?;
        let mut change = ChangeWithProcMacros::default();
        change.change_file(file, Some(text.clone()));
        change.apply(&mut self.db);
        self.revision += 1;
        Ok(())
    }

    #[instrument(level = "trace", skip(self, path), err(level = "warn"))]
    pub(super) fn file_id(&self, path: &Path) -> CordialResult<ra_ap_vfs::FileId> {
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::path::absolute(path)?
            }
            Err(error) => return Err(error.into()),
        };
        // VfsPath takes an absolute UTF-8 path. Refuse unsupported filesystem
        // names before crossing the upstream API's assertion boundary.
        let text = path
            .to_str()
            .ok_or_else(|| CordialError::not_found(path.clone()))?;
        let vfs_path = VfsPath::new_real_path(text.to_owned());
        self.vfs
            .file_id(&vfs_path)
            .map(|(id, _excluded)| id)
            .ok_or_else(|| CordialError::not_found(path))
    }
}
