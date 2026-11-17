// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking: `cheapest` / `fastest` / `least_busy`, each a small sync sort over the candidates a POINT_ROUTE
//! view carries (IF §8.4), and `usage`, which has no order to compute: core sends one (principal, pool) rate
//! headroom on every candidate, so `usage` keeps view order, the candidates carrying it first. The strategy
//! word is the view's `FACT_TEXT(S_ROUTING_POLICY)`; the four words are the hook words the plugin declares
//! (`D_WORD`). `weighted` is NOT a word of this plugin: it is the engine's non-removable inline SWRR floor,
//! and this plugin never ranks it.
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
use busbar_plugin_abi::records::{tag as generic, FactTextRec, Full, Rec, RecErr, Records, Writer};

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

/// What a ranking reads of one routing candidate.
pub(crate) trait Signals {
    fn idx(&self) -> usize;
    /// Measured rolling-EWMA latency; `None` = no sample (`C_HAS_LATENCY` clear).
    fn latency_ms(&self) -> Option<f64>;
    /// Fraction of the governance rate budget still available, `[0, 1]`; `None` = no rate limit in play.
    fn rate_headroom(&self) -> Option<f64>;
    fn available_concurrency(&self) -> usize;
    /// The estimated routing cost under the live `expected_units` ([`estimated_cost`]).
    fn cost(&self, expected_units: &BTreeMap<String, f64>) -> Option<f64>;
}

/// The sort key of an absent signal: after every number and every `NaN`.
const KEY_ABSENT: u64 = u64::MAX;
/// The sort key of a `NaN` signal: after every number, before every absent key.
const KEY_NAN: u64 = u64::MAX - 1;

/// The one key order, a total order in three tiers, folded into one `u64` so the sort compares `(key, idx)`
/// integer pairs: a number in `partial_cmp` order, then the index; then a `NaN` key, by index; then an
/// absent key, by index.
///
/// A number maps through the IEEE-754 total-order bit trick (a set sign bit flips every bit, otherwise only
/// the sign bit is set), after `-0.0` is folded onto `+0.0` so the two tie as `partial_cmp` has them. Every
/// non-`NaN` encoding lies in `[0x000F_FFFF_FFFF_FFFF, 0xFFF0_0000_0000_0000]`, below both
/// sentinels.
#[inline]
fn f64_key(key: Option<f64>) -> u64 {
    match key {
        None => KEY_ABSENT,
        Some(k) if k.is_nan() => KEY_NAN,
        Some(k) => {
            let bits = if k == 0.0 { 0 } else { k.to_bits() };
            if bits >> 63 == 1 {
                !bits
            } else {
                bits | 1 << 63
            }
        }
    }
}

/// How many candidates are ordered in a stack buffer; a larger pool is ordered in one heap buffer.
const INLINE_RANK: usize = 16;

/// A ranking's answer: no opinion (the default SWRR); the `(key, idx)` pairs in order, best first, up to
/// [`INLINE_RANK`] of them on the stack and more in the one key buffer; or (`usage`) the view's own order,
/// the candidates carrying the rate headroom first.
pub(crate) struct Order {
    /// `false`: no opinion.
    prefer: bool,
    /// The view's order, headroom first; no pairs.
    by_headroom: bool,
    inline: [(u64, usize); INLINE_RANK],
    inline_len: usize,
    /// Empty unless more than [`INLINE_RANK`] candidates were ordered.
    heap: Vec<(u64, usize)>,
}

impl Order {
    /// No opinion.
    pub(crate) const fn abstain() -> Self {
        Self {
            prefer: false,
            by_headroom: false,
            inline: [(0, 0); INLINE_RANK],
            inline_len: 0,
            heap: Vec::new(),
        }
    }

    /// The ordered pairs (none for the view's order).
    fn pairs(&self) -> &[(u64, usize)] {
        if self.heap.is_empty() {
            &self.inline[..self.inline_len]
        } else {
            &self.heap
        }
    }

