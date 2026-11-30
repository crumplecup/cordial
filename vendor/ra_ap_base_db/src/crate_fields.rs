//! A crate's data, asked one field at a time.
//!
//! The data of a crate is one input: its edition, its root file, its dependencies and its origin are written together, and what
//! read any of them depends on all of them. A dependency added to a manifest rewrites the data of the crates of the package, and
//! everything that asked a crate for its edition (every query of every file of it) ran again to the answer it had.
//!
//! What asks through these depends on the field it asked for: the query runs again when the data is written, and when it answers
//! what it did, what asked it stops there. They are persisted, so that the saved state of what asked holds an edge to the answer and
//! not to the data it was made of.

use vfs::FileId;

use span::Edition;

use crate::{Crate, CrateDisplayName, CrateOrigin, LangCrateOrigin};

#[salsa::tracked(persist, returns(copy))]
fn crate_edition(db: &dyn salsa::Database, krate: Crate) -> Edition {
    krate.data(db).edition
}

#[salsa::tracked(persist, returns(ref))]
fn crate_origin(db: &dyn salsa::Database, krate: Crate) -> CrateOrigin {
    krate.data(db).origin.clone()
}

#[salsa::tracked(persist, returns(copy))]
fn crate_root_file(db: &dyn salsa::Database, krate: Crate) -> FileId {
    krate.data(db).root_file_id
}

#[salsa::tracked(persist, returns(copy))]
fn crate_is_proc_macro(db: &dyn salsa::Database, krate: Crate) -> bool {
    krate.data(db).is_proc_macro
}

#[salsa::tracked(persist, returns(ref))]
fn crate_extra_attrs(db: &dyn salsa::Database, krate: Crate) -> Box<[String]> {
    krate.data(db).crate_attrs.iter().map(|attr| attr.to_string()).collect()
}

#[salsa::tracked(persist, returns(ref))]
fn crate_display_name(db: &dyn salsa::Database, krate: Crate) -> Option<CrateDisplayName> {
    krate.extra_data(db).display_name.clone()
}

#[salsa::tracked(persist, returns(ref))]
fn crate_version(db: &dyn salsa::Database, krate: Crate) -> Option<String> {
    krate.extra_data(db).version.clone()
}

/// A crate and the lang crate (`core`, `std`, `alloc`...) it is asked for, as one value that does not expire: what a saved state holds of the
/// query that finds it.
#[salsa::interned(unsafe(no_lifetime), revisions = usize::MAX, persist)]
pub struct LangCrateKey {
    pub krate: Crate,
    #[returns(copy)]
    pub origin: LangCrateOrigin,
}

/// The crate itself when it is the lang crate asked for, or the one of its dependencies that is.
#[salsa::tracked(persist, returns(copy))]
fn crate_lang_dependency(db: &dyn salsa::Database, key: LangCrateKey) -> Option<Crate> {
    let (krate, origin) = (*key.krate(db), key.origin(db));
    if *krate.origin(db) == CrateOrigin::Lang(origin) {
        return Some(krate);
    }
    krate
        .data(db)
        .dependencies
        .iter()
        .map(|dep| dep.crate_id)
        .find(|&dep| *dep.origin(db) == CrateOrigin::Lang(origin))
}

impl Crate {
    /// The lang crate of this origin that this crate is or depends on. What asks depends on the answer, and not on every dependency the crate
    /// has: a dependency added to the manifest is not the standard library.
    pub fn lang_crate(self, db: &dyn salsa::Database, origin: LangCrateOrigin) -> Option<Crate> {
        crate_lang_dependency(db, LangCrateKey::new(db, self, origin))
    }

    /// The edition of this crate, which what asks depends on and not on the rest of the crate's data.
    pub fn edition(self, db: &dyn salsa::Database) -> Edition {
        crate_edition(db, self)
    }

    /// Where this crate comes from.
    pub fn origin<'db>(self, db: &'db dyn salsa::Database) -> &'db CrateOrigin {
        crate_origin(db, self)
    }

    /// The file this crate is rooted at.
    pub fn root_file(self, db: &dyn salsa::Database) -> FileId {
        crate_root_file(db, self)
    }

    /// Whether this crate is a procedural macro.
    pub fn is_proc_macro(self, db: &dyn salsa::Database) -> bool {
        crate_is_proc_macro(db, self)
    }

    /// The attributes that are added to the crate from outside, as text.
    pub fn extra_attrs<'db>(self, db: &'db dyn salsa::Database) -> &'db [String] {
        crate_extra_attrs(db, self)
    }

    /// The name this crate is displayed by, if it has one.
    pub fn display_name<'db>(self, db: &'db dyn salsa::Database) -> &'db Option<CrateDisplayName> {
        crate_display_name(db, self)
    }

    /// The version of this crate, if it has one.
    pub fn version<'db>(self, db: &'db dyn salsa::Database) -> &'db Option<String> {
        crate_version(db, self)
    }
}
