// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The RANKING hook: `cheapest` / `fastest` / `least_busy` / `usage`, each a small sync sort over
//! the live signals a `decide` view already carries (`Decoded::candidates`). A hook plugin on the
//! hook kind's memory ABI ([`door`]); the four strategy words are the hook words its Statement
//! claims. `weighted` is NOT a word of this plugin: it is the engine's non-removable inline SWRR
//! floor, and the door never ranks it (it claims only [`WORDS`]).
//!
//! All rankings are SYNC and never touch async or I/O. An absent key is demoted to the end, still
//! reachable; present keys compare by `partial_cmp`, so `-0.0` ties `+0.0` and an infinity is
//! ordered. Only when the signal is ABSENT on every candidate is the answer `Abstain` (no opinion,
//! default SWRR). Ties break by `idx`, so an order is the same on every call.
//!
//! A `NaN` key is a PRESENT key that has no order against a number: it sorts after every number
//! and before every absent key, `NaN`s among themselves by `idx`. That keeps the comparator a total
//! order (the standard sort may panic on one that is not). An all-`NaN` signal pool therefore
//! ranks in idx order. Invalid recipe prices, including `NaN`, are instead unknown costs.
//! No `NaN` reaches a ranking in practice (the validator refuses a rate that is not finite and
//! non-negative; a latency EWMA drops every sample
//! that is not finite and positive; a rate headroom is clamped into `[0, 1]`; concurrency is an
//! integer); this keeps a stray one harmless.

#![deny(unsafe_code)]
#![deny(missing_docs)]

// busbar:request-path
#[cfg_attr(
    not(test),
    deny(
        clippy::disallowed_macros,
        clippy::disallowed_methods,
        clippy::disallowed_types,
        clippy::redundant_clone,
        clippy::format_push_string,
        clippy::needless_collect,
        clippy::or_fun_call,
        clippy::needless_pass_by_value,
        clippy::allow_attributes,
        clippy::allow_attributes_without_reason
    )
)]
pub(crate) mod door;
mod settings;

use std::collections::BTreeMap;

use busbar_contract::abi::sdk::hook::{DecodedCandidate, Verdict};
use busbar_contract::signal::route_cost;

const POLICY_NAME_CHEAPEST: &str = "cheapest";
const POLICY_NAME_FASTEST: &str = "fastest";
const POLICY_NAME_LEAST_BUSY: &str = "least_busy";
const POLICY_NAME_USAGE: &str = "usage";

/// The sort key of an absent signal: after every number and every `NaN`.
const KEY_ABSENT: u64 = u64::MAX;
/// The sort key of a `NaN` signal: after every number, before every absent key.
const KEY_NAN: u64 = u64::MAX - 1;

/// The one key order both directions share, a total order in three tiers, folded into one `u64`
/// so the sort compares `(key, idx)` integer pairs: a number in `partial_cmp` order (reversed for
/// the descending rankings), then the index; then a `NaN` key, by index; then an absent key, by
/// index.
///
/// A number maps through the IEEE-754 total-order bit trick (a set sign bit flips every bit,
/// otherwise only the sign bit is set), after `-0.0` is folded onto `+0.0` so the two tie as
/// `partial_cmp` has them. Every non-`NaN` encoding, reversed or not, lies in
/// `[0x000F_FFFF_FFFF_FFFF, 0xFFF0_0000_0000_0000]`, below both sentinels.
#[inline]
fn f64_key(key: Option<f64>, descending: bool) -> u64 {
    match key {
        None => KEY_ABSENT,
        Some(k) if k.is_nan() => KEY_NAN,
        Some(k) => {
            let bits = if k == 0.0 { 0 } else { k.to_bits() };
            let ordered = if bits >> 63 == 1 {
                !bits
            } else {
                bits | 1 << 63
            };
            if descending {
                !ordered
            } else {
                ordered
            }
        }
    }
}

/// How many candidates are ordered in a stack buffer; a larger pool sorts in the heap buffer the
/// verdict then reuses.
const INLINE_RANK: usize = 16;

