//! A module's data, decoded when it is first read.
//!
//! A saved state holds the data of every module of every crate the database knew, the sysroot's and the dependencies'
//! among them, and a run reads the data of a few: the crates whose maps are made again, and the modules a query asks
//! for. Decoding the rest is time spent on nothing, and encoding it again when the state is saved is the same. So a
//! restored module keeps the bytes it was saved as, decodes them if something reads it, and saves those bytes again
//! if nothing did (the data is behind an `Arc` and never changes, so the bytes are what it would encode as).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser};
use triomphe::Arc;

use super::{ModuleData, ModuleOrigin};
use crate::visibility::Visibility;

/// How many modules' data was decoded from what a state saved, in this process.
static DECODED: AtomicU64 = AtomicU64::new(0);

/// How many modules' data was decoded from what a state saved, in this process: what a restored run did not need is not
/// in it.
pub fn module_data_decoded() -> u64 {
    DECODED.load(Ordering::Relaxed)
}

/// The data of a module, held or still as it was saved.
#[derive(Clone)]
pub struct LazyModuleData(std::sync::Arc<Held>);

enum Held {
    /// Made in this process.
    Made(Arc<ModuleData>),
    /// Restored from a state, and decoded when first read.
    Saved(Saved),
}

struct Saved {
    origin: ModuleOrigin,
    visibility: Visibility,
    bytes: Box<[u8]>,
    decoded: OnceLock<Arc<ModuleData>>,
}

impl Saved {
    #[tracing::instrument(level = "trace", skip(self))]
    fn decode(&self) -> Arc<ModuleData> {
        DECODED.fetch_add(1, Ordering::Relaxed);
        match rmp_serde::from_slice::<ModuleData>(&self.bytes) {
            Ok(data) => Arc::new(data),
            Err(error) => {
                // A state this process wrote itself, so this is not expected: said, and the module is read as one with
                // nothing in it, which is what a reader of a module that failed to restore can do.
                tracing::error!(
                    target: "cordial::def_map",
                    ?error,
                    origin = ?self.origin,
                    "the saved data of a module could not be decoded; it is read as empty"
                );
                Arc::new(ModuleData::new(self.origin, self.visibility, None))
            }
        }
    }
}

impl LazyModuleData {
    /// The data of a module made in this process.
    pub fn new(data: Arc<ModuleData>) -> Self {
        Self(std::sync::Arc::new(Held::Made(data)))
    }

    /// The data, decoded now if it was restored and has not been read.
    pub fn arc(&self) -> &Arc<ModuleData> {
        match &*self.0 {
            Held::Made(data) => data,
            Held::Saved(saved) => saved.decoded.get_or_init(|| saved.decode()),
        }
    }

    /// Whether reading the data would decode it.
    pub fn is_undecoded(&self) -> bool {
        matches!(&*self.0, Held::Saved(saved) if saved.decoded.get().is_none())
    }
}

impl std::ops::Deref for LazyModuleData {
    type Target = ModuleData;

    fn deref(&self) -> &ModuleData {
        self.arc()
    }
}

impl PartialEq for LazyModuleData {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0) || self.arc() == other.arc()
    }
}

impl Eq for LazyModuleData {}

impl std::fmt::Debug for LazyModuleData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &*self.0 {
            Held::Saved(saved) if saved.decoded.get().is_none() => {
                formatter.debug_struct("LazyModuleData").field("origin", &saved.origin).field("decoded", &false).finish()
            }
            _ => formatter.debug_tuple("LazyModuleData").field(&**self.arc()).finish(),
        }
    }
}

/// Bytes written as bytes and not as a sequence of numbers.
struct Bytes<'a>(&'a [u8]);

impl Serialize for Bytes<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

struct OwnedBytes(Vec<u8>);

impl<'de> Deserialize<'de> for OwnedBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BytesVisitor;
        impl<'de> Visitor<'de> for BytesVisitor {
            type Value = OwnedBytes;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("the bytes of a module's data")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<OwnedBytes, E> {
                Ok(OwnedBytes(bytes.to_vec()))
            }

            fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<OwnedBytes, E> {
                Ok(OwnedBytes(bytes))
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<OwnedBytes, A::Error> {
                let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(byte) = seq.next_element::<u8>()? {
                    bytes.push(byte);
                }
                Ok(OwnedBytes(bytes))
            }
        }
        deserializer.deserialize_byte_buf(BytesVisitor)
    }
}

impl Serialize for LazyModuleData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &*self.0 {
            // What was saved is what the data encodes as: no need to decode it to encode it again.
            Held::Saved(saved) => (saved.origin, &saved.visibility, Bytes(&saved.bytes)).serialize(serializer),
            Held::Made(data) => {
                let bytes = rmp_serde::to_vec(&**data).map_err(ser::Error::custom)?;
                (data.origin, &data.visibility, Bytes(&bytes)).serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for LazyModuleData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (origin, visibility, bytes) = <(ModuleOrigin, Visibility, OwnedBytes)>::deserialize(deserializer)?;
        Ok(Self(std::sync::Arc::new(Held::Saved(Saved {
            origin,
            visibility,
            bytes: bytes.0.into_boxed_slice(),
            decoded: OnceLock::new(),
        }))))
    }
}
