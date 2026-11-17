// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The wire: a POINT_ROUTE view built the way core builds it (IF §8.4: the facts, then `CANDIDATE*` with their
//! nested tails) is decoded, ranked by its `S_ROUTING_POLICY` word and answered as `VERDICT` + `ORDER`. Views
//! are written with the SDK's own `Reply` writer, so the records are the real ones.

use super::*;
use busbar_plugin_abi::hook::{
    tag, CandidateRec, CostTermRec, COST_UNPRICED, C_HAS_COST, C_HAS_LATENCY, C_HAS_RATE_HEADROOM,
    S_POOL, S_ROUTING_POLICY, VERB_ABSTAIN, VERB_PREFER,
};
use busbar_plugin_abi::records::{Records, Reply, Writer};

/// One candidate as a test states it.
struct C {
    index: u32,
    latency_ms: Option<u64>,
    rate_headroom_ppm: Option<u32>,
    concurrency: u32,
    /// (class, price, expected units); a `None` price is `COST_UNPRICED`.
    terms: Vec<(&'static str, Option<f64>, f64)>,
}

fn c(index: u32) -> C {
    C {
        index,
        latency_ms: None,
        rate_headroom_ppm: None,
        concurrency: 1,
        terms: Vec::new(),
    }
}

/// A view: `S_POOL`, then `S_ROUTING_POLICY` when a word is given, then the candidates, as core orders them.
fn view(word: Option<&str>, candidates: &[C]) -> Reply {
    let mut v = Reply::new();
    v.put_fact_text(S_POOL, "pool").unwrap();
    if let Some(word) = word {
        v.put_fact_text(S_ROUTING_POLICY, word).unwrap();
    }
    for cand in candidates {
        let mut flags = 0;
        if cand.latency_ms.is_some() {
            flags |= C_HAS_LATENCY;
        }
        if cand.rate_headroom_ppm.is_some() {
            flags |= C_HAS_RATE_HEADROOM;
        }
        if !cand.terms.is_empty() {
            flags |= C_HAS_COST;
        }
        let rec = CandidateRec {
            index: cand.index,
            flags,
            context_max: 0,
            cost_per_mtok_micros: 0,
            latency_ms: cand.latency_ms.unwrap_or(0),
            budget_remaining_micros: 0,
            error_rate_ppm: 0,
            breaker: 0,
            rate_headroom_ppm: cand.rate_headroom_ppm.unwrap_or(0),
            _r: 0,
            weight: 1,
            available_concurrency: cand.concurrency,
        };
        let mut tail = Reply::new();
        tail.put_text(tag::C_MODEL, "m").unwrap();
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
        v.put_pod_tail(tag::CANDIDATE, &rec, tail.as_bytes())
            .unwrap();
    }
    v
}

/// The answer's `(verb, order)`.
fn answered(view: &Reply, units: &BTreeMap<String, f64>) -> (u32, Vec<u32>) {
    let mut out = Reply::new();
    answer(view.as_bytes(), units, &mut out).expect("a well-formed view answers");
    let mut recs = Records::new(out.as_bytes());
    let verdict = recs.next().expect("a VERDICT").expect("framed");
    assert_eq!(verdict.tag, tag::VERDICT, "VERDICT is first");
    let head: busbar_plugin_abi::hook::Verdict = verdict.pod().expect("a Verdict pod");
    assert_eq!(head.reject_status, 0);
    let order = recs.next().map(|r| {
        let r = r.expect("framed");
        assert_eq!(r.tag, tag::ORDER);
        r.body
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect::<Vec<_>>()
    });
    assert!(recs.next().is_none(), "nothing follows ORDER");
    (head.verb, order.unwrap_or_default())
}

fn plane_defaults() -> BTreeMap<String, f64> {
    BTreeMap::new()
}

#[test]
fn preference_encodes_boundary_indices_without_padding_in_the_order_body() {
    for indices in [
        vec![],
        vec![u32::MAX as usize],
        vec![0, u32::MAX as usize, 1],
    ] {
        let mut out = Reply::new();
        write(&mut out, &Verdict::Prefer(indices.clone())).unwrap();
        let mut records = Records::new(out.as_bytes());
        let verdict = records.next().unwrap().unwrap();
        assert_eq!(verdict.tag, tag::VERDICT);
        let verdict: busbar_plugin_abi::hook::Verdict = verdict.pod().unwrap();
        assert_eq!((verdict.verb, verdict.reject_status), (VERB_PREFER, 0));
        let order = records.next().unwrap().unwrap();
        assert_eq!(order.tag, tag::ORDER);
        let expected: Vec<u8> = indices
            .iter()
            .flat_map(|i| (*i as u32).to_le_bytes())
            .collect();
        assert_eq!(order.body, expected);
        assert!(records.next().is_none());
        assert_eq!(out.as_bytes().len() % 8, 0);
    }
}

#[cfg(target_pointer_width = "64")]
#[test]
fn an_out_of_range_index_is_refused_before_any_verdict_is_written() {
    let mut out = Reply::new();
    out.put_text(0x1234, "earlier record").unwrap();
    let before = out.as_bytes().to_vec();
    let invalid = (u32::MAX as usize) + 1;
    assert!(write(&mut out, &Verdict::Prefer(vec![0, invalid])).is_err());
    assert_eq!(out.as_bytes(), before);
}

/// Every word ranks the view's candidates through the wire, with `C_HAS_*` bits deciding what is a sample.
#[test]
fn every_word_ranks_a_view_through_the_wire() {
    let mut pool = vec![c(0), c(1), c(2)];
    pool[0].latency_ms = Some(120);
    pool[1].latency_ms = Some(40);
    pool[2].latency_ms = Some(80);
    pool[0].rate_headroom_ppm = Some(100_000);
    pool[1].rate_headroom_ppm = Some(900_000);
    pool[2].rate_headroom_ppm = None;
    pool[0].concurrency = 2;
    pool[1].concurrency = 9;
    pool[2].concurrency = 5;
    pool[0].terms = vec![("work", Some(15.0), 1.0)];
    pool[1].terms = vec![("work", Some(3.0), 1.0)];
    pool[2].terms = vec![("work", None, 1.0)];
    for (word, want) in [
        ("cheapest", vec![1, 0, 2]),
        ("fastest", vec![1, 2, 0]),
        ("least_busy", vec![1, 2, 0]),
        ("usage", vec![0, 1, 2]),
    ] {
        assert_eq!(
            answered(&view(Some(word), &pool), &plane_defaults()),
            (VERB_PREFER, want),
            "{word}"
        );
    }
}

/// A latency of zero with the bit clear is NO SAMPLE, not the fastest: the member is demoted, never ranked first.
#[test]
fn a_clear_presence_bit_is_no_sample_not_zero() {
    let mut pool = vec![c(0), c(1)];
    pool[0].latency_ms = None;
    pool[1].latency_ms = Some(500);
    assert_eq!(
        answered(&view(Some("fastest"), &pool), &plane_defaults()),
        (VERB_PREFER, vec![1, 0])
    );
    pool[1].latency_ms = None;
    assert_eq!(
        answered(&view(Some("fastest"), &pool), &plane_defaults()),
        (VERB_ABSTAIN, vec![]),
        "no sample anywhere: no opinion"
    );
}

/// Order entries are the candidates' own `index`, in the answer's order, whatever order they arrived in.
#[test]
fn the_order_names_candidate_indices() {
    let mut pool = vec![c(7), c(3), c(5)];
    pool[0].concurrency = 1;
    pool[1].concurrency = 4;
    pool[2].concurrency = 4;
    assert_eq!(
        answered(&view(Some("least_busy"), &pool), &plane_defaults()),
        (VERB_PREFER, vec![3, 5, 7])
    );
}

/// No strategy word, a word this plugin does not claim (`weighted` included) and an empty pool are all
/// `Abstain`: no opinion, the default SWRR. Never an error.
#[test]
fn no_word_a_foreign_word_or_no_candidates_abstain() {
    let mut pool = vec![c(0), c(1)];
    pool[0].latency_ms = Some(1);
    for word in [None, Some("weighted"), Some("nonexistent"), Some("")] {
        assert_eq!(
            answered(&view(word, &pool), &plane_defaults()),
            (VERB_ABSTAIN, vec![]),
            "{word:?}"
        );
    }
    for word in WORDS {
        assert_eq!(
            answered(&view(Some(word), &[]), &plane_defaults()),
            (VERB_ABSTAIN, vec![]),
            "{word} over no candidates"
        );
    }
}

/// The live `expected_units` overrides reach `cheapest` through the wire, by class.
#[test]
fn expected_units_overrides_apply_to_cheapest() {
    let mut pool = vec![c(0), c(1)];
    pool[0].terms = vec![("input", Some(1.0), 10.0), ("output", Some(5.0), 1.0)];
    pool[1].terms = vec![("input", Some(2.0), 10.0), ("output", Some(1.0), 1.0)];
    let v = view(Some("cheapest"), &pool);
    assert_eq!(
        answered(&v, &plane_defaults()),
        (VERB_PREFER, vec![0, 1]),
        "15 against 21"
    );
    let heavy = BTreeMap::from([("output".to_owned(), 100.0)]);
    assert_eq!(
        answered(&v, &heavy),
        (VERB_PREFER, vec![1, 0]),
        "510 against 120"
    );
}

/// A candidate with no `C_COST_TERM` (no recipe) is an unknown cost: demoted behind a priced one, and a pool
/// with no priced member abstains. The unpriced term is demoted the same way.
#[test]
fn unpriced_and_missing_recipes_are_unknown_costs() {
    let mut pool = vec![c(0), c(1), c(2)];
    pool[0].terms = Vec::new();
    pool[1].terms = vec![("work", None, 1.0)];
    pool[2].terms = vec![("work", Some(9.0), 1.0)];
    assert_eq!(
        answered(&view(Some("cheapest"), &pool), &plane_defaults()),
        (VERB_PREFER, vec![2, 0, 1])
    );
    assert_eq!(
        answered(&view(Some("cheapest"), &pool[..2]), &plane_defaults()),
        (VERB_ABSTAIN, vec![])
    );
}

/// The facts before the candidates and the records the hook does not read (budgets, the conversation) are
/// skipped; a truncated frame is refused, never ranked from half a record.
#[test]
fn foreign_records_are_skipped_and_a_malformed_view_is_refused() {
    let mut pool = vec![c(0), c(1)];
    pool[0].latency_ms = Some(9);
    pool[1].latency_ms = Some(3);
    let mut v = view(Some("fastest"), &pool);
    v.put_text(tag::B_ID, "ignored").unwrap();
    v.put(busbar_plugin_abi::records::tag::CONVERSATION, b"[]")
        .unwrap();
    assert_eq!(answered(&v, &plane_defaults()), (VERB_PREFER, vec![1, 0]));

    let bytes = view(Some("fastest"), &pool);
    let cut = &bytes.as_bytes()[..bytes.len() - 3];
    let mut out = Reply::new();
    assert!(answer(cut, &plane_defaults(), &mut out).is_err());
    assert_eq!(out.len(), 0, "nothing was answered");
}

/// A candidate tail that is not valid nested records is refused the same way.
#[test]
fn a_malformed_candidate_tail_is_refused() {
    let rec = CandidateRec {
        index: 0,
        flags: 0,
        context_max: 0,
        cost_per_mtok_micros: 0,
        latency_ms: 0,
        budget_remaining_micros: 0,
        error_rate_ppm: 0,
        breaker: 0,
        rate_headroom_ppm: 0,
        _r: 0,
        weight: 1,
        available_concurrency: 1,
    };
    let mut v = Reply::new();
    v.put_fact_text(S_ROUTING_POLICY, "least_busy").unwrap();
    // Three bytes are not a record head.
    v.put_pod_tail(tag::CANDIDATE, &rec, &[1, 2, 3]).unwrap();
    let mut out = Reply::new();
    assert!(answer(v.as_bytes(), &plane_defaults(), &mut out).is_err());
}

mod allocation {
    //! The request path borrows the view (DES-HOOK-BUFFERS §3): deciding a POINT_ROUTE allocates nothing
    //! up to the inline ranking size, and above it only the one key buffer the ranking orders.

    use busbar_plugin_test::Watch;

    use super::*;

    #[global_allocator]
    static WATCH: Watch = Watch::new();

    /// `n` candidates carrying every signal and a two-term cost recipe.
    fn pool(n: u32) -> Vec<C> {
        (0..n)
            .map(|i| {
                let mut cand = c(i);
                cand.latency_ms = Some(u64::from(n - i));
                cand.rate_headroom_ppm = Some(i * 1000);
                cand.concurrency = i;
                cand.terms = vec![
                    ("work", Some(f64::from(n - i)), 1.0),
                    ("cache", Some(1.0), 2.0),
                ];
                cand
            })
            .collect()
    }

    /// The blocks this thread allocates while answering a view of `n` candidates ranked by `word`.
    fn allocs(word: &str, n: u32) -> usize {
        let view = view(Some(word), &pool(n));
        let units = plane_defaults();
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
            assert_eq!(allocs(word, 17), 1, "{word}");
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
