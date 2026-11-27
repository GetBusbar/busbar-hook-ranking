// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking: one pass over a POINT_ROUTE view (IF §8.4) that reads the strategy word, validates every
//! candidate and keeps the candidates in order as they are read. The word is the view's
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

use std::collections::{BTreeMap, VecDeque};

use busbar_plugin_abi::fail::Fail;
use busbar_plugin_abi::hook::{
    tag, CandidateRec, CostTermRec, Verdict, COST_UNPRICED, C_HAS_LATENCY, C_HAS_RATE_HEADROOM,
    S_ROUTING_POLICY, VERB_ABSTAIN, VERB_PREFER,
};
use busbar_plugin_abi::records::{tag::FACT_TEXT, FactTextRec, Full, RecErr, Records, Writer};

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

/// Signal rankings keep their `(absent, key, index)` entries in order as they arrive. For `usage`, the same inline
/// storage caches the first candidates' headroom presence and index in view order.
struct Order {
    inline: [Entry; INLINE],
    len: usize,
    /// Empty until a pool outgrows `inline`; then every pair, in one allocation sized for the whole pool.
    heap: VecDeque<Entry>,
}

impl Order {
    /// Puts `entry` in its place. `rest` is the view after this candidate: a pool that outgrows the stack
    /// counts its remaining candidates from it, once.
    fn place(&mut self, entry: Entry, rest: Records<'_>) {
        let pair = entry.sort_key();
        if self.heap.is_empty() {
            if self.len < INLINE {
                let at = self.inline[..self.len].partition_point(|placed| placed.sort_key() < pair);
                self.inline.copy_within(at..self.len, at + 1);
                self.inline[at] = entry;
                self.len += 1;
                return;
            }
            let more = rest
                .filter(|rec| matches!(rec, Ok(rec) if rec.tag == tag::CANDIDATE))
                .count();
            self.heap.reserve_exact(INLINE + 1 + more);
            self.heap.extend(self.inline.iter().copied());
        }
        if self.heap.back().is_some_and(|last| last.sort_key() <= pair) {
            self.heap.push_back(entry);
        } else if self
            .heap
            .front()
            .is_some_and(|first| pair <= first.sort_key())
        {
            self.heap.push_front(entry);
        } else {
            let at = self.heap.partition_point(|placed| placed.sort_key() < pair);
            self.heap.insert(at, entry);
        }
    }

    /// The candidate indices, best first.
    fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        let inline_len = if self.heap.is_empty() { self.len } else { 0 };
        self.inline[..inline_len]
            .iter()
            .chain(&self.heap)
            .map(|entry| entry.index)
    }
}

/// One walk of a candidate's nested tail. Every nested record must frame and every `C_COST_TERM` must read,
/// whichever strategy ranks: a malformed tail is the error.
///
/// With `units` (the live per-class overrides; `cheapest` only) the walk also makes the estimated routing
/// cost: each term's card price times its expected units, the override for its class if there is one, else
/// the term's own. `None` is an unknown cost, never a free one: no term at all, an unpriced term
/// (`COST_UNPRICED`), or a price, units or total that is not finite and non-negative. The candidate head's
/// scalar cost figure is never a substitute for the recipe. This is a routing estimate only; it never
/// changes the card or billing.
fn cost(tail: &[u8], units: Option<&BTreeMap<String, f64>>) -> Result<Option<f64>, RecErr> {
    // A known total is finite and never `-0.0` (`0.0 + -0.0` is `0.0`), so its bits order as it does; it is
    // `NaN` from the first unknown term on.
    let mut total = 0.0;
    let mut priced = false;
    for part in Records::new(tail) {
        let part = part?;
        if part.tag != tag::C_COST_TERM {
            continue;
        }
        let (term, class) = part.pod_tail::<CostTermRec>()?;
        let class = core::str::from_utf8(class).map_err(|_| RecErr::Utf8)?;
        let Some(units) = units else { continue };
        priced = true;
        let price = term.price_per_unit;
        let units = units.get(class).copied().unwrap_or(term.expected_units);
        let known = term.flags & COST_UNPRICED == 0
            && price.is_finite()
            && price >= 0.0
            && units.is_finite()
            && units >= 0.0;
        total = if known {
            total + price * units
        } else {
            f64::NAN
        };
    }
    Ok((priced && total.is_finite()).then_some(total))
}

