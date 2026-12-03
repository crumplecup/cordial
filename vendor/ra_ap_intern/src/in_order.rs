//! A set written so that equal sets are written the same.

use std::hash::{BuildHasher, Hash};

use serde::{Serialize, Serializer, ser::Error as _};

/// Write `set` as its elements in the order of what each is written as, for `#[serde(serialize_with)]`.
///
/// A hash set gives its elements in an order that depends on how it was filled, and for elements that hash by where they are held (an interned name) on the process. What
/// is saved is compared by what it is written as, so that order must not be part of it. Read back as any sequence of the elements.
pub fn set_in_order<T, H, S>(set: &std::collections::HashSet<T, H>, serializer: S) -> Result<S::Ok, S::Error>
where
    T: Serialize + Eq + Hash,
    H: BuildHasher,
    S: Serializer,
{
    let mut elements = set
        .iter()
        .map(|element| rmp_serde::to_vec(element).map(|written| (written, element)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(S::Error::custom)?;
    elements.sort_by(|(one, _), (other, _)| one.cmp(other));
    serializer.collect_seq(elements.into_iter().map(|(_, element)| element))
}
