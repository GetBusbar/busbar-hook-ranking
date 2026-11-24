// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The ranking through the wire: a POINT_ROUTE view built the way core builds it (IF §8.4: the facts, then
//! `CANDIDATE*` with their nested tails) is ranked by its `S_ROUTING_POLICY` word and answered as `VERDICT` +
//! `ORDER`. Views are written with the SDK's own `Reply` writer, so the records are the real ones, and every
//! test goes through [`answer`], the one entry the plugin calls.

use super::*;
use busbar_plugin_abi::fail::refused::R_INVALID;
use busbar_plugin_abi::hook::{C_HAS_COST, S_GROUP};
use busbar_plugin_abi::records::Reply;
use busbar_plugin_abi::types::Status;

/// One candidate as a test states it.
struct C {
    index: u32,
    latency_ms: Option<u64>,
    rate_headroom_ppm: Option<u32>,
    concurrency: u32,
    /// The scalar `cost_per_mtok_micros`, which no ranking reads.
    scalar_micros: Option<u64>,
    /// (class, price, expected units); a `None` price is `COST_UNPRICED`.
    terms: Vec<(&'static str, Option<f64>, f64)>,
}

/// A candidate with no latency sample, no rate headroom, one free slot and no recipe.
fn c(index: u32) -> C {
    C {
        index,
        latency_ms: None,
        rate_headroom_ppm: None,
        concurrency: 1,
        scalar_micros: None,
        terms: Vec::new(),
    }
}

/// A candidate whose recipe is one term of one unit at `price`.
fn priced(index: u32, price: Option<f64>) -> C {
    C {
        terms: vec![("work", price, 1.0)],
        ..c(index)
    }
}

fn timed(index: u32, latency_ms: Option<u64>) -> C {
    C {
        latency_ms,
        ..c(index)
    }
}

fn free(index: u32, concurrency: u32) -> C {
    C {
        concurrency,
        ..c(index)
    }
}

fn limited(index: u32, rate_headroom_ppm: Option<u32>) -> C {
    C {
        rate_headroom_ppm,
        ..c(index)
    }
}

/// The record of a candidate with no signal at all.
fn rec(index: u32) -> CandidateRec {
    CandidateRec {
        index,
        flags: 0,
        context_max: 0,
        cost_per_mtok_micros: 0,
        latency_ms: 0,
        budget_remaining_micros: 0,
        error_rate_ppm: 0,
        breaker: 0,
        rate_headroom_ppm: 0,
        latency_p95_ms: 0,
        weight: 1,
        available_concurrency: 1,
    }
}

/// Appends one `CANDIDATE` with its nested tail, as core writes it.
fn put_candidate(v: &mut Reply, cand: &C) {
    let mut head = rec(cand.index);
    head.available_concurrency = cand.concurrency;
    if let Some(ms) = cand.latency_ms {
        head.flags |= C_HAS_LATENCY;
        head.latency_ms = ms;
    }
    if let Some(ppm) = cand.rate_headroom_ppm {
        head.flags |= C_HAS_RATE_HEADROOM;
        head.rate_headroom_ppm = ppm;
    }
    if let Some(micros) = cand.scalar_micros {
        head.flags |= C_HAS_COST;
        head.cost_per_mtok_micros = micros;
    }
    let mut tail = Reply::new();
    tail.put_text(tag::C_MEMBER, "m").unwrap();
    tail.put_text(tag::C_PROVIDER, "p").unwrap();
    for (class, price, units) in &cand.terms {
        let term = CostTermRec {
            price_per_unit: price.unwrap_or(f64::NAN),
            expected_units: *units,
            flags: if price.is_none() { COST_UNPRICED } else { 0 },
            _r: 0,
        };
        tail.put_pod_tail(tag::C_COST_TERM, &term, class.as_bytes())
            .unwrap();
    }
    v.put_pod_tail(tag::CANDIDATE, &head, tail.as_bytes())
        .unwrap();
}

/// A view: `S_GROUP`, then `S_ROUTING_POLICY` when a word is given, then the candidates, as core orders them.
fn view(word: Option<&str>, candidates: &[C]) -> Reply {
    let mut v = Reply::new();
    v.put_fact_text(S_GROUP, "group").unwrap();
    if let Some(word) = word {
        v.put_fact_text(S_ROUTING_POLICY, word).unwrap();
    }
    for cand in candidates {
        put_candidate(&mut v, cand);
    }
    v
}

fn plane_defaults() -> BTreeMap<String, f64> {
    BTreeMap::new()
}

/// The answer to `view`: `None` for `Abstain` (one `VERDICT`, nothing else), else the `ORDER` of a preference.
fn answered(view: &Reply, units: &BTreeMap<String, f64>) -> Option<Vec<u32>> {
    let mut out = Reply::new();
    answer(view.as_bytes(), units, &mut out).expect("a well-formed view answers");
    assert_eq!(out.len() % 8, 0, "whole records");
    let mut recs = Records::new(out.as_bytes());
    let verdict = recs.next().expect("a VERDICT").expect("framed");
    assert_eq!(verdict.tag, tag::VERDICT, "VERDICT is first");
    let head: Verdict = verdict.pod().expect("a Verdict pod");
    assert_eq!(head.reject_status, 0);
    let order = recs.next().map(|r| {
        let r = r.expect("framed");
        assert_eq!(r.tag, tag::ORDER);
        assert_eq!(r.body.len() % 4, 0, "u32 words and nothing else");
        r.body
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect::<Vec<_>>()
    });
    assert!(recs.next().is_none(), "nothing follows ORDER");
    match head.verb {
        VERB_ABSTAIN => {
            assert!(order.is_none(), "Abstain carries no ORDER");
            None
        }
        verb => {
            assert_eq!(verb, VERB_PREFER);
            Some(order.expect("a preference carries its ORDER"))
        }
    }
}

/// The order `word` gives `pool` under the plane defaults.
fn rank(word: &str, pool: &[C]) -> Option<Vec<u32>> {
    answered(&view(Some(word), pool), &plane_defaults())
}

/// The claimed words are exactly the four supported strategies.
#[test]
fn the_claimed_words_are_the_four_strategies() {
    assert_eq!(WORDS, ["cheapest", "fastest", "least_busy", "usage"]);
}

/// Each word ranks by its own signal: one pool, four different orders.
#[test]
fn every_word_ranks_by_its_own_signal() {
    let pool = [
        C {
            latency_ms: Some(120),
            rate_headroom_ppm: Some(100_000),
            concurrency: 2,
            ..priced(0, Some(15.0))
        },
        C {
            latency_ms: Some(40),
            concurrency: 5,
            ..priced(1, Some(3.0))
        },
        C {
            latency_ms: Some(80),
            rate_headroom_ppm: Some(900_000),
            concurrency: 9,
            ..priced(2, None)
        },
    ];
    for (word, want) in [
        ("cheapest", vec![1, 0, 2]),
        ("fastest", vec![1, 2, 0]),
        ("least_busy", vec![2, 1, 0]),
        ("usage", vec![0, 2, 1]),
    ] {
        assert_eq!(rank(word, &pool), Some(want), "{word}");
    }
}

/// One candidate carrying the signals is preferred by every word, named by its own `index`.
#[test]
fn a_single_candidate_is_preferred_by_its_index() {
    let one = [C {
        latency_ms: Some(30),
        rate_headroom_ppm: Some(500_000),
        concurrency: 3,
        ..priced(7, Some(5.0))
    }];
    for word in WORDS {
        assert_eq!(rank(word, &one), Some(vec![7]), "{word}");
    }
}

/// A candidate without the strategy's signal is demoted to last, still reachable; a pool where no candidate
/// carries it is `Abstain`. A clear presence bit is NO SAMPLE, not zero; a sample of zero is a sample.
#[test]
fn an_unknown_signal_is_demoted_and_a_pool_without_it_abstains() {
    let costs = [priced(0, Some(15.0)), priced(1, Some(3.0)), priced(2, None)];
    assert_eq!(rank("cheapest", &costs), Some(vec![1, 0, 2]));
    assert_eq!(rank("cheapest", &[priced(0, None), priced(1, None)]), None);

    let latencies = [timed(0, Some(120)), timed(1, None), timed(2, Some(40))];
    assert_eq!(rank("fastest", &latencies), Some(vec![2, 0, 1]));
    assert_eq!(rank("fastest", &[timed(0, None), timed(1, None)]), None);
    let zero = [timed(0, None), timed(1, Some(0)), timed(2, Some(5))];
    assert_eq!(rank("fastest", &zero), Some(vec![1, 2, 0]));
    // The largest latency the record can state is still a sample: after the others, before no sample.
    let extreme = [timed(0, None), timed(1, Some(u64::MAX)), timed(2, Some(7))];
    assert_eq!(rank("fastest", &extreme), Some(vec![2, 1, 0]));

    // Free concurrency is always present: a saturated pool is still ordered, never stranded.
    let saturated = [free(0, 0), free(1, 0), free(2, 0)];
    assert_eq!(rank("least_busy", &saturated), Some(vec![0, 1, 2]));
}

/// Equal keys order by the candidate's index, and so do the demoted, whatever order the view lists them in,
/// identically on every call.
#[test]
fn ties_and_the_demoted_order_by_index_whatever_the_view_order() {
    let costs = [
        priced(4, Some(1.0)),
        priced(5, None),
        priced(1, Some(1.0)),
        priced(2, None),
        priced(3, Some(0.5)),
        priced(0, None),
    ];
    assert_eq!(rank("cheapest", &costs), Some(vec![3, 1, 4, 0, 2, 5]));
    assert_eq!(
        rank(
            "cheapest",
            &[
                priced(5, Some(3.0)),
                priced(9, Some(1.0)),
                priced(2, Some(3.0))
            ]
        ),
        Some(vec![9, 2, 5])
    );
    assert_eq!(
        rank("least_busy", &[free(2, 3), free(0, 3), free(1, 7)]),
        Some(vec![1, 0, 2])
    );
    let tied: Vec<C> = [3, 1, 2, 0]
        .into_iter()
        .map(|index| C {
            latency_ms: Some(50),
            concurrency: 4,
            ..priced(index, Some(7.0))
        })
        .collect();
    for word in ["cheapest", "fastest", "least_busy"] {
        assert_eq!(rank(word, &tied), Some(vec![0, 1, 2, 3]), "{word}");
        assert_eq!(rank(word, &tied), Some(vec![0, 1, 2, 3]), "{word} again");
    }
}

/// `usage` has no order to compute (core sends the one (principal, pool) headroom on every candidate): the
/// candidates carrying the signal, in VIEW order, then the ones without it, demoted but reachable
/// (DES-HOOK-BUFFERS r2 §4.1). A present signal is present whatever its value. No signal anywhere is `Abstain`
/// (no rate limit in play).
#[test]
fn usage_keeps_view_order_with_the_headroom_first() {
    let pool = [
        limited(0, Some(100_000)),
        limited(1, Some(900_000)),
        limited(2, None),
        limited(3, Some(500_000)),
    ];
    assert_eq!(rank("usage", &pool), Some(vec![0, 1, 3, 2]));
    // View order, not index order; a headroom of zero is still a headroom.
    let pool = [
        limited(5, None),
        limited(3, Some(0)),
        limited(1, Some(250_000)),
    ];
    assert_eq!(rank("usage", &pool), Some(vec![3, 1, 5]));
    let pool = [
        limited(4, Some(500_000)),
        limited(5, None),
        limited(1, Some(500_000)),
        limited(2, None),
        limited(3, Some(900_000)),
        limited(0, None),
    ];
    assert_eq!(rank("usage", &pool), Some(vec![4, 1, 3, 5, 2, 0]));
    assert_eq!(
        rank("usage", &[limited(0, Some(0)), limited(1, Some(0))]),
        Some(vec![0, 1])
    );
    // Both groups cross the inline boundary, with descending indices to distinguish view order.
    let n = INLINE as u32 + 3;
    let pool: Vec<_> = (0..n)
        .rev()
        .map(|i| limited(i, i.is_multiple_of(2).then_some(0)))
        .collect();
    let want: Vec<_> = (0..n)
        .rev()
        .filter(|i| i.is_multiple_of(2))
        .chain((0..n).rev().filter(|i| !i.is_multiple_of(2)))
        .collect();
    assert_eq!(rank("usage", &pool), Some(want));
    assert_eq!(rank("usage", &[limited(0, None), limited(1, None)]), None);
    // Past the inline prefix the order is replayed from the view: records that are not candidates, even
    // ones as long as a candidate head, are skipped there too.
    let n = INLINE as u32 + 4;
    let pool: Vec<_> = (0..n)
        .rev()
        .map(|i| limited(i, i.is_multiple_of(3).then_some(0)))
        .collect();
    let mut v = view(Some("usage"), &pool[..INLINE]);
    for cand in &pool[INLINE..] {
        v.put(tag::CONTENT, &[0; 2 * core::mem::size_of::<CandidateRec>()])
            .unwrap();
        v.put_text(tag::B_ID, "ignored").unwrap();
        put_candidate(&mut v, cand);
    }
    v.put(tag::CONTENT, &[0; 2 * core::mem::size_of::<CandidateRec>()])
        .unwrap();
    let want: Vec<_> = (0..n)
        .rev()
        .filter(|i| i.is_multiple_of(3))
        .chain((0..n).rev().filter(|i| !i.is_multiple_of(3)))
        .collect();
    assert_eq!(answered(&v, &plane_defaults()), Some(want));
}

/// No strategy word, a word this plugin does not claim (`weighted` included) and an empty pool are all
/// `Abstain`: no opinion, the default SWRR. Never an error.
#[test]
fn no_word_a_foreign_word_or_no_candidates_abstain() {
    let pool = [timed(0, Some(1)), c(1)];
    for word in [None, Some("weighted"), Some("nonexistent"), Some("")] {
        assert_eq!(
            answered(&view(word, &pool), &plane_defaults()),
            None,
            "{word:?}"
        );
    }
    for word in WORDS {
        assert_eq!(rank(word, &[]), None, "{word} over no candidates");
    }
}

/// The facts come before the candidates (IF §8.4), so the strategy is the word stated before the first
/// candidate; a word stated after one is not read.
#[test]
fn a_word_after_a_candidate_is_not_read() {
    let pool = [
        C {
            latency_ms: Some(9),
            ..free(0, 1)
        },
        C {
            latency_ms: Some(3),
            ..free(1, 5)
        },
        C {
            latency_ms: Some(6),
            ..free(2, 9)
        },
    ];
    let mut late = view(None, &pool);
    late.put_fact_text(S_ROUTING_POLICY, "fastest").unwrap();
    assert_eq!(answered(&late, &plane_defaults()), None);

    let mut both = view(Some("least_busy"), &pool);
    both.put_fact_text(S_ROUTING_POLICY, "fastest").unwrap();
    assert_eq!(answered(&both, &plane_defaults()), Some(vec![2, 1, 0]));

    // Before the candidates, the last word stated is the strategy.
    let mut twice = Reply::new();
    twice.put_fact_text(S_ROUTING_POLICY, "least_busy").unwrap();
    twice.put_fact_text(S_ROUTING_POLICY, "fastest").unwrap();
    for cand in &pool {
        put_candidate(&mut twice, cand);
    }
    assert_eq!(answered(&twice, &plane_defaults()), Some(vec![1, 2, 0]));

    // A word this plugin does not claim, stated last before the candidates, is the strategy: abstain, never
    // the earlier claimed word.
    let mut foreign_last = Reply::new();
    foreign_last
        .put_fact_text(S_ROUTING_POLICY, "least_busy")
        .unwrap();
    foreign_last
        .put_fact_text(S_ROUTING_POLICY, "weighted")
        .unwrap();
    for cand in &pool {
        put_candidate(&mut foreign_last, cand);
    }
    assert_eq!(answered(&foreign_last, &plane_defaults()), None);
}

/// The order a ranking must give: present keys ascending, then the absent, ties by index.
fn expected(keyed: &[(u32, Option<u64>)]) -> Option<Vec<u32>> {
    if keyed.iter().all(|(_, key)| key.is_none()) {
        return None;
    }
    let mut keyed = keyed.to_vec();
    keyed.sort_by_key(|&(index, key)| (key.is_none(), key, index));
    Some(keyed.into_iter().map(|(index, _)| index).collect())
}

/// Every signal ranking orders like its numbers, with index ties and the absent last, at sizes on both sides
/// of the stack buffer (16), over the extremes each record field can state, with indices in no order and (one
/// round in four) repeated, as a host may send them.
#[test]
fn a_pool_is_ordered_like_its_numbers_at_every_size() {
    const LATENCIES: [u64; 6] = [0, 1, 40, 41, 1 << 60, u64::MAX - 1];
    // Ascending, so a price's place in the list orders as the price does.
    const PRICES: [f64; 7] = [0.0, 5e-324, f64::MIN_POSITIVE, 0.5, 1.0, 1e300, f64::MAX];
    const FREE: [u32; 6] = [0, 1, 2, u32::MAX / 2, u32::MAX - 1, u32::MAX];
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for n in [1_u32, 2, 3, 5, 15, 16, 17, 18, 33, 64, 100] {
        for round in 0..8_u32 {
            let draws: Vec<(u32, u64)> = (0..n)
                .map(|i| {
                    let index = if round.is_multiple_of(4) {
                        i % (n / 2 + 1)
                    } else {
                        (i * 7 + round) % n
                    };
                    (index, next())
                })
                .collect();

            // One draw in seven has no latency sample.
            let latency = |r: u64| {
                (!r.is_multiple_of(7)).then(|| LATENCIES[(r >> 8) as usize % LATENCIES.len()])
            };
            let pool: Vec<C> = draws.iter().map(|&(i, r)| timed(i, latency(r))).collect();
            let keyed: Vec<_> = draws.iter().map(|&(i, r)| (i, latency(r))).collect();
            assert_eq!(
                rank("fastest", &pool),
                expected(&keyed),
                "fastest {keyed:?}"
            );

            // One draw in eight has no price on the card.
            let place = |r: u64| (r >> 8) as usize % (PRICES.len() + 1);
            let pool: Vec<C> = draws
                .iter()
                .map(|&(i, r)| priced(i, PRICES.get(place(r)).copied()))
                .collect();
            let keyed: Vec<_> = draws
                .iter()
                .map(|&(i, r)| (i, (place(r) < PRICES.len()).then(|| place(r) as u64)))
                .collect();
            assert_eq!(
                rank("cheapest", &pool),
                expected(&keyed),
                "cheapest {keyed:?}"
            );

            let slots = |r: u64| FREE[(r >> 8) as usize % FREE.len()];
            let pool: Vec<C> = draws.iter().map(|&(i, r)| free(i, slots(r))).collect();
            let keyed: Vec<_> = draws
                .iter()
                .map(|&(i, r)| (i, Some(u64::from(u32::MAX - slots(r)))))
                .collect();
            assert_eq!(
                rank("least_busy", &pool),
                expected(&keyed),
                "least_busy {keyed:?}"
            );
        }
    }
}

/// A ranked answer holds every candidate once, whether the pool is ordered on the stack or (past it) in the
/// heap buffer, and whichever word ranks it.
#[test]
fn a_ranked_answer_orders_every_candidate_once() {
    for n in [1_u32, 3, 16, 17, 40] {
        let pool: Vec<C> = (0..n)
            .map(|i| C {
                latency_ms: Some(50),
                rate_headroom_ppm: Some(i * 1000),
                concurrency: 4,
                ..priced((i * 7) % n, Some(f64::from(i) / 8.0))
            })
            .collect();
        for word in WORDS {
            let mut order = rank(word, &pool).unwrap_or_else(|| panic!("{word} over {n} prefers"));
            order.sort();
            assert_eq!(order, (0..n).collect::<Vec<_>>(), "{word} over {n}");
        }
    }
}

/// An index is the candidate's own, written as it was read: the extremes of a u32 go out whole, as u32
/// little-endian words with no padding inside the body.
#[test]
fn the_order_body_is_the_indices_as_they_were_read() {
    let pool = [free(0, 5), free(u32::MAX, 9), free(1, 1)];
    let mut out = Reply::new();
    answer(
        view(Some("least_busy"), &pool).as_bytes(),
        &plane_defaults(),
        &mut out,
    )
    .unwrap();
    let order = Records::new(out.as_bytes())
        .nth(1)
        .expect("ORDER")
        .expect("framed");
    let want: Vec<u8> = [u32::MAX, 0, 1]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    assert_eq!((order.tag, order.body), (tag::ORDER, &want[..]));
}

/// Unknown or malformed recipe data never becomes a price: a price or units that is not finite and
/// non-negative, or a total that overflows, is an unknown cost, demoted and never cheap.
#[test]
fn invalid_prices_and_units_are_unknown_costs() {
    for invalid in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -1.0] {
        let pool = [
            priced(0, Some(invalid)),
            priced(1, Some(2.0)),
            priced(2, None),
        ];
        assert_eq!(
            rank("cheapest", &pool),
            Some(vec![1, 0, 2]),
            "price {invalid}"
        );
        assert_eq!(rank("cheapest", &pool[..1]), None, "price {invalid}");

        let units = C {
            terms: vec![("work", Some(1.0), invalid)],
            ..c(0)
        };
        let pool = [units, priced(1, Some(2.0))];
        assert_eq!(rank("cheapest", &pool), Some(vec![1, 0]), "units {invalid}");
        assert_eq!(rank("cheapest", &pool[..1]), None, "units {invalid}");
    }
    let overflow = C {
        terms: vec![
            ("input", Some(f64::MAX), 1.0),
            ("output", Some(f64::MAX), 1.0),
        ],
        ..c(0)
    };
    assert_eq!(
        rank("cheapest", &[overflow, priced(1, Some(f64::MAX))]),
        Some(vec![1, 0])
    );
    // One unknown term makes the whole recipe unknown, whatever follows it.
    let mixed = C {
        terms: vec![("input", None, 1.0), ("output", Some(0.0), 1.0)],
        ..c(0)
    };
    assert_eq!(rank("cheapest", &[mixed]), None);
    // A negative-zero price or unit count is a known zero: it ties with `0.0` by index and stays ahead of
    // every positive cost (its bits would sort after them if the total kept the sign).
    let negative_zero_units = C {
        terms: vec![("work", Some(1.0), -0.0)],
        ..c(3)
    };
    assert_eq!(
        rank(
            "cheapest",
            &[
                priced(2, Some(1.0)),
                negative_zero_units,
                priced(1, Some(-0.0)),
                priced(0, Some(0.0)),
            ]
        ),
        Some(vec![0, 1, 3, 2])
    );
}

