//! What proc macro calls expanded to, by everything the expander is given, in this process and in the runs before it.
//!
//! A proc macro is a pure function of what it is given, which is what a memo of it assumes. A flip of the cfg runs the
//! expansion of a call again, under the flipped cfg and again under the ordinary one, and nearly every call is given the
//! same input each time (a derive does not read the cfg), so the round trip to the proc macro server is made once for an
//! input and not once for each time the memo goes out of date. A run that starts from a saved state starts with what the
//! runs before it expanded: an expansion is taken from there only when the whole input is equal, and the input says which
//! dylib expanded it (its identity names the build of the dylib), the environment of the calling crate and the
//! directory the macro ran in, as well as the tokens and the spans. Equal means the whole input is equal, not a hash of it.

use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

use base_db::Env;
use rustc_hash::{FxHashMap, FxHasher};
use span::Span;

use crate::{ExpandError, ExpandResult};

/// What an expansion depends on besides the tokens it is given.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ExpansionContext {
    identity: String,
    env: Env,
    cwd: String,
}

fn hash_context(identity: &str, env: &Env, cwd: &str) -> u64 {
    let mut hasher = FxHasher::default();
    identity.hash(&mut hasher);
    cwd.hash(&mut hasher);
    // The environment has no order: each entry is hashed on its own and the hashes are added.
    let mut entries = 0u64;
    for (name, value) in env.iter() {
        let mut entry = FxHasher::default();
        name.hash(&mut entry);
        value.hash(&mut entry);
        entries = entries.wrapping_add(entry.finish());
    }
    entries.hash(&mut hasher);
    hasher.finish()
}

fn hash_input(
    context: u64,
    arg: &tt::TopSubtree,
    attr: Option<&tt::TopSubtree>,
    sites: &[Span; 3],
) -> u64 {
    let mut hasher = FxHasher::default();
    context.hash(&mut hasher);
    arg.hash(&mut hasher);
    attr.hash(&mut hasher);
    sites.hash(&mut hasher);
    hasher.finish()
}

/// What a proc macro call is expanded from: everything the expander is given.
pub struct ProcMacroInput<'a> {
    pub identity: &'a str,
    pub env: &'a Env,
    pub cwd: &'a str,
    pub arg: &'a tt::TopSubtree,
    pub attr: Option<&'a tt::TopSubtree>,
    pub sites: [Span; 3],
}

impl ProcMacroInput<'_> {
    fn context_hash(&self) -> u64 {
        hash_context(self.identity, self.env, self.cwd)
    }

    fn hash_of(&self) -> u64 {
        hash_input(self.context_hash(), self.arg, self.attr, &self.sites)
    }
}

/// An input that was expanded, and what it expanded to.
struct ExpandedProcMacro {
    context: Arc<ExpansionContext>,
    arg: tt::TopSubtree,
    attr: Option<tt::TopSubtree>,
    sites: [Span; 3],
    expansion: ExpandResult<tt::TopSubtree>,
    /// Whether this run asked for it or made it: what a save keeps.
    used: AtomicBool,
}

#[derive(Default)]
struct Held {
    by_hash: FxHashMap<u64, Vec<Arc<ExpandedProcMacro>>>,
    /// The contexts there are, once each: a context is the same for every call of a macro from a crate.
    contexts: FxHashMap<u64, Vec<Arc<ExpansionContext>>>,
}

impl Held {
    fn context(&mut self, hash: u64, context: ExpansionContext) -> Arc<ExpansionContext> {
        let known = self.contexts.entry(hash).or_default();
        if let Some(found) = known.iter().find(|known| ***known == context) {
            return Arc::clone(found);
        }
        let made = Arc::new(context);
        known.push(Arc::clone(&made));
        made
    }
}

/// What the proc macro calls of this database expanded to, by their input.
#[derive(Default)]
pub struct ProcMacroExpansions {
    held: Mutex<Held>,
}

impl ProcMacroExpansions {
    pub fn find(&self, input: &ProcMacroInput<'_>) -> Option<ExpandResult<tt::TopSubtree>> {
        let started = std::time::Instant::now();
        let hash = input.hash_of();
        let hashed = started.elapsed();
        let found = self.held.lock().ok().and_then(|held| {
            held.by_hash
                .get(&hash)?
                .iter()
                .find(|known| {
                    known.context.identity == input.identity
                        && known.context.cwd == input.cwd
                        && known.context.env == *input.env
                        && known.arg == *input.arg
                        && known.attr.as_ref() == input.attr
                        && known.sites == input.sites
                })
                .map(|known| {
                    known.used.store(true, Ordering::Relaxed);
                    known.expansion.clone()
                })
        });
        if found.is_none() && tracing::enabled!(target: "cordial::proc_macro::miss", tracing::Level::DEBUG) {
            self.say_why_it_missed(input);
        }
        tracing::debug!(
            target: "cordial::proc_macro",
            hit = found.is_some(),
            hash_micros = u64::try_from(hashed.as_micros()).unwrap_or(u64::MAX),
            lookup_micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            "a proc macro call is looked up"
        );
        found
    }

