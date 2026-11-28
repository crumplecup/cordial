//! Registered contract index and named-call recognition.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use tracing::instrument;

use super::super::facts::{ContractCall, ContractClause};
use super::dump::ContractRecordDump;
use super::fragments::{fragment_fn_body_text, fragment_fn_name};
use super::tokens::{canonicalize_type_text, normalize_text};

/// Registered contract records indexed by `(verifier, kind)` for lookup --
/// each entry keeps both `evidence` (the contract type's name, for Kani's
/// type-prefix suffix match) and `fragment` (the predicate's own source
/// text, for Creusot/Verus's callable-name extraction).
///
/// What a bucket is asked is worked out from its fragments once, when it is first asked, and not for each clause that
/// asks: a clause is matched against the names its bucket's fragments define, and a fragment's tokens are not parsed
/// again for the next clause.
pub(in crate::etiquettes::antipatterns::contract_bounds) struct ContractIndex {
    records: HashMap<(String, String), LazyBucket>,
}

/// The records of one `(verifier, kind)`, and what is made of them when they are first looked at.
struct LazyBucket {
    /// `(evidence, fragment)` of each record, as registered.
    raw: Vec<(String, String)>,
    made: OnceLock<Bucket>,
}

/// What a clause is matched against.
struct Bucket {
    /// The normalized evidence of each record.
    evidence: Vec<String>,
    /// The names of the `fn`s the fragments define.
    names: HashSet<String>,
    /// The normalized body of the first fragment that defines each name and has one.
    bodies: HashMap<String, String>,
}

impl LazyBucket {
    #[instrument(level = "trace", skip(self))]
    fn bucket(&self) -> &Bucket {
        self.made.get_or_init(|| {
            let mut names = HashSet::new();
            let mut bodies = HashMap::new();
            for (_, fragment) in &self.raw {
                let Some(name) = fragment_fn_name(fragment) else {
                    continue;
                };
                if !bodies.contains_key(&name)
                    && let Some(body) = fragment_fn_body_text(fragment)
                {
                    bodies.insert(name.clone(), body);
                }
                names.insert(name);
            }
            Bucket {
                evidence: self.raw.iter().map(|(evidence, _)| normalize_text(evidence)).collect(),
                names,
                bodies,
            }
        })
    }
}

impl ContractIndex {
    #[instrument(level = "debug", skip(records))]
    #[hotpath::measure]
    pub(in crate::etiquettes::antipatterns::contract_bounds) fn build(
        records: &[ContractRecordDump],
    ) -> Self {
        let mut by_key: HashMap<(String, String), LazyBucket> = HashMap::new();
        for record in records {
            by_key
                .entry((record.verifier().clone(), record.kind().clone()))
                .or_insert_with(|| LazyBucket { raw: Vec::new(), made: OnceLock::new() })
                .raw
                .push((record.evidence().clone(), record.fragment().clone()));
        }
        Self { records: by_key }
    }

    /// Match source-derived shapes; source syntax is never reconstructed here.
    #[instrument(level = "debug", skip(self, clause))]
    #[hotpath::measure]
    pub(in crate::etiquettes::antipatterns::contract_bounds) fn matches_clause(
        &self,
        clause: &ContractClause,
    ) -> bool {
        let verifier = clause.verifier();
        let kind = clause.kind();
        let Some(known) = self.records.get(&(verifier.clone(), kind.clone())) else {
            return false;
        };
        let bucket = known.bucket();
        let named = match clause.call() {
            ContractCall::None => false,
            ContractCall::Bare(name) => bucket.names.contains(name),
            ContractCall::Typed { predicate, prefix } => {
                predicate == kind && bucket.evidence.iter().any(|evidence| evidence.ends_with(prefix))
            }
        };
        named
            || clause.sibling_names().iter().any(|name| {
                bucket
                    .bodies
                    .get(name)
                    .is_some_and(|body| canonicalize_type_text(body) == *clause.canonical_body())
            })
    }
}
