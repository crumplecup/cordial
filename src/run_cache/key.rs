//! What a cached run depends on, and the digest that says whether it still holds.
//!
//! A cached analysis is valid only while every input that shaped it is
//! unchanged, and a stale hit would silently report wrong results. So the inputs
//! are gathered broadly: the Cordial binary, the options, the toolchain, the
//! build environment, and every file under every local package, because a build
//! script, an `include_str!` target or a test fixture can all change what the
//! analysis sees. Each input keeps a label, so a miss can say which one changed.

use super::digests::{DigestMemo, Remembered};
use crate::CordialResult;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use tracing::instrument;

/// Bump when the IR or what the analysis records changes shape.
pub(crate) const SCHEMA: u32 = 11;

#[cfg(feature = "tracing")]
/// A short digest of a serialisable policy, to name an artifact that depends on
/// it as well as on the entry's key.
#[instrument(level = "debug", skip(policy), err(level = "warn"))]
#[hotpath::measure]
pub(crate) fn policy_digest<T: serde::Serialize>(policy: &T) -> CordialResult<String> {
    let bytes = serde_json::to_vec(policy)?;
    Ok(hex(&Sha256::digest(bytes))[..16].to_owned())
}

/// Directory names never hashed: build output and version control.
const SKIPPED_DIRECTORIES: &[&str] = &["target", ".git", "node_modules"];

/// Marker Cargo writes into every build directory, whatever it is named.
const BUILD_DIRECTORY_MARKER: &str = "CACHEDIR.TAG";

/// Every input of one run, by label, and which crates can see which of its source files.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Inputs {
    values: BTreeMap<String, String>,
    #[serde(default)]
    scopes: Scopes,
}

/// Which package each source file is of, and which packages each package can see: itself and the local packages it
/// depends on, of any kind, and theirs.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Scopes {
    /// The package a source file (by the label of its input) is of.
    owners: BTreeMap<String, String>,
    /// The packages each package sees, by the name its crate has.
    visible: BTreeMap<String, BTreeSet<String>>,
}

impl Inputs {
    /// The digest naming this set of inputs.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure]
    pub(crate) fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        for (label, value) in &self.values {
            hasher.update(label.as_bytes());
            hasher.update([0]);
            hasher.update(value.as_bytes());
            hasher.update([0]);
        }
        hex(&hasher.finalize())
    }

    /// What the crate `crate_name` depends on: every input but the source files of the packages it cannot see. A
    /// crate that is not known keeps all of them. The sources of a package are the Rust files it owns: a manifest, a
    /// lock file or any other file counts for every crate, as it can change what the build of any of them is.
    #[instrument(level = "debug", skip(self))]
    #[hotpath::measure]
    pub(crate) fn within(&self, crate_name: &str) -> Self {
        let Some(visible) = self.scopes.visible.get(&normalised(crate_name)) else {
            return self.clone();
        };
        let values = self
            .values
            .iter()
            .filter(|(label, _)| {
                self.scopes
                    .owners
                    .get(*label)
                    .is_none_or(|package| visible.contains(package))
            })
            .map(|(label, value)| (label.clone(), value.clone()))
            .collect();
        Self {
            values,
            scopes: self.scopes.clone(),
        }
    }

    /// Labels whose value differs from `previous`, for a miss explanation.
    #[instrument(level = "debug", skip(self, previous))]
    #[hotpath::measure]
    pub(crate) fn changed_since(&self, previous: &Self) -> Vec<String> {
        let mut changed: Vec<String> = self
            .values
            .iter()
            .filter(|(label, value)| previous.values.get(*label) != Some(*value))
            .map(|(label, _)| label.clone())
            .collect();
        changed.extend(
            previous
                .values
                .keys()
                .filter(|label| !self.values.contains_key(*label))
                .cloned(),
        );
        changed
    }

    #[instrument(level = "debug", skip(self, label, value))]
    #[hotpath::measure]
    fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.values.insert(label.into(), value.into());
    }
}

