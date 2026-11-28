//! Cached analysis artifacts, one directory per key.
//!
//! An entry is `{store}/cache/run/{digest}/` holding the workspace path-inclusion facts, the call graph, and the
//! inputs that produced them. Each artifact is written atomically and is valid on its own for its key, so a run that
//! needs one the entry lacks computes just that one and adds it. Only the entry for the current key is kept.
//!
//! The compressed IR of a target is not in it: it is kept in `{store}/cache/run-crates/` under the digest of what
//! that crate can see, its own sources and those of the local crates it depends on, so that an edit to a crate that is
//! not one of those leaves it as it was. Only the newest of a crate is kept.

use super::key::Inputs;
use crate::{CordialResult, CrateIr, StoreLayout};
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::instrument;

const INPUTS_FILE: &str = "inputs.json";
const ZSTD_LEVEL: i32 = 3;

/// The cache entry for one key.
#[derive(Debug)]
pub(crate) struct RunCache {
    /// `{store}/cache/run`, holding one directory per key ever written.
    root: PathBuf,
    directory: PathBuf,
    inputs: Inputs,
    pruned: AtomicBool,
}

impl RunCache {
    /// The store home this entry's store is in: the shared sysroot cache, and the base state in it, are
    /// beside the projects' stores.
    pub(crate) fn home(&self) -> PathBuf {
        self.root
            .ancestors()
            .nth(3)
            .map_or_else(|| self.root.clone(), PathBuf::from)
    }

    /// Where the saved analysis database lives: one slot beside the run cache,
    /// replaced each time a run saves.
    pub(crate) fn state_dir(&self) -> PathBuf {
        self.root
            .parent()
            .unwrap_or(&self.root)
            .join("analysis-state")
    }

    /// The entry for `inputs` in `store`; nothing is created until a write.
    #[instrument(level = "debug", skip(store, inputs))]
    #[hotpath::measure]
    pub(crate) fn open(store: &StoreLayout, inputs: Inputs) -> Self {
        let root = store.cache_dir().join("run");
        Self {
            directory: root.join(inputs.digest()),
            root,
            inputs,
            pruned: AtomicBool::new(false),
        }
    }

    /// A target's cached IR, if this entry has it.
    #[instrument(level = "debug", skip(self), err(level = "warn"))]
    #[hotpath::measure(impl_type = "RunCache")]
    pub(crate) fn read_crate_ir(&self, crate_name: &str) -> CordialResult<Option<CrateIr>> {
        let path = self.crate_path(crate_name);
        if !path.is_file() {
            return Ok(None);
        }
        CrateIr::read_cache(&path).map(Some)
    }

    /// Encode the borrowed IR before returning. A temporary file is published
    /// atomically only after encoding succeeds; no graph-sized snapshot is held.
    #[instrument(level = "debug", skip(self, ir), err(level = "warn"))]
    #[hotpath::measure(impl_type = "RunCache")]
    pub(crate) fn write_crate_ir(&self, crate_name: &str, ir: &CrateIr) -> CordialResult<()> {
        self.begin_write()?;
        let path = self.crate_path(crate_name);
        let directory = self.crates_dir();
        std::fs::create_dir_all(&directory)?;
        write_ir(&path, ir)?;
        // What an earlier edit of what the crate sees left is not read again.
        let prefix = format!("{}-", crate_name.replace('-', "_"));
        for entry in std::fs::read_dir(&directory)?.filter_map(Result::ok) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.path() != path && name.starts_with(&prefix) && name.ends_with(".ir.zst") {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// The workspace path-inclusion facts, if this entry has them.
    #[cfg(feature = "derives")]
    #[instrument(level = "debug", skip(self), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn read_path_inclusions(
        &self,
    ) -> CordialResult<Option<crate::ir::PathInclusionFacts>> {
        read_json(&self.directory.join("path_inclusions.json.zst"))
    }

    /// Record the workspace path-inclusion facts in this entry.
    #[cfg(feature = "derives")]
    #[instrument(level = "debug", skip(self, facts), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn write_path_inclusions(
        &self,
        facts: &crate::ir::PathInclusionFacts,
    ) -> CordialResult<()> {
        self.begin_write()?;
        write_json(&self.directory.join("path_inclusions.json.zst"), facts)
    }