/// A candidate with no `C_COST_TERM` has no estimate: the scalar cost field is never a substitute for the
/// recipe, with or without overrides, and a known recipe stays ahead of a missing one.
#[test]
fn a_missing_recipe_is_unknown_and_the_scalar_cost_is_never_used() {
    let scalar = |index, micros| C {
        scalar_micros: Some(micros),
        ..c(index)
    };
    let pool = [scalar(0, 1), scalar(1, 9)];
    assert_eq!(rank("cheapest", &pool), None);
    let overrides = BTreeMap::from([("work".to_owned(), 0.0)]);
    assert_eq!(answered(&view(Some("cheapest"), &pool), &overrides), None);
    assert_eq!(
        rank("cheapest", &[scalar(0, 1), priced(1, Some(9.0))]),
        Some(vec![1, 0])
    );
}

/// A live per-class override replaces the plane's expected units for that class only, for `cheapest` only.
#[test]
fn expected_units_overrides_replace_the_plane_units_by_class() {
    let two_terms = |index, input: f64, output: f64| C {
        terms: vec![("input", Some(input), 10.0), ("output", Some(output), 1.0)],
        ..c(index)
    };
    // Plane defaults: 1*10 + 5*1 = 15 against 2*10 + 1*1 = 21.
    let pool = [two_terms(0, 1.0, 5.0), two_terms(1, 2.0, 1.0)];
    let cheapest = view(Some("cheapest"), &pool);
    assert_eq!(answered(&cheapest, &plane_defaults()), Some(vec![0, 1]));
    // Two output units keep input at ten: 20 against 22. One input unit would give 11 against 4.
    let two_output_units = BTreeMap::from([("output".to_owned(), 2.0)]);
    assert_eq!(answered(&cheapest, &two_output_units), Some(vec![0, 1]));
    // Output-heavy traffic: 10 + 5*100 = 510 against 20 + 100 = 120.
    let heavy = BTreeMap::from([("output".to_owned(), 100.0)]);
    assert_eq!(answered(&cheapest, &heavy), Some(vec![1, 0]));
    // An override of zero units is a real override: 0 + 5 against 0 + 1.
    let no_input = BTreeMap::from([("input".to_owned(), 0.0)]);
    assert_eq!(answered(&cheapest, &no_input), Some(vec![1, 0]));
    // The other words ignore it.
    assert_eq!(
        answered(&view(Some("least_busy"), &pool), &heavy),
        Some(vec![0, 1])
    );
}

