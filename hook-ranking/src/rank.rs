// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking: `cheapest` / `fastest` / `least_busy` / `usage`, each a small sync sort over the candidates a
//! POINT_ROUTE view carries (IF §8.4). The strategy word is the view's `FACT_TEXT(S_ROUTING_POLICY)`; the four
//! words are the hook words the plugin declares (`D_WORD`). `weighted` is NOT a word of this plugin: it is the
//! engine's non-removable inline SWRR floor, and this plugin never ranks it.
//!
//! All rankings are SYNC and never touch async or I/O. An absent key (its `C_HAS_*` bit clear) is demoted to
//! the end, still reachable; present keys compare by `partial_cmp`, so `-0.0` ties `+0.0` and an infinity is
//! ordered. Only when the signal is ABSENT on every candidate is the answer `Abstain` (no opinion, default
//! SWRR). Ties break by `idx`, so an order is the same on every call.
//!
//! A `NaN` key is a PRESENT key that has no order against a number: it sorts after every number and before
//! every absent key, `NaN`s among themselves by `idx`. That keeps the comparator a total order (the standard
//! sort may panic on one that is not). An all-`NaN` signal pool therefore ranks in idx order. Invalid recipe
//! prices, including `NaN`, are instead unknown costs. No `NaN` reaches a ranking in practice (a latency EWMA
//! drops every sample that is not finite and positive; a rate headroom is clamped into `[0, 1]`; concurrency
//! is an integer); this keeps a stray one harmless.

use std::collections::BTreeMap;

use busbar_plugin_abi::hook::{
    tag, CandidateRec, CostTermRec, Verdict as VerdictRec, COST_UNPRICED, C_HAS_LATENCY,
    C_HAS_RATE_HEADROOM, S_ROUTING_POLICY, VERB_ABSTAIN, VERB_PREFER,
};
use busbar_plugin_abi::records::{tag as generic, FactTextRec, Full, RecErr, Records, Writer};

/// The strategy words this plugin claims (its `D_WORD` items), in the order the indices below name.
pub(crate) const WORDS: [&str; 4] = ["cheapest", "fastest", "least_busy", "usage"];

/// [`WORDS`] indices.
pub(crate) const STRATEGY_CHEAPEST: usize = 0;
const STRATEGY_FASTEST: usize = 1;
const STRATEGY_LEAST_BUSY: usize = 2;
const _: () = assert!(
    matches!(WORDS[STRATEGY_CHEAPEST].as_bytes(), b"cheapest")
        && matches!(WORDS[STRATEGY_FASTEST].as_bytes(), b"fastest")
        && matches!(WORDS[STRATEGY_LEAST_BUSY].as_bytes(), b"least_busy")
        && matches!(WORDS[3].as_bytes(), b"usage")
);

/// One term of a candidate's cost recipe, as core built it (`CostTermRec` and its class text).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Term<'a> {
    pub(crate) class: &'a str,
    /// `None` when the rate card has no price (`COST_UNPRICED`): an unknown cost, never a free one. A price
    /// that is not finite and non-negative is unknown too (checked where the estimate is made).
    pub(crate) price_per_unit: Option<f64>,
    pub(crate) expected_units: f64,
}

/// One routing candidate, decoded from its `CANDIDATE` record: only what a ranking reads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate<'a> {
    pub(crate) idx: usize,
    /// Measured rolling-EWMA latency; `None` = no sample (`C_HAS_LATENCY` clear).
    pub(crate) latency_ms: Option<f64>,
    /// Fraction of the governance rate budget still available, `[0, 1]`; `None` = no rate limit in play.
    pub(crate) rate_headroom: Option<f64>,
    pub(crate) available_concurrency: usize,
    pub(crate) terms: Vec<Term<'a>>,
}

/// The answer: no opinion (the default SWRR), or an order of candidate indices, best first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Verdict {
    Abstain,
    Prefer(Vec<usize>),
}

/// The sort key of an absent signal: after every number and every `NaN`.
const KEY_ABSENT: u64 = u64::MAX;
/// The sort key of a `NaN` signal: after every number, before every absent key.
const KEY_NAN: u64 = u64::MAX - 1;

