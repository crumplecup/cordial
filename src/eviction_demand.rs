//! What a run has needed again of what it let go of, so that it lets go of what it needs least.
//!
//! Under pressure a run gives back what it can compute again. Which kinds of value it gives back first is a question of what it will
//! ask for again, and a run knows: it let go of a kind before, and it counts the executions of the query since. A kind that was
//! rebuilt as many times as it was let go of is needed again every time, and a kind never rebuilt is not. A kind the run has not yet
//! let go of is taken to be needed until it is seen not to be.

use std::collections::BTreeMap;

/// What a run has seen of one kind of value it let go of.
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    /// How many values it let go of, over all the times.
    dropped: u64,
    /// How many executions of the query followed the earlier times it let go of values, before the last.
    rebuilt: u64,
    /// How many executions of the query the run had made when it last let go of values.
    executed_at_drop: u64,
}

/// What a run has needed again of each kind of value it let go of.
#[derive(Debug, Default)]
pub struct EvictionDemand {
    kinds: BTreeMap<&'static str, Seen>,
}

impl EvictionDemand {
    /// A ledger with nothing in it, for a static.
    #[must_use]
    pub const fn new() -> Self {
        Self { kinds: BTreeMap::new() }
    }

    /// Say that `values` of `kind` were let go of when the run had made `executed_now` executions of its query.
    pub fn let_go(&mut self, kind: &'static str, values: u64, executed_now: u64) {
        let seen = self.kinds.entry(kind).or_default();
        if seen.dropped > 0 {
            seen.rebuilt += executed_now.saturating_sub(seen.executed_at_drop);
        }
        seen.dropped += values;
        seen.executed_at_drop = executed_now;
    }

    /// The share of what was let go of of `kind` that was needed again, in per cent and no more than all of it: the executions since,
    /// which count what ran for the first time as well as what was rebuilt, are the most that was. `None` if none was let go of.
    #[must_use]
    pub fn needed_again(&self, kind: &str, executed_now: u64) -> Option<u64> {
        let seen = self.kinds.get(kind).filter(|seen| seen.dropped > 0)?;
        let rebuilt = seen.rebuilt + executed_now.saturating_sub(seen.executed_at_drop);
        Some((rebuilt.saturating_mul(100) / seen.dropped).min(100))
    }

    /// `kinds` in the order to let go of them: the least needed again first, a kind not yet let go of as if it were all needed, and
    /// kinds that tie in the order they are listed.
    #[must_use]
    pub fn order<'a>(&self, kinds: &[&'a str], executed: impl Fn(&str) -> u64) -> Vec<&'a str> {
        let mut ordered: Vec<&'a str> = kinds.to_vec();
        ordered.sort_by_key(|kind| self.needed_again(kind, executed(kind)).unwrap_or(100));
        ordered
    }
}

/// Let go of the kinds in `order`, one at a time with `drop_one` (which says how many values it let go of), until `pressed` says the
/// run is no longer short of memory. Returns how many values were let go of.
pub fn let_go_in_order(
    order: &[&str],
    mut drop_one: impl FnMut(&str) -> u64,
    mut pressed: impl FnMut() -> bool,
) -> u64 {
    let mut dropped = 0;
    for kind in order {
        dropped += drop_one(kind);
        if !pressed() {
            break;
        }
    }
    dropped
}