/// A package's name as its crate is named.
fn normalised(name: &str) -> String {
    name.replace('-', "_")
}

/// One input file's label and what it hashed to.
struct Hashed {
    label: String,
    value: String,
    remembered: Option<Remembered>,
    /// The package whose source file it is, for a Rust file that a package owns.
    owner: Option<String>,
}

/// What the caller supplies; everything else is read from the machine.
#[derive(Debug, derive_new::new)]
pub(crate) struct KeyRequest<'a> {
    /// Root of the project being analysed.
    project_root: &'a Path,
    /// The Cargo options and cfg planning, in a stable text form.
    options: String,
    /// Where the digests of files already hashed are kept, if they are.
    digests: Option<PathBuf>,
}

/// Gather every input of a run on `request.project_root`.
#[instrument(level = "debug", skip_all, err(level = "warn"))]
#[hotpath::measure]
pub(crate) fn gather(request: &KeyRequest<'_>) -> CordialResult<Inputs> {
    let mut inputs = Inputs::default();
    inputs.put("schema", SCHEMA.to_string());
    inputs.put("cordial", executable_fingerprint());
    inputs.put("options", request.options.clone());
    inputs.put("rustc", rustc_version(request.project_root));
    for (name, value) in std::env::vars().filter(|(name, _)| shapes_the_build(name)) {
        inputs.put(format!("env:{name}"), value);
    }
    let (workspace_root, packages) = local_packages(request.project_root)?;
    let mut files: Vec<PathBuf> = [
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        "cordial.toml",
    ]
    .iter()
    .map(|file| workspace_root.join(file))
    .collect();
    for package in &packages {
        files.extend(tree_files(&package.root));
    }
    // The memo is written by the run, so it is not an input of it: it would change the key it
    // is kept for.
    if let Some(memo) = &request.digests {
        files.retain(|path| path != memo && path.with_extension("partial") != *memo);
    }
    // What the files hash to, the unchanged ones from the memo and the rest read at once on
    // every thread.
    let memo = DigestMemo::open(request.digests.clone());
    let hashed: Vec<Option<Hashed>> = files
        .into_par_iter()
        .map(|path| {
            let label = path
                .strip_prefix(&workspace_root)
                .unwrap_or(&path)
                .display()
                .to_string();
            let owner = owner_of(&path, &packages);
            // A file that cannot be read still changes the key, by the reason.
            match memo.digest(&path) {
                Ok((value, remembered)) => Some(Hashed {
                    label,
                    value,
                    remembered: Some(remembered),
                    owner,
                }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => Some(Hashed {
                    label,
                    value: format!("unreadable:{error}"),
                    remembered: None,
                    owner,
                }),
            }
        })
        .collect();
    let mut used = Vec::new();
    for found in hashed.into_iter().flatten() {
        let label = format!("file:{}", found.label);
        if let Some(owner) = found.owner {
            inputs.scopes.owners.insert(label.clone(), owner);
        }
        inputs.put(label, found.value);
        used.extend(found.remembered);
    }
    memo.save(used);
    inputs.scopes.visible = visible_packages(&packages);
    Ok(inputs)
}

/// Environment variable names, or prefixes, that change what Cargo and rustc
/// build. Anything else (`RUST_LOG`, `RUST_BACKTRACE`, the per-invocation
/// `CARGO_PKG_*` that Cargo sets for a test) cannot change the analysis.
const BUILD_VARIABLES: &[&str] = &[
    "RUSTFLAGS",
    "RUSTDOCFLAGS",
    "RUSTC",
    "RUSTUP_TOOLCHAIN",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_",
    "CARGO_TARGET_",
    "CARGO_PROFILE_",
    "CARGO_CFG_",
    "CARGO_HOME",
    "CARGO_NET_OFFLINE",
];

#[instrument(level = "debug")]
#[hotpath::measure]
pub(crate) fn shapes_the_build(name: &str) -> bool {
    BUILD_VARIABLES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Path, size and modification time of this binary: a rebuild changes what the
/// analysis does, so it must change the key.
#[instrument(level = "debug")]
#[hotpath::measure]
pub(crate) fn executable_fingerprint() -> String {
    std::env::current_exe()
        .and_then(|path| {
            let meta = std::fs::metadata(&path)?;
            let modified = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            Ok(format!("{}:{}:{modified}", path.display(), meta.len()))
        })
        .unwrap_or_else(|error| format!("unknown:{error}"))
}

#[instrument(level = "debug")]
#[hotpath::measure]
fn rustc_version(project_root: &Path) -> String {
    std::process::Command::new("rustc")
        .arg("-vV")
        .current_dir(project_root)
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_else(|error| format!("unknown:{error}"))
}

/// A package that is not fetched from a registry.
struct LocalPackage {
    /// Its name as its crate is named.
    name: String,
    root: PathBuf,
    /// The local packages it depends on, of any kind.
    depends_on: Vec<String>,
}

/// The workspace root and every package that is not fetched from a registry: workspace members and path
/// dependencies, wherever they live.
#[instrument(level = "debug", err(level = "warn"))]
#[hotpath::measure]
fn local_packages(project_root: &Path) -> CordialResult<(PathBuf, Vec<LocalPackage>)> {
    let output = std::process::Command::new("cargo")
        .args(["metadata", "--offline", "--format-version", "1"])
        .current_dir(project_root)
        .output()?;
    if !output.status.success() {
        return Err(crate::CordialError::not_found(project_root.to_path_buf()));
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let workspace_root = metadata["workspace_root"]
        .as_str()
        .map_or_else(|| project_root.to_path_buf(), PathBuf::from);
    let mut packages: Vec<LocalPackage> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| package["source"].is_null())
        .filter_map(|package| {
            let root = Path::new(package["manifest_path"].as_str()?).parent()?.to_path_buf();
            let depends_on = package["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|dependency| dependency["name"].as_str())
                .map(normalised)
                .collect();
            Some(LocalPackage {
                name: normalised(package["name"].as_str()?),
                root,
                depends_on,
            })
        })
        .collect();
    packages.sort_by(|a, b| a.root.cmp(&b.root));
    packages.dedup_by(|a, b| a.root == b.root);
    Ok((workspace_root, packages))
}

/// The package a Rust source file is of: the one whose root is nearest above it. Any other file belongs to none, so
/// that it is an input of every crate.
fn owner_of(path: &Path, packages: &[LocalPackage]) -> Option<String> {
    if path.extension().is_none_or(|extension| extension != "rs") {
        return None;
    }
    packages
        .iter()
        .filter(|package| path.starts_with(&package.root))
        .max_by_key(|package| package.root.components().count())
        .map(|package| package.name.clone())
}

/// For each package, itself and every local package it depends on, directly or not.
fn visible_packages(packages: &[LocalPackage]) -> BTreeMap<String, BTreeSet<String>> {
    let direct: BTreeMap<&str, &[String]> = packages
        .iter()
        .map(|package| (package.name.as_str(), package.depends_on.as_slice()))
        .collect();
    packages
        .iter()
        .map(|package| {
            let mut seen: BTreeSet<String> = BTreeSet::from([package.name.clone()]);
            let mut pending = vec![package.name.as_str()];
            while let Some(name) = pending.pop() {
                for dependency in direct.get(name).copied().unwrap_or_default() {
                    if direct.contains_key(dependency.as_str()) && seen.insert(dependency.clone()) {
                        pending.push(dependency);
                    }
                }
            }
            (package.name.clone(), seen)
        })
        .collect()
}

/// Every file under `root` except build output and version control.
#[instrument(level = "debug")]
#[hotpath::measure]
fn tree_files(root: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| {
            !(entry.file_type().is_dir()
                && (SKIPPED_DIRECTORIES
                    .iter()
                    .any(|name| entry.file_name() == *name)
                    || entry.path().join(BUILD_DIRECTORY_MARKER).exists()))
        })
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .collect()
}

#[instrument(level = "debug")]
#[hotpath::measure]
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