    /// The preferred candidate indices, best first, over the `candidates` this order was computed from;
    /// `None` for no opinion.
    pub(crate) fn indices<'o, C, I>(
        &'o self,
        candidates: I,
    ) -> Option<impl Iterator<Item = usize> + Clone + 'o>
    where
        C: Signals,
        I: Iterator<Item = C> + Clone + 'o,
    {
        if !self.prefer {
            return None;
        }
        // The view's order is read only for `usage`; otherwise no candidate is read again.
        let view = if self.by_headroom { usize::MAX } else { 0 };
        let present = candidates
            .clone()
            .take(view)
            .filter(|c| c.rate_headroom().is_some())
            .map(|c| c.idx());
        let absent = candidates
            .take(view)
            .filter(|c| c.rate_headroom().is_none())
            .map(|c| c.idx());
        Some(
            self.pairs()
                .iter()
                .map(|&(_, idx)| idx)
                .chain(present)
                .chain(absent),
        )
    }
}

/// The candidate order of `keyed` (`(key, idx)`, `len` items), smallest key first, ties by idx. Up to
/// [`INLINE_RANK`] items on the stack; above it one allocation, the key buffer itself.
fn ordered(keyed: impl Iterator<Item = (u64, usize)>, len: usize) -> Order {
    if len <= INLINE_RANK {
        let mut buf = [(0_u64, 0_usize); INLINE_RANK];
        let mut n = 0;
        for (slot, item) in buf.iter_mut().zip(keyed) {
            *slot = item;
            n += 1;
        }
        buf[..n].sort();
        Order {
            prefer: true,
            inline: buf,
            inline_len: n,
            ..Order::abstain()
        }
    } else {
        let mut buf: Vec<(u64, usize)> = Vec::with_capacity(len);
        buf.extend(keyed);
        buf.sort();
        Order {
            prefer: true,
            heap: buf,
            ..Order::abstain()
        }
    }
}

/// Order candidates by a key: smallest key first.
pub(crate) fn order_by<C, I>(candidates: I, key: impl Fn(&C) -> Option<f64>) -> Order
where
    C: Signals,
    I: Iterator<Item = C> + ExactSizeIterator + Clone,
{
    let len = candidates.len();
    // Keep an all-absent pool allocation-free; only materialize keys when ranking. Each key is evaluated
    // once: the leading absent keys found by the scan are not recomputed.
    let mut keys = candidates.clone().map(|c| (c.idx(), key(&c)));
    let Some((leading, (first_idx, first))) =
        keys.by_ref().enumerate().find(|(_, (_, k))| k.is_some())
    else {
        return Order::abstain();
    };
    let keyed = candidates
        .take(leading)
        .map(|c| (KEY_ABSENT, c.idx()))
        .chain(std::iter::once((f64_key(first), first_idx)))
        .chain(keys.map(|(idx, k)| (f64_key(k), idx)));
    ordered(keyed, len)
}

/// `usage`: core sends one rate headroom, the (principal, pool) one, on every candidate, so there is no order
/// to compute (DES-HOOK-BUFFERS r2 §4.1). With the signal on any candidate the answer is the view's order,
/// the candidates carrying it first ([`Order::indices`]); with it on none, no opinion. Nothing is sorted or
/// buffered.
fn order_usage<C, I>(mut candidates: I) -> Order
where
    C: Signals,
    I: Iterator<Item = C>,
{
    if candidates.any(|c| c.rate_headroom().is_some()) {
        Order {
            prefer: true,
            by_headroom: true,
            ..Order::abstain()
        }
    } else {
        Order::abstain()
    }
}

/// `least_busy`: the most `available_concurrency` first, ties by idx. The signal is always present, so only
/// an empty pool abstains.
fn order_least_busy<C, I>(candidates: I) -> Order
where
    C: Signals,
    I: Iterator<Item = C> + ExactSizeIterator,
{
    let len = candidates.len();
    if len == 0 {
        return Order::abstain();
    }
    // `usize` to `u64` is lossless on every supported target; `!` reverses the order.
    let keyed = candidates.map(|c| (!(c.available_concurrency() as u64), c.idx()));
    ordered(keyed, len)
}