/// The candidate order of `keyed` (`(key, idx)`, `len` items), smallest key first, ties by idx.
/// One allocation either way: the verdict's own `Vec`.
fn ordered(keyed: impl Iterator<Item = (u64, usize)>, len: usize) -> Verdict {
    if len <= INLINE_RANK {
        let mut buf = [(0_u64, 0_usize); INLINE_RANK];
        let mut n = 0;
        for (slot, item) in buf.iter_mut().zip(keyed) {
            *slot = item;
            n += 1;
        }
        let buf = &mut buf[..n];
        buf.sort_unstable();
        Verdict::Prefer(buf.iter().map(|&(_, idx)| idx).collect())
    } else {
        let mut buf: Vec<(u64, usize)> = Vec::with_capacity(len);
        buf.extend(keyed);
        buf.sort_unstable();
        // Collected in place: the verdict reuses this allocation.
        Verdict::Prefer(buf.into_iter().map(|(_, idx)| idx).collect())
    }
}

/// Rank candidates by a key: smallest key first, or with `descending` the LARGEST signal first.
fn rank_by(
    candidates: &[DecodedCandidate<'_>],
    descending: bool,
    key: impl Fn(&DecodedCandidate<'_>) -> Option<f64>,
) -> Verdict {
    // Keep an all-absent pool allocation-free; only materialize keys when ranking. Each key is
    // evaluated once: the leading absent keys found by the scan are not recomputed.
    let mut keys = candidates.iter().map(|c| (c.idx, key(c)));
    let Some((leading, (first_idx, first))) =
        keys.by_ref().enumerate().find(|(_, (_, k))| k.is_some())
    else {
        return Verdict::Abstain;
    };
    let keyed = candidates[..leading]
        .iter()
        .map(|c| (KEY_ABSENT, c.idx))
        .chain(std::iter::once((f64_key(first, descending), first_idx)))
        .chain(keys.map(|(idx, k)| (f64_key(k, descending), idx)));
    ordered(keyed, candidates.len())
}

/// `least_busy`: the most `available_concurrency` first, ties by idx. The signal is always
/// present, so only an empty pool abstains.
fn rank_least_busy(candidates: &[DecodedCandidate<'_>]) -> Verdict {
    if candidates.is_empty() {
        return Verdict::Abstain;
    }
    // `usize` to `u64` is lossless on every supported target; `!` reverses the order.
    let keyed = candidates
        .iter()
        .map(|c| (!(c.available_concurrency as u64), c.idx));
    ordered(keyed, candidates.len())
}

/// Estimated routing cost from the plane's recipe. Unknown or malformed data never becomes
/// a zero price, including when an override selects zero units. This is a routing estimate only;
/// it never changes the card or billing.
fn estimated_cost(
    candidate: &DecodedCandidate<'_>,
    expected_units: &BTreeMap<String, f64>,
) -> Option<f64> {
    let mut total = 0.0;
    let mut saw_term = false;
    let mut known = true;
    let decoded = route_cost::visit(&candidate.signals, |term| {
        saw_term = true;
        let Some(rate) = term.price_per_unit else {
            known = false;
            return;
        };
        let units = expected_units
            .get(term.class)
            .copied()
            .unwrap_or(term.expected_units);
        let next = total + rate * units;
        if !units.is_finite() || units < 0.0 || !next.is_finite() {
            known = false;
        } else {
            total = next;
        }
    });
    match decoded {
        Ok(true) if saw_term && known => Some(total),
        _ => None,
    }
}

/// Rank with the opened hook's per-class expected-units overrides, by word (the door's `decide`
/// ranks by its live index through [`rank_index`]).
#[cfg(test)]
pub(crate) fn rank_with_expected_units(
    name: &str,
    candidates: &[DecodedCandidate<'_>],
    expected_units: &BTreeMap<String, f64>,
) -> Option<Verdict> {
    let index = WORDS.iter().position(|w| *w == name)?;
    Some(rank_index(index, candidates, expected_units))
}

/// Rank by the strategy [`WORDS`]`[index]` (the door's live index: no word comparison per call).
#[inline]
pub(crate) fn rank_index(
    index: usize,
    candidates: &[DecodedCandidate<'_>],
    expected_units: &BTreeMap<String, f64>,
) -> Verdict {
    match index {
        STRATEGY_CHEAPEST => rank_by(candidates, false, |candidate| {
            estimated_cost(candidate, expected_units)
        }),
        STRATEGY_FASTEST => rank_by(candidates, false, |c| c.latency_ms),
        STRATEGY_LEAST_BUSY => rank_least_busy(candidates),
        _ => rank_by(candidates, true, |c| c.rate_headroom),
    }
}

/// Rank `candidates` by the strategy `name`, one of [`WORDS`]; `None` for a word this plugin does
/// not claim (the door answers such a call `Abstain`, no opinion, the default SWRR).
///
/// * `cheapest`: lowest estimated total cost from the plane's declared recipe and card-priced
///   candidate signals. Missing, empty, unknown or malformed estimates are demoted.
///   The scalar `cost_per_mtok` field is never used as a substitute for the recipe.
///   This function uses each term's plane-declared expected units; the opened hook's
///   `expected_units` overrides apply only through the door's `decide`.
/// * `fastest`: lowest measured rolling-EWMA `latency_ms`; a member with no sample is demoted.
/// * `least_busy`: most `available_concurrency`; the signal is always present, so it Abstains only
///   on an empty pool.
/// * `usage`: most `rate_headroom` (the largest fraction of the governance rate budget still
///   available this window); a member with no headroom signal is demoted, and every member lacking
///   it Abstains (no rate limit in play).
#[cfg(test)]
#[must_use]
pub(crate) fn rank(name: &str, candidates: &[DecodedCandidate<'_>]) -> Option<Verdict> {
    rank_with_expected_units(name, candidates, &BTreeMap::new())
}

/// [`WORDS`] indices, in [`WORDS`] order.
pub(crate) const STRATEGY_CHEAPEST: usize = 0;
const STRATEGY_FASTEST: usize = 1;
const STRATEGY_LEAST_BUSY: usize = 2;
const _: () = assert!(
    WORDS.len() == 4
        && matches!(WORDS[STRATEGY_CHEAPEST].as_bytes(), b"cheapest")
        && matches!(WORDS[STRATEGY_FASTEST].as_bytes(), b"fastest")
        && matches!(WORDS[STRATEGY_LEAST_BUSY].as_bytes(), b"least_busy")
        && matches!(WORDS[3].as_bytes(), b"usage")
);

/// The strategy words this plugin claims (its Statement's hook words).
pub(crate) const WORDS: [&str; 4] = [
    POLICY_NAME_CHEAPEST,
    POLICY_NAME_FASTEST,
    POLICY_NAME_LEAST_BUSY,
    POLICY_NAME_USAGE,
];

/// The plugin's name: its Statement's, and the linked row's (`busbar-<kind>-<name>`, as every
/// plugin's).
pub const NAME: &str = "busbar-hook-ranking";

/// The alias a hook reference names this plugin by (`module: ranking`), and the prefix of its
/// settings refusals.
pub const ALIAS: &str = "ranking";

/// THE LINKED ENTRY: what a build that links the ranking hook registers on the hook axis — its
/// door, the same door a dropped-in build of it exports. Its hook words are [`WORDS`].
// busbar:request-path
#[cfg_attr(
    not(test),
    deny(
        clippy::disallowed_macros,
        clippy::disallowed_methods,
        clippy::disallowed_types,
        clippy::redundant_clone,
        clippy::format_push_string,
        clippy::needless_collect,
        clippy::or_fun_call,
        clippy::needless_pass_by_value,
        clippy::allow_attributes,
        clippy::allow_attributes_without_reason
    )
)]
pub mod linked {
    pub use crate::door::{door, MACRO_DOOR};
}

#[cfg(test)]
#[path = "tests/lib_tests.rs"]
mod tests;

/// The validated entry and generated registration descriptor.
pub use door::{door, MACRO_DOOR};

#[cfg(test)]
#[allow(unsafe_code)]
#[path = "tests/door_witness.rs"]
mod door_witness;

#[cfg(test)]
#[allow(unsafe_code)]
#[path = "tests/determinism.rs"]
mod determinism_tests;

#[cfg(test)]
#[allow(unsafe_code)]
#[path = "tests/statement.rs"]
mod statement_tests;
