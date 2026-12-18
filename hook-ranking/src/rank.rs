// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking: one pass over a POINT_ROUTE view (IF §8.4) that reads the strategy word, validates every
//! candidate and orders the candidates before giving an opinion. The word is the view's
//! `FACT_TEXT(S_ROUTING_POLICY)`, one of the four hook words the plugin declares (`D_WORD`). `weighted` is NOT
//! a word of this plugin: it is the engine's non-removable inline SWRR floor, and this plugin never ranks it.
//!
//! * `cheapest`: lowest estimated cost from the view's cost recipe ([`cost`]); an unknown cost is demoted.
//! * `fastest`: lowest measured latency; a candidate with no sample (`C_HAS_LATENCY` clear) is demoted.
//! * `least_busy`: most free concurrency; the signal is always present, so only an empty candidate set abstains.
//! * `usage`: no order to compute. Core sends one rate headroom, the (principal, candidate set) one, on every
//!   candidate, so the answer is the view's order, the candidates carrying it first (DES-HOOK-BUFFERS r2 §4.1).
//!
//! A demoted candidate stays reachable, after every ranked one. Ties break by the candidate's index, so an
//! order is the same on every call. Only when no candidate carries the strategy's signal is the answer
//! `Abstain` (no opinion, the default SWRR), as it is for a view with no word or a word this plugin does not
//! claim. Nothing here is async or does I/O.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::iter;

use busbar_plugin_sdk::typed::hook::{
    Candidate, Item, Items, Malformed, Opinion, Part, Signal, View,
};
use busbar_plugin_sdk::typed::{Fail, Full};

/// The two opinions this hook gives, so the ranking can be driven without the SDK's sink (the production one is
/// [`Opinion`]).
pub(crate) trait Opine {
    /// No opinion.
    fn abstain(&mut self) -> Result<(), Full>;
    /// Route in this order (candidate indices, best first).
    fn prefer(&mut self, order: impl IntoIterator<Item = u32>) -> Result<(), Full>;
}

impl Opine for Opinion<'_, '_> {
    fn abstain(&mut self) -> Result<(), Full> {
        Opinion::abstain(self)
    }
    fn prefer(&mut self, order: impl IntoIterator<Item = u32>) -> Result<(), Full> {
        Opinion::prefer(self, order)
    }
}

/// The strategy words this plugin claims (its `D_WORD` items), in the order the indices below name; the last
/// is `usage`.
pub(crate) const WORDS: [&str; 4] = ["cheapest", "fastest", "least_busy", "usage"];

/// [`WORDS`] indices.
const CHEAPEST: usize = 0;
const FASTEST: usize = 1;
const LEAST_BUSY: usize = 2;
const USAGE: usize = 3;

/// The common key for absent signals; the separate absence flag puts them after every present signal.
const ABSENT: u64 = u64::MAX;

/// How many candidates are kept in order on the stack; a larger pool takes one heap buffer.
const INLINE: usize = 16;

/// Four-byte alignment keeps each entry at 16 bytes, including the absence flag that preserves full-range
/// latency ordering. Read fields by value so the key can be loaded from its actual alignment.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Entry {
    key: u64,
    index: u32,
    absent: bool,
}

impl Entry {
    fn sort_key(self) -> (bool, u64, u32) {
        (self.absent, self.key, self.index)
    }
}

/// Signal rankings keep inline entries in order, defer absent overflow until a usable signal appears, and
/// keep spilled entries in a min-heap that yields them best first (no sort on the request path). For `usage`,
/// the inline storage caches the first candidates' headroom presence and index in view order.
struct Order {
    inline: [Entry; INLINE],
    len: usize,
    /// Absent candidates seen past `inline` before the first usable signal; replayed only when spilling.
    deferred: usize,
    /// Empty until a pool with a usable signal outgrows `inline`; then every entry's sort key, in one
    /// allocation sized for the whole pool.
    heap: BinaryHeap<Reverse<(bool, u64, u32)>>,
}

impl Order {
    /// Inserts `entry` in order inline, defers absent overflow before any usable signal, or appends it to the
    /// heap. `tail` is the view after the `INLINE`-th candidate; `rest` is the view after this candidate: a
    /// pool that outgrows the stack with a usable signal counts its remaining candidates from it, once.
    fn place(&mut self, entry: Entry, ranked: usize, tail: Items<'_>, rest: Items<'_>) {
        if self.heap.is_empty() {
            if self.len < INLINE {
                let pair = entry.sort_key();
                let at = self.inline[..self.len].partition_point(|placed| placed.sort_key() < pair);
                self.inline.copy_within(at..self.len, at + 1);
                self.inline[at] = entry;
                self.len += 1;
                return;
            }
            if ranked == 0 {
                self.deferred += 1;
                return;
            }
            let more = rest
                .filter(|item| matches!(item, Ok(Item::Candidate(_))))
                .count();
            self.heap.reserve_exact(INLINE + self.deferred + 1 + more);
            self.heap
                .extend(self.inline.iter().map(|placed| Reverse(placed.sort_key())));
            if self.deferred > 0 {
                self.heap.extend(
                    tail.map_while(Result::ok)
                        .filter_map(|item| match item {
                            Item::Candidate(c) => Some(Reverse((true, ABSENT, c.index()))),
                            _ => None,
                        })
                        .take(self.deferred),
                );
                self.deferred = 0;
            }
        }
        self.heap.push(Reverse(entry.sort_key()));
    }