/// Estimated routing cost from the plane's recipe `terms`. Unknown or malformed data never becomes a zero
/// price, including when an override selects zero units, and a candidate with no term has no estimate. This
/// is a routing estimate only; it never changes the card or billing.
pub(crate) fn estimated_cost<'t>(
    terms: impl Iterator<Item = Term<'t>>,
    expected_units: &BTreeMap<String, f64>,
) -> Option<f64> {
    let mut total = 0.0;
    let mut any = false;
    for term in terms {
        any = true;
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
    any.then_some(total)
}

/// Order by the strategy [`WORDS`]`[index]`.
#[inline]
fn order_index<C, I>(index: usize, candidates: I, expected_units: &BTreeMap<String, f64>) -> Order
where
    C: Signals,
    I: Iterator<Item = C> + ExactSizeIterator + Clone,
{
    match index {
        STRATEGY_CHEAPEST => order_by(candidates, |c| c.cost(expected_units)),
        STRATEGY_FASTEST => order_by(candidates, |c| c.latency_ms()),
        STRATEGY_LEAST_BUSY => order_least_busy(candidates),
        _ => order_usage(candidates),
    }
}

/// Order `candidates` by the strategy `name`, one of [`WORDS`]; `None` for a word this plugin does not claim
/// (the answer is then `Abstain`, no opinion, the default SWRR).
///
/// * `cheapest`: lowest estimated total cost from the plane's declared recipe and card-priced candidate
///   terms (the live `expected_units` overrides replace a term's plane-declared units by class). Missing,
///   empty, unknown or malformed estimates are demoted. The scalar `cost_per_mtok` field is never used as a
///   substitute for the recipe.
/// * `fastest`: lowest measured rolling-EWMA `latency_ms`; a member with no sample is demoted.
/// * `least_busy`: most `available_concurrency`; the signal is always present, so it Abstains only on an
///   empty pool.
/// * `usage`: the view's order, the members carrying the governance rate headroom first (core sends the one
///   (principal, pool) headroom on every member, so there is nothing to order by); a member with no headroom
///   signal is demoted, and every member lacking it Abstains (no rate limit in play).
pub(crate) fn order_word<C, I>(
    word: &str,
    candidates: I,
    expected_units: &BTreeMap<String, f64>,
) -> Option<Order>
where
    C: Signals,
    I: Iterator<Item = C> + ExactSizeIterator + Clone,
{
    let index = WORDS.iter().position(|w| *w == word)?;
    Some(order_index(index, candidates, expected_units))
}

/// Parts per million to a fraction.
const PPM: f64 = 1_000_000.0;

/// One `CANDIDATE` record of a view, borrowed: its scalars, and its nested tail for the cost terms.
#[derive(Clone, Copy)]
pub(crate) struct ViewCandidate<'a> {
    idx: usize,
    latency_ms: Option<f64>,
    rate_headroom: Option<f64>,
    available_concurrency: usize,
    tail: &'a [u8],
}

impl Signals for ViewCandidate<'_> {
    fn idx(&self) -> usize {
        self.idx
    }
    fn latency_ms(&self) -> Option<f64> {
        self.latency_ms
    }
    fn rate_headroom(&self) -> Option<f64> {
        self.rate_headroom
    }
    fn available_concurrency(&self) -> usize {
        self.available_concurrency
    }
    fn cost(&self, expected_units: &BTreeMap<String, f64>) -> Option<f64> {
        // The tail was validated with the view ([`validate`]): every term reads.
        estimated_cost(terms(self.tail).map_while(Result::ok), expected_units)
    }
}

/// The `C_COST_TERM` records of a candidate's nested tail, in order; every other nested record is skipped.
fn terms(tail: &[u8]) -> impl Iterator<Item = Result<Term<'_>, RecErr>> + '_ {
    Records::new(tail).filter_map(|part| match part {
        Err(e) => Some(Err(e)),
        Ok(part) if part.tag != tag::C_COST_TERM => None,
        Ok(part) => Some(term(part)),
    })
}