/// The one key order both directions share, a total order in three tiers, folded into one `u64` so the sort
/// compares `(key, idx)` integer pairs: a number in `partial_cmp` order (reversed for the descending
/// rankings), then the index; then a `NaN` key, by index; then an absent key, by index.
///
/// A number maps through the IEEE-754 total-order bit trick (a set sign bit flips every bit, otherwise only
/// the sign bit is set), after `-0.0` is folded onto `+0.0` so the two tie as `partial_cmp` has them. Every
/// non-`NaN` encoding, reversed or not, lies in `[0x000F_FFFF_FFFF_FFFF, 0xFFF0_0000_0000_0000]`, below both
/// sentinels.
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

/// How many candidates are ordered in a stack buffer; a larger pool sorts in the heap buffer the verdict then
/// reuses.
const INLINE_RANK: usize = 16;

/// The candidate order of `keyed` (`(key, idx)`, `len` items), smallest key first, ties by idx. One
/// allocation either way: the verdict's own `Vec`.
fn ordered(keyed: impl Iterator<Item = (u64, usize)>, len: usize) -> Verdict {
    if len <= INLINE_RANK {
        let mut buf = [(0_u64, 0_usize); INLINE_RANK];
        let mut n = 0;
        for (slot, item) in buf.iter_mut().zip(keyed) {
            *slot = item;
            n += 1;
        }
        let buf = &mut buf[..n];
        buf.sort();
        Verdict::Prefer(buf.iter().map(|&(_, idx)| idx).collect())
    } else {
        let mut buf: Vec<(u64, usize)> = Vec::with_capacity(len);
        buf.extend(keyed);
        buf.sort();
        // Collected in place: the verdict reuses this allocation.
        Verdict::Prefer(buf.into_iter().map(|(_, idx)| idx).collect())
    }
}