/// Every term contributes to the estimate, including repeats of the same billed class.
#[test]
fn duplicate_cost_terms_each_use_the_class_override() {
    let pool = [
        C {
            terms: vec![("work", Some(2.0), 5.0), ("work", Some(3.0), 4.0)],
            ..c(0)
        },
        C {
            terms: vec![("other", Some(13.0), 1.0)],
            ..c(1)
        },
    ];
    let cheapest = view(Some("cheapest"), &pool);
    // The work terms cost 22 together. Either would cost less than 13 on its own.
    assert_eq!(answered(&cheapest, &plane_defaults()), Some(vec![1, 0]));
    // The override lowers the total to 10. Changing either term alone would still cost 16.
    let overrides = BTreeMap::from([("work".to_owned(), 2.0)]);
    assert_eq!(answered(&cheapest, &overrides), Some(vec![0, 1]));
}

fn assert_view_refused(view: &[u8]) {
    let mut out = Reply::new();
    let fail = answer(view, &plane_defaults(), &mut out).expect_err("malformed view is refused");
    assert_eq!((fail.status(), fail.code()), (Status::REFUSED, R_INVALID));
    assert_eq!(out.len(), 0, "nothing was answered");
}

/// The facts before the candidates and the records the hook does not read (budgets, the content document) are
/// skipped; a truncated frame is refused, never ranked from half a record, and nothing is written.
#[test]
fn foreign_records_are_skipped_and_a_malformed_view_is_refused() {
    let pool = [timed(0, Some(9)), timed(1, Some(3))];
    let mut v = view(Some("fastest"), &pool);
    v.put_text(tag::B_ID, "ignored").unwrap();
    v.put(tag::CONTENT, b"[]").unwrap();
    assert_eq!(answered(&v, &plane_defaults()), Some(vec![1, 0]));

    let bytes = view(Some("fastest"), &pool);
    let cut = &bytes.as_bytes()[..bytes.len() - 3];
    assert_view_refused(cut);
}