/// Writes `Abstain`: one `VERDICT`.
pub(crate) fn write_abstain(w: &mut impl Writer) -> Result<(), Full> {
    w.put_pod(
        tag::VERDICT,
        &Verdict {
            verb: VERB_ABSTAIN,
            reject_status: 0,
        },
    )
}

/// One POINT_ROUTE decision over `view`: `VERDICT`, and for a preference one `ORDER` record of the candidates'
/// own indices, best first. A malformed frame anywhere in the view is the error, and nothing is written then.
///
/// The view is read once. Its facts come before its candidates (IF §8.4), so the strategy is known when the
/// first candidate is read; a word stated after a candidate is not read. Every other record (facts, budgets,
/// the optional parts) is not this hook's to read and is skipped.
pub(crate) fn answer(
    view: &[u8],
    units: &BTreeMap<String, f64>,
    w: &mut impl Writer,
) -> Result<(), Fail> {
    let mut strategy = None;
    let mut order = Order {
        inline: [Entry {
            key: 0,
            index: 0,
            absent: false,
        }; INLINE],
        len: 0,
        heap: VecDeque::new(),
    };
    // The candidates read, and how many of them carry the strategy's signal.
    let (mut seen, mut ranked) = (0_usize, 0_usize);
    let mut recs = Records::new(view);
    let mut usage_tail = Records::new(&[]);
    while let Some(rec) = recs.next() {
        let rec = rec?;
        match rec.tag {
            FACT_TEXT => {
                let (fact, text) = rec.pod_tail::<FactTextRec>()?;
                if fact.key == S_ROUTING_POLICY {
                    let word = core::str::from_utf8(text).map_err(|_| RecErr::Utf8)?;
                    if seen == 0 {
                        strategy = WORDS.iter().position(|claimed| *claimed == word);
                    }
                }
            }
            tag::CANDIDATE => {
                let (c, tail) = rec.pod_tail::<CandidateRec>()?;
                let cost = cost(tail, (strategy == Some(CHEAPEST)).then_some(units))?;
                seen += 1;
                let key = match strategy {
                    Some(CHEAPEST) => cost.map(f64::to_bits),
                    Some(FASTEST) => (c.flags & C_HAS_LATENCY != 0).then_some(c.latency_ms),
                    // `!` puts the most free concurrency first.
                    Some(LEAST_BUSY) => Some(u64::from(!c.available_concurrency)),
                    Some(USAGE) => {
                        let carries = c.flags & C_HAS_RATE_HEADROOM != 0;
                        if seen <= INLINE {
                            order.inline[seen - 1] = Entry {
                                key: u64::from(carries),
                                index: c.index,
                                absent: false,
                            };
                            usage_tail = recs;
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
                        index: c.index,
                        absent: key.is_none(),
                    },
                    recs,
                );
            }
            _ => {}
        }
    }
    if ranked == 0 {
        return Ok(write_abstain(w)?);
    }
    w.put_pod(
        tag::VERDICT,
        &Verdict {
            verb: VERB_PREFER,
            reject_status: 0,
        },
    )?;
    w.put_u32s(tag::ORDER, |words| {
        if strategy != Some(USAGE) {
            return order.indices().try_for_each(|index| words.push(index));
        }
        // Only usage reaches here. Replay candidate heads beyond the cached prefix when needed.
        let headroom = |carries: bool| {
            let tail = usage_tail
                .map_while(Result::ok)
                .filter(|rec| rec.tag == tag::CANDIDATE)
                .filter_map(|rec| rec.pod_tail::<CandidateRec>().ok())
                .map(|(c, _)| (u64::from(c.flags & C_HAS_RATE_HEADROOM != 0), c.index));
            order.inline[..seen.min(INLINE)]
                .iter()
                .copied()
                .map(|entry| (entry.key, entry.index))
                .chain(tail)
                .filter_map(move |(flag, index)| (flag == u64::from(carries)).then_some(index))
        };
        headroom(true)
            .take(ranked)
            .chain(headroom(false).take(seen - ranked))
            .try_for_each(|index| words.push(index))
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/rank_tests.rs"]
mod tests;