fn term(part: Rec<'_>) -> Result<Term<'_>, RecErr> {
    let (t, class) = part.pod_tail::<CostTermRec>()?;
    let class = core::str::from_utf8(class).map_err(|_| RecErr::Utf8)?;
    let priced = t.flags & COST_UNPRICED == 0;
    Ok(Term {
        class,
        price_per_unit: priced.then_some(t.price_per_unit),
        expected_units: t.expected_units,
    })
}

/// The candidate a `CANDIDATE` record states.
fn candidate(rec: Rec<'_>) -> Result<ViewCandidate<'_>, RecErr> {
    let (c, tail) = rec.pod_tail::<CandidateRec>()?;
    Ok(ViewCandidate {
        idx: usize::try_from(c.index).map_err(|_| RecErr::Size)?,
        latency_ms: (c.flags & C_HAS_LATENCY != 0).then_some(c.latency_ms as f64),
        rate_headroom: (c.flags & C_HAS_RATE_HEADROOM != 0)
            .then(|| f64::from(c.rate_headroom_ppm) / PPM),
        available_concurrency: usize::try_from(c.available_concurrency)
            .map_err(|_| RecErr::Size)?,
        tail,
    })
}

/// The candidates of a validated view, in view order, read from the view on each pass.
#[derive(Clone)]
pub(crate) struct ViewCandidates<'a> {
    records: Records<'a>,
    left: usize,
}

impl<'a> Iterator for ViewCandidates<'a> {
    type Item = ViewCandidate<'a>;
    fn next(&mut self) -> Option<ViewCandidate<'a>> {
        if self.left == 0 {
            return None;
        }
        // The view was validated ([`validate`]): every record frames and every CANDIDATE reads.
        while let Some(Ok(rec)) = self.records.next() {
            if rec.tag == tag::CANDIDATE {
                if let Ok(c) = candidate(rec) {
                    self.left -= 1;
                    return Some(c);
                }
                break;
            }
        }
        self.left = 0;
        None
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for ViewCandidates<'_> {}

/// A view validated for ranking: the strategy word core resolved the pool to, and the candidates.
pub(crate) struct Validated<'a> {
    pub(crate) word: Option<&'a str>,
    pub(crate) candidates: ViewCandidates<'a>,
}

/// Validates the records of a POINT_ROUTE view: `FACT_TEXT(S_ROUTING_POLICY)` and every `CANDIDATE` (with
/// its nested `C_COST_TERM` tail), whichever strategy will read them. Every other record (facts, budgets,
/// the optional parts) is not this hook's to read and is skipped. A malformed frame is the error. Nothing is
/// copied: the candidates are read from the view again when ranked.
pub(crate) fn validate(view: &[u8]) -> Result<Validated<'_>, RecErr> {
    let mut word = None;
    let mut count = 0;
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
                let (_, tail) = rec.pod_tail::<CandidateRec>()?;
                for t in terms(tail) {
                    t?;
                }
                candidate(rec)?;
                count += 1;
            }
            _ => {}
        }
    }
    Ok(Validated {
        word,
        candidates: ViewCandidates {
            records: Records::new(view),
            left: count,
        },
    })
}

/// Writes `Abstain`: one `VERDICT`.
pub(crate) fn write_abstain(w: &mut impl Writer) -> Result<(), Full> {
    w.put_pod(
        tag::VERDICT,
        &VerdictRec {
            verb: VERB_ABSTAIN,
            reject_status: 0,
        },
    )
}

/// Writes a preference: `VERDICT`, then one `ORDER` record of u32 little-endian indices. Nothing is written
/// when an index does not fit a u32.
pub(crate) fn write_prefer(
    w: &mut impl Writer,
    order: impl Iterator<Item = usize> + Clone,
) -> Result<(), Full> {
    for idx in order.clone() {
        // An index came from a `u32` on the wire; one that does not fit is a bug, never truncated.
        u32::try_from(idx).map_err(|_| Full)?;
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
            words.push(u32::try_from(idx).map_err(|_| Full)?)?;
        }
        Ok(())
    })
}

/// Writes an [`Order`] computed over `candidates`.
pub(crate) fn write_order<'o, C, I>(
    w: &mut impl Writer,
    order: &'o Order,
    candidates: I,
) -> Result<(), Full>
where
    C: Signals,
    I: Iterator<Item = C> + Clone + 'o,
{
    match order.indices(candidates) {
        None => write_abstain(w),
        Some(indices) => write_prefer(w, indices),
    }
}

/// One POINT_ROUTE decision over `view`: validate, order by the view's strategy word under the live
/// `expected_units`, write the verdict. A view with no word, or a word this plugin does not claim, is an
/// `Abstain` (no opinion), never an error.
pub(crate) fn answer(
    view: &[u8],
    expected_units: &BTreeMap<String, f64>,
    w: &mut impl Writer,
) -> Result<(), busbar_plugin_abi::fail::Fail> {
    let view = validate(view)?;
    let order = view
        .word
        .and_then(|word| order_word(word, view.candidates.clone(), expected_units))
        .unwrap_or_else(Order::abstain);
    write_order(w, &order, view.candidates)?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/support.rs"]
mod support;
#[cfg(test)]
use support::{rank_by, rank_word, write, Candidate, Verdict};

#[cfg(test)]
#[path = "tests/rank_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/determinism.rs"]
mod determinism_tests;

#[cfg(test)]
#[path = "tests/view_tests.rs"]
mod view_tests;