/// Every candidate is validated whichever strategy ranks, and with none: a tail that is not nested records, a
/// cost term too short to read, a class or a strategy word that is not UTF-8 are all refused, with nothing
/// written.
#[test]
fn a_malformed_candidate_or_word_is_refused_whatever_the_strategy() {
    let term = CostTermRec {
        price_per_unit: 1.0,
        expected_units: 1.0,
        flags: 0,
        _r: 0,
    };
    for word in WORDS.into_iter().map(Some).chain([None]) {
        // Three bytes are not a record head.
        let mut v = view(word, &[timed(0, Some(1))]);
        v.put_pod_tail(tag::CANDIDATE, &rec(1), &[1, 2, 3]).unwrap();
        assert_view_refused(v.as_bytes());

        let mut tail = Reply::new();
        tail.put(tag::C_COST_TERM, &[0; 8]).unwrap();
        let mut v = view(word, &[timed(0, Some(1))]);
        v.put_pod_tail(tag::CANDIDATE, &rec(1), tail.as_bytes())
            .unwrap();
        assert_view_refused(v.as_bytes());

        let mut tail = Reply::new();
        tail.put_pod_tail(tag::C_COST_TERM, &term, &[0xff]).unwrap();
        let mut v = view(word, &[timed(0, Some(1))]);
        v.put_pod_tail(tag::CANDIDATE, &rec(1), tail.as_bytes())
            .unwrap();
        assert_view_refused(v.as_bytes());
    }
    let policy = FactTextRec {
        key: S_ROUTING_POLICY,
        _r: 0,
    };
    let mut v = Reply::new();
    v.put_pod_tail(FACT_TEXT, &policy, &[0xff]).unwrap();
    put_candidate(&mut v, &timed(0, Some(1)));
    assert_view_refused(v.as_bytes());
    // After a candidate the word is not read, but it is still validated.
    let mut v = view(Some("fastest"), &[timed(0, Some(1))]);
    v.put_pod_tail(FACT_TEXT, &policy, &[0xff]).unwrap();
    assert_view_refused(v.as_bytes());
}

