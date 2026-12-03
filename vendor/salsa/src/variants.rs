//! A result computed under a flip, kept by what it read and given back when everything it read has the value it had.
//!
//! A flip's results are neither the ordinary state's nor out of date: the next flip of the same values wants them again. Revisions cannot say so, since the values a flip writes
//! are written back after it, so they are told apart by value: with each kept memo is a number for what each of its dependencies held (see
//! [`crate::ingredient::Ingredient::fingerprint`]), and the memo is given back, when its query would otherwise run, if each holds that still. A match is exact or nothing: what has
//! no number, or reads something that has none, is run.

use crate::key::DatabaseKeyIndex;

/// What each dependency of a kept memo held.
pub(crate) type Read = Vec<(DatabaseKeyIndex, u64)>;

/// A number for a value, by what it is saved as.
#[cfg(feature = "persistence")]
pub(crate) fn of_serialized(serialize: impl FnOnce(&mut rmp_serde::Serializer<&mut Vec<u8>>) -> Result<(), rmp_serde::encode::Error>) -> Option<u64> {
    let mut bytes = Vec::new();
    serialize(&mut rmp_serde::Serializer::new(&mut bytes)).ok()?;
    Some(of_bytes(&bytes))
}

/// The number for a value that is held as the bytes it is saved as, which is not decoded to have it.
#[cfg(feature = "persistence")]
pub(crate) fn of_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = rustc_hash::FxHasher::default();
    bytes.hash(&mut hasher);
    hasher.finish()
}