/// Rank candidates by a key: smallest key first, or with `descending` the LARGEST signal first.
fn rank_by(
    candidates: &[Candidate<'_>],
    descending: bool,
    key: impl Fn(&Candidate<'_>) -> Option<f64>,
) -> Verdict {
    // Keep an all-absent pool allocation-free; only materialize keys when ranking. Each key is evaluated
    // once: the leading absent keys found by the scan are not recomputed.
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

/// `least_busy`: the most `available_concurrency` first, ties by idx. The signal is always present, so only
/// an empty pool abstains.
fn rank_least_busy(candidates: &[Candidate<'_>]) -> Verdict {
    if candidates.is_empty() {
        return Verdict::Abstain;
    }
    // `usize` to `u64` is lossless on every supported target; `!` reverses the order.
    let keyed = candidates
        .iter()
        .map(|c| (!(c.available_concurrency as u64), c.idx));
    ordered(keyed, candidates.len())
}

/// Estimated routing cost from the plane's recipe. Unknown or malformed data never becomes a zero price,
/// including when an override selects zero units. This is a routing estimate only; it never changes the card
/// or billing.
fn estimated_cost(
    candidate: &Candidate<'_>,
    expected_units: &BTreeMap<String, f64>,
) -> Option<f64> {
    if candidate.terms.is_empty() {
        return None;
    }
    let mut total = 0.0;
    for term in &candidate.terms {
        let rate = term.price_per_unit.filter(|p| p.is_finite() && *p >= 0.0)?;
        let units = expected_units
            .get(term.class)
            .copied()
            .unwrap_or(term.expected_units);
        let next = total + rate * units;
        if !units.is_finite() || units < 0.0 || !next.is_finite() {
            return None;
        }
        total = next;
    }
    Some(total)
}

/// Rank by the strategy [`WORDS`]`[index]`.
#[inline]
pub(crate) fn rank_index(
    index: usize,
    candidates: &[Candidate<'_>],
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

/// Rank `candidates` by the strategy `name`, one of [`WORDS`]; `None` for a word this plugin does not claim
/// (the answer is then `Abstain`, no opinion, the default SWRR).
///
/// * `cheapest`: lowest estimated total cost from the plane's declared recipe and card-priced candidate
///   terms (the live `expected_units` overrides replace a term's plane-declared units by class). Missing,
///   empty, unknown or malformed estimates are demoted. The scalar `cost_per_mtok` field is never used as a
///   substitute for the recipe.
/// * `fastest`: lowest measured rolling-EWMA `latency_ms`; a member with no sample is demoted.
/// * `least_busy`: most `available_concurrency`; the signal is always present, so it Abstains only on an
///   empty pool.
/// * `usage`: most `rate_headroom` (the largest fraction of the governance rate budget still available this
///   window); a member with no headroom signal is demoted, and every member lacking it Abstains (no rate limit
///   in play).
pub(crate) fn rank_word(
    word: &str,
    candidates: &[Candidate<'_>],
    expected_units: &BTreeMap<String, f64>,
) -> Option<Verdict> {
    let index = WORDS.iter().position(|w| *w == word)?;
    Some(rank_index(index, candidates, expected_units))
}

/// A view decoded for ranking: the strategy word core resolved the pool to, and the candidates, in view order.
pub(crate) struct Decoded<'a> {
    pub(crate) word: Option<&'a str>,
    pub(crate) candidates: Vec<Candidate<'a>>,
}

/// Parts per million to a fraction.
const PPM: f64 = 1_000_000.0;

/// Decodes the records of a POINT_ROUTE view: `FACT_TEXT(S_ROUTING_POLICY)` and every `CANDIDATE` (with its
/// nested `C_COST_TERM` tail). Every other record (facts, budgets, the optional parts) is not this hook's to
/// read and is skipped. A malformed frame is the error.
pub(crate) fn decode(view: &[u8]) -> Result<Decoded<'_>, RecErr> {
    let mut word = None;
    let mut candidates = Vec::new();
    for rec in Records::new(view) {
        let rec = rec?;
        match rec.tag {
            generic::FACT_TEXT => {
                let (head, text) = rec.pod_tail::<FactTextRec>()?;
                if head.key == S_ROUTING_POLICY {
                    word = Some(core::str::from_utf8(text).map_err(|_| RecErr::Utf8)?);
                }
            }
            tag::CANDIDATE => {
                let (c, tail) = rec.pod_tail::<CandidateRec>()?;
                let mut terms = Vec::new();
                for part in Records::new(tail) {
                    let part = part?;
                    if part.tag != tag::C_COST_TERM {
                        continue;
                    }
                    let (t, class) = part.pod_tail::<CostTermRec>()?;
                    let class = core::str::from_utf8(class).map_err(|_| RecErr::Utf8)?;
                    let priced = t.flags & COST_UNPRICED == 0;
                    terms.push(Term {
                        class,
                        price_per_unit: priced.then_some(t.price_per_unit),
                        expected_units: t.expected_units,
                    });
                }
                candidates.push(Candidate {
                    idx: usize::try_from(c.index).map_err(|_| RecErr::Size)?,
                    latency_ms: (c.flags & C_HAS_LATENCY != 0).then_some(c.latency_ms as f64),
                    rate_headroom: (c.flags & C_HAS_RATE_HEADROOM != 0)
                        .then(|| f64::from(c.rate_headroom_ppm) / PPM),
                    available_concurrency: usize::try_from(c.available_concurrency)
                        .map_err(|_| RecErr::Size)?,
                    terms,
                });
            }
            _ => {}
        }
    }
    Ok(Decoded { word, candidates })
}

/// Writes a verdict: `VERDICT`, then for `Prefer` one `ORDER` record of u32 little-endian indices.
pub(crate) fn write(w: &mut impl Writer, verdict: &Verdict) -> Result<(), Full> {
    match verdict {
        Verdict::Abstain => w.put_pod(
            tag::VERDICT,
            &VerdictRec {
                verb: VERB_ABSTAIN,
                reject_status: 0,
            },
        ),
        Verdict::Prefer(order) => {
            for idx in order {
                // An index came from a `u32` on the wire; one that does not fit is a bug, never truncated.
                u32::try_from(*idx).map_err(|_| Full)?;
            }
            w.put_pod(
                tag::VERDICT,
                &VerdictRec {
                    verb: VERB_PREFER,
                    reject_status: 0,
                },
            )?;
            w.put_u32s(tag::ORDER, |words| {
                for idx in order {
                    words.push(u32::try_from(*idx).map_err(|_| Full)?)?;
                }
                Ok(())
            })
        }
    }
}

/// One POINT_ROUTE decision over `view`: decode, rank by the view's strategy word under the live
/// `expected_units`, write the verdict. A view with no word, or a word this plugin does not claim, is an
/// `Abstain` (no opinion), never an error.
pub(crate) fn answer(
    view: &[u8],
    expected_units: &BTreeMap<String, f64>,
    w: &mut impl Writer,
) -> Result<(), busbar_plugin_abi::fail::Fail> {
    let decoded = decode(view)?;
    let verdict = decoded
        .word
        .and_then(|word| rank_word(word, &decoded.candidates, expected_units))
        .unwrap_or(Verdict::Abstain);
    write(w, &verdict)?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/rank_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/determinism.rs"]
mod determinism_tests;

#[cfg(test)]
#[path = "tests/view_tests.rs"]
mod view_tests;