mod allocation {
    //! The request path borrows the view (DES-HOOK-BUFFERS §3): deciding a POINT_ROUTE allocates nothing
    //! up to the inline ranking size, and above it only the one key buffer the ranking orders in.

    use busbar_plugin_test::Watch;

    use super::*;

    #[global_allocator]
    static WATCH: Watch = Watch::new();

    /// `n` candidates carrying every signal and a two-term cost recipe.
    fn pool(n: u32) -> Vec<C> {
        (0..n)
            .map(|i| C {
                latency_ms: Some(u64::from(n - i)),
                rate_headroom_ppm: Some(i * 1000),
                concurrency: i,
                terms: vec![
                    ("work", Some(f64::from(n - i)), 1.0),
                    ("cache", Some(1.0), 2.0),
                ],
                ..c(i)
            })
            .collect()
    }

    /// The blocks this thread allocates while answering a view of `n` candidates ranked by `word`.
    fn allocs(word: &str, n: u32) -> usize {
        let view = view(Some(word), &pool(n));
        let units = BTreeMap::from([("cache".to_owned(), 3.0)]);
        let mut out = Reply::with_capacity(4096);
        WATCH
            .armed_here(b"", || {
                answer(view.as_bytes(), &units, &mut out).expect("a well-formed view answers");
            })
            .allocs
    }

    #[test]
    fn a_view_up_to_the_inline_size_is_decided_without_allocating() {
        for word in WORDS {
            for n in [0, 1, 16] {
                assert_eq!(allocs(word, n), 0, "{word} with {n} candidates");
            }
        }
    }

    #[test]
    fn a_larger_view_allocates_only_the_key_buffer() {
        for word in ["cheapest", "fastest", "least_busy"] {
            for n in [17, 64] {
                assert_eq!(allocs(word, n), 1, "{word} with {n} candidates");
            }
        }
    }

    /// `usage` has no order to compute (DES-HOOK-BUFFERS r2 §4.1): no key buffer at any size.
    #[test]
    fn usage_never_allocates() {
        for n in [0, 1, 16, 17, 64] {
            assert_eq!(allocs("usage", n), 0, "{n} candidates");
        }
    }
}