    /// The candidate indices, best first.
    fn indices(&mut self) -> impl Iterator<Item = u32> + '_ {
        let inline_len = if self.heap.is_empty() { self.len } else { 0 };
        let heap = &mut self.heap;
        self.inline[..inline_len]
            .iter()
            .map(|entry| entry.index)
            .chain(iter::from_fn(move || {
                heap.pop().map(|Reverse((_, _, index))| index)
            }))
    }
}

/// One walk of a candidate's parts. Every part must frame and read (a malformed tail is the error), whichever
/// strategy ranks.
///
/// With `units` (the live per-class overrides; `cheapest` only) the walk also makes the estimated routing
/// cost: each term's card price times its expected units, the override for its class if there is one, else
/// the term's own. `None` is an unknown cost, never a free one: no term at all, an unpriced term, or a price,
/// units or total that is not finite and non-negative. The candidate head states no price: the recipe is the
/// only cost. This is a routing estimate only; it never changes the card or billing.
fn cost(
    candidate: &Candidate<'_>,
    units: Option<&BTreeMap<String, f64>>,
) -> Result<Option<f64>, Malformed> {
    // A known total is finite and never `-0.0` (`+0.0` when zero), order-invariant via Neumaier summation,
    // and invalid from the first unknown or overflowing term on.
    let mut sum = 0.0_f64;
    let mut comp = 0.0_f64;
    let mut priced = false;
    let mut valid = true;
    for part in candidate.parts() {
        let Part::Cost(term) = part? else { continue };
        let Some(units) = units else { continue };
        priced = true;
        if !valid {
            continue;
        }
        let expected = units
            .get(term.class)
            .copied()
            .unwrap_or(term.expected_units);
        let Some(price) = term.price_per_unit.filter(|p| p.is_finite() && *p >= 0.0) else {
            valid = false;
            continue;
        };
        if !(expected.is_finite() && expected >= 0.0) {
            valid = false;
            continue;
        }
        let prod = price * expected;
        let next = sum + prod;
        if !prod.is_finite() || !next.is_finite() {
            valid = false;
            continue;
        }
        comp += if sum.abs() >= prod.abs() {
            (sum - next) + prod
        } else {
            (prod - next) + sum
        };
        sum = next;
    }
    if !(priced && valid) {
        return Ok(None);
    }
    let total = sum + comp;
    if !total.is_finite() {
        return Ok(None);
    }
    Ok(Some(if total == 0.0 { 0.0 } else { total }))
}

/// One POINT_ROUTE decision over `view`: an `Abstain`, or a preference of the candidates' own indices, best
/// first. A malformed item anywhere in the view is the error, and nothing is written then.
///
/// The view is read once. Its facts come before its candidates (IF §8.4), so the strategy is known when the
/// first candidate is read; a word stated after a candidate is not read. Every other item (budgets, the
/// optional parts) is not this hook's to read and is skipped.
pub(crate) fn answer(
    view: View<'_>,
    units: &BTreeMap<String, f64>,
    out: &mut impl Opine,
) -> Result<(), Fail> {
    let mut strategy = None;
    let mut order = Order {
        inline: [Entry {
            key: 0,
            index: 0,
            absent: false,
        }; INLINE],
        len: 0,
        deferred: 0,
        heap: BinaryHeap::new(),
    };
    // The candidates read, and how many of them carry the strategy's signal.
    let (mut seen, mut ranked) = (0_usize, 0_usize);
    let mut items = view.items();
    let mut tail = items;
    while let Some(item) = items.next() {
        match item? {
            Item::Text(signal, word) if signal == Signal::ROUTING_POLICY => {
                if seen == 0 {
                    strategy = WORDS.iter().position(|claimed| *claimed == word);
                }
            }
            Item::Candidate(c) => {
                let cost = cost(&c, (strategy == Some(CHEAPEST)).then_some(units))?;
                seen += 1;
                let key = match strategy {
                    Some(CHEAPEST) => cost.map(f64::to_bits),
                    Some(FASTEST) => c.latency_ms(),
                    // `!` puts the most free concurrency first.
                    Some(LEAST_BUSY) => Some(u64::from(!c.available_concurrency())),
                    Some(USAGE) => {
                        let carries = c.rate_headroom_ppm().is_some();
                        if seen <= INLINE {
                            order.inline[seen - 1] = Entry {
                                key: u64::from(carries),
                                index: c.index(),
                                absent: false,
                            };
                            tail = items;
                        }
                        ranked += usize::from(carries);
                        continue;
                    }
                    _ => continue,
                };
                ranked += usize::from(key.is_some());
                order.place(
                    Entry {
                        key: key.unwrap_or(ABSENT),
                        index: c.index(),
                        absent: key.is_none(),
                    },
                    ranked,
                    tail,
                    items,
                );
                if seen == INLINE {
                    tail = items;
                }
            }
            _ => {}
        }
    }
    if ranked == 0 {
        return Ok(out.abstain()?);
    }
    if strategy != Some(USAGE) {
        return Ok(out.prefer(order.indices())?);
    }
    // Only usage reaches here. Replay candidate heads beyond the cached prefix when needed.
    let headroom = |carries: bool| {
        let tail = tail.map_while(Result::ok).filter_map(|item| match item {
            Item::Candidate(c) => Some((u64::from(c.rate_headroom_ppm().is_some()), c.index())),
            _ => None,
        });
        order.inline[..seen.min(INLINE)]
            .iter()
            .copied()
            .map(|entry| (entry.key, entry.index))
            .chain(tail)
            .filter_map(move |(flag, index)| (flag == u64::from(carries)).then_some(index))
    };
    Ok(out.prefer(
        headroom(true)
            .take(ranked)
            .chain(headroom(false).take(seen - ranked)),
    )?)
}

#[cfg(test)]
#[path = "tests/rank_tests.rs"]
mod tests;