    /// The workspace call-graph facts evaluated under `policy`, if this entry
    /// has them. The graph is a function of the crate IRs and path inclusions,
    /// which the entry's key already covers, and of the policy, which `policy`
    /// names.
    #[cfg(feature = "tracing")]
    #[instrument(level = "debug", skip(self), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn read_call_graph(
        &self,
        policy: &str,
    ) -> CordialResult<Option<crate::etiquettes::tracing::CallGraphFacts>> {
        read_json(&self.call_graph_path(policy))
    }

    /// Record the workspace call-graph facts evaluated under `policy`.
    #[cfg(feature = "tracing")]
    #[instrument(level = "debug", skip(self, facts), err(level = "warn"))]
    #[hotpath::measure]
    pub(crate) fn write_call_graph(
        &self,
        policy: &str,
        facts: &crate::etiquettes::tracing::CallGraphFacts,
    ) -> CordialResult<()> {
        self.begin_write()?;
        write_json(&self.call_graph_path(policy), facts)
    }

    #[cfg(feature = "tracing")]
    #[instrument(level = "trace", skip(self))]
    fn call_graph_path(&self, policy: &str) -> PathBuf {
        self.directory.join(format!("call_graph-{policy}.json.zst"))
    }

    /// Inputs of the crate `crate_name` that differ from the most recent other entry, for a miss message. Empty when
    /// there is no earlier entry to compare with.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure]
    pub(crate) fn changed_since_last(&self, crate_name: &str) -> Vec<String> {
        let newest = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.path() != self.directory)
            .filter_map(|entry| {
                let modified = entry.metadata().ok()?.modified().ok()?;
                Some((modified, entry.path()))
            })
            .max();
        let Some((_, previous)) = newest else {
            return Vec::new();
        };
        match read_json::<Inputs>(&previous.join(INPUTS_FILE)) {
            Ok(Some(earlier)) => self
                .inputs
                .within(crate_name)
                .changed_since(&earlier.within(crate_name)),
            _ => Vec::new(),
        }
    }

    /// Create this entry's directory, record its inputs, and drop other entries.
    #[instrument(level = "debug", skip(self), err(level = "warn"))]
    #[hotpath::measure]
    fn begin_write(&self) -> CordialResult<()> {
        if self.pruned.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.directory)?;
        write_json(&self.directory.join(INPUTS_FILE), &self.inputs)?;
        for entry in std::fs::read_dir(&self.root)?.filter_map(Result::ok) {
            if entry.path() != self.directory && entry.path().is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// Where the IR of every crate is kept, beside the run entries.
    #[instrument(level = "trace", skip(self))]
    fn crates_dir(&self) -> PathBuf {
        self.root
            .parent()
            .unwrap_or(&self.root)
            .join("run-crates")
    }

    /// Where the IR of a crate is kept for what it can see now.
    #[instrument(level = "trace", skip(self))]
    fn crate_path(&self, crate_name: &str) -> PathBuf {
        let seen = self.inputs.within(crate_name).digest();
        self.crates_dir().join(format!(
            "{}-{seen}.ir.zst",
            crate_name.replace('-', "_")
        ))
    }
}

#[instrument(level = "debug", skip(path))]
#[hotpath::measure]
fn partial_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".partial");
    path.with_file_name(name)
}

#[instrument(level = "debug", skip(value, path), err(level = "warn"))]
#[hotpath::measure]
fn write_json<T: Serialize>(path: &Path, value: &T) -> CordialResult<()> {
    let partial = partial_path(path);
    let encoder = zstd::stream::write::Encoder::new(std::fs::File::create(&partial)?, ZSTD_LEVEL)?;
    // The JSON writer emits many small writes; batch them for the encoder.
    let mut out = std::io::BufWriter::with_capacity(1 << 16, encoder);
    serde_json::to_writer(&mut out, value)?;
    out.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .finish()?;
    std::fs::rename(&partial, path)?;
    Ok(())
}

#[instrument(level = "debug", err(level = "warn"), skip(path))]
#[hotpath::measure]
fn read_json<T: DeserializeOwned>(path: &Path) -> CordialResult<Option<T>> {
    if !path.is_file() {
        return Ok(None);
    }
    let decoder = zstd::stream::read::Decoder::new(std::fs::File::open(path)?)?;
    Ok(Some(serde_json::from_reader(std::io::BufReader::new(
        decoder,
    ))?))
}

/// Publish a complete borrowed graph; drop removes temporary files on errors or unwind.
#[instrument(level = "debug", skip(path, ir), err(level = "warn"))]
#[hotpath::measure]
pub(crate) fn write_ir(path: &Path, ir: &CrateIr) -> CordialResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("IR cache has no parent"))?;
    let staged = tempfile::NamedTempFile::new_in(parent)?;
    ir.write_cache(staged.path())?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}