    /// Why no expansion was found for `input`: which part of it no entry of the same macro and crate has. Looks at every
    /// entry, so it is asked only when it is turned on.
    fn say_why_it_missed(&self, input: &ProcMacroInput<'_>) {
        let Ok(held) = self.held.lock() else {
            return;
        };
        let (mut same_tokens, mut same_sites, mut same_context, mut same_both) = (false, false, false, false);
        for known in held.by_hash.values().flatten() {
            let context = known.context.identity == input.identity
                && known.context.cwd == input.cwd
                && known.context.env == *input.env;
            let tokens = known.arg == *input.arg && known.attr.as_ref() == input.attr;
            let sites = known.sites == input.sites;
            same_context |= context;
            same_tokens |= context && tokens;
            same_sites |= context && sites;
            same_both |= context && tokens && sites;
        }
        tracing::debug!(
            target: "cordial::proc_macro::miss",
            same_context,
            same_tokens_other_spans = same_tokens && !same_both,
            same_spans_other_tokens = same_sites && !same_both,
            other_in_both = !same_tokens && !same_sites,
            site_ctx = ?input.sites.map(|site| site.ctx),
            range = ?input.sites[0].range,
            "a proc macro call found nothing, and why"
        );
    }

    pub fn remember(&self, input: &ProcMacroInput<'_>, expansion: &ExpandResult<tt::TopSubtree>) {
        if let Ok(mut held) = self.held.lock() {
            let context_hash = input.context_hash();
            let context = held.context(
                context_hash,
                ExpansionContext {
                    identity: input.identity.to_owned(),
                    env: input.env.clone(),
                    cwd: input.cwd.to_owned(),
                },
            );
            held.by_hash.entry(hash_input(context_hash, input.arg, input.attr, &input.sites)).or_default().push(
                Arc::new(ExpandedProcMacro {
                    context,
                    arg: input.arg.clone(),
                    attr: input.attr.cloned(),
                    sites: input.sites,
                    expansion: expansion.clone(),
                    used: AtomicBool::new(true),
                }),
            );
        }
    }
}

/// What a saved state holds of the expansions: the contexts once, and each expansion with the number of its context.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct SavedExpansions {
    contexts: Vec<ExpansionContext>,
    entries: Vec<SavedExpansion>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedExpansion {
    context: u32,
    arg: tt::TopSubtree,
    attr: Option<tt::TopSubtree>,
    sites: [Span; 3],
    value: tt::TopSubtree,
    err: Option<ExpandError>,
}

impl SavedExpansions {
    /// How many expansions there are.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The expansions this run asked for or made, to be kept by the next run: one it did not ask for is of an input that no call
/// has, and is not kept.
pub fn export_proc_macro_expansions(db: &dyn salsa::Database) -> SavedExpansions {
    let expansions = salsa::plumbing::extension::<ProcMacroExpansions, _>(db);
    let Ok(held) = expansions.held.lock() else {
        return SavedExpansions::default();
    };
    let mut saved = SavedExpansions::default();
    let mut numbers: FxHashMap<*const ExpansionContext, u32> = FxHashMap::default();
    for entry in held.by_hash.values().flatten().filter(|entry| entry.used.load(Ordering::Relaxed)) {
        let number = *numbers.entry(Arc::as_ptr(&entry.context)).or_insert_with(|| {
            saved.contexts.push((*entry.context).clone());
            u32::try_from(saved.contexts.len() - 1).unwrap_or(u32::MAX)
        });
        saved.entries.push(SavedExpansion {
            context: number,
            arg: entry.arg.clone(),
            attr: entry.attr.clone(),
            sites: entry.sites,
            value: entry.expansion.value.clone(),
            err: entry.expansion.err.clone(),
        });
    }
    saved
}

/// Give this database what the runs before it expanded. What is taken from it is asked for like anything else: an entry
/// nothing asks for is not kept by the next save.
pub fn import_proc_macro_expansions(db: &dyn salsa::Database, saved: SavedExpansions) {
    let expansions = salsa::plumbing::extension::<ProcMacroExpansions, _>(db);
    let Ok(mut held) = expansions.held.lock() else {
        return;
    };
    let contexts: Vec<Arc<ExpansionContext>> = saved
        .contexts
        .into_iter()
        .map(|context| {
            let hash = hash_context(&context.identity, &context.env, &context.cwd);
            held.context(hash, context)
        })
        .collect();
    for entry in saved.entries {
        let Some(context) = contexts.get(entry.context as usize) else {
            continue;
        };
        let context_hash = hash_context(&context.identity, &context.env, &context.cwd);
        let hash = hash_input(context_hash, &entry.arg, entry.attr.as_ref(), &entry.sites);
        held.by_hash.entry(hash).or_default().push(Arc::new(ExpandedProcMacro {
            context: Arc::clone(context),
            arg: entry.arg,
            attr: entry.attr,
            sites: entry.sites,
            expansion: ExpandResult { value: entry.value, err: entry.err },
            used: AtomicBool::new(false),
        }));
    }
}
