//! An interned value saved as the value it is, and interned again when it is restored: what an item tree holds of its paths.

use intern::{Internable, Interned};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub fn serialize<T: Internable + Serialize, S: Serializer>(value: &Interned<T>, serializer: S) -> Result<S::Ok, S::Error> {
    (**value).serialize(serializer)
}

pub fn deserialize<'de, T: Internable + Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Interned<T>, D::Error> {
    T::deserialize(deserializer).map(Interned::new)
}

pub mod option {
    use super::{Deserialize, Deserializer, Internable, Interned, Serialize, Serializer};

    pub fn serialize<T: Internable + Serialize, S: Serializer>(value: &Option<Interned<T>>, serializer: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map(|value| &**value).serialize(serializer)
    }

    pub fn deserialize<'de, T: Internable + Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Interned<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(|value| value.map(Interned::new))
    }
}
