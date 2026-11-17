// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! Ranking ties resolve by the candidate's stable `idx`, using `f64_key` and `ordered` in
//! `hook-ranking/src/rank.rs`. Non-monotone input indices distinguish this from preserving input order. Both
//! full and partial ties are checked through `rank_word`, the ranking entry point.

use super::{rank_word, Candidate, Term, Verdict};
use std::collections::BTreeMap;

fn cost(price: Option<f64>) -> Vec<Term<'static>> {
    vec![Term {
        class: "work",
        price_per_unit: price,
        expected_units: 1.0,
    }]
}

fn cand_tied(idx: usize, rate: Option<f64>) -> Candidate<'static> {
    Candidate {
        idx,
        latency_ms: Some(50.0),
        rate_headroom: rate,
        available_concurrency: 4,
        terms: cost(Some(7.0)),
    }
}

fn rank(name: &str, candidates: &[Candidate<'_>]) -> Option<Verdict> {
    rank_word(name, candidates, &BTreeMap::new())
}

/// For every word that orders on a signal (cheapest, fastest, least_busy), a full tie on the primary
/// key must resolve to idx-ascending order, identically on every call. (`usage` has no order to
/// compute: DES-HOOK-BUFFERS r2 §4.1.)
#[test]
fn ranking_is_deterministic_under_full_ties_across_all_signal_words() {
    let cands = [
        cand_tied(3, Some(0.5)),
        cand_tied(1, Some(0.5)),
        cand_tied(2, Some(0.5)),
        cand_tied(0, Some(0.5)),
    ];
    let expected = Verdict::Prefer(vec![0, 1, 2, 3]);

    for name in ["cheapest", "fastest", "least_busy"] {
        let decision =
            rank(name, &cands).unwrap_or_else(|| panic!("{name} must be a known strategy"));
        assert_eq!(
            decision, expected,
            "{name} must break a full tie by ascending idx"
        );
        // Identical on every call.
        assert_eq!(rank(name, &cands).unwrap(), expected, "{name}, second call");
    }
}

/// A partial tie (some candidates share the primary key, one does not) still resolves the tied subgroup by
/// idx-ascending, with the untied member ranked by its own key as usual. This pins the tiebreak rule precisely
/// (idx, not e.g. insertion-reversed or hash-order) rather than merely "some order that happens to be stable
/// in one process".
#[test]
fn partial_tie_group_is_ordered_by_idx_within_the_group() {
    let cands = [
        Candidate {
            terms: cost(Some(3.0)),
            ..cand_tied(5, None)
        },
        Candidate {
            terms: cost(Some(1.0)),
            ..cand_tied(9, None)
        },
        Candidate {
            terms: cost(Some(3.0)),
            ..cand_tied(2, None)
        },
    ];
    assert_eq!(
        rank("cheapest", &cands).unwrap(),
        Verdict::Prefer(vec![9, 2, 5])
    );
}

/// A pool whose every signal is absent abstains for the words that read an optional signal; the always
/// present `least_busy` still ranks.
#[test]
fn all_absent_signals_abstain() {
    let cands = [
        Candidate {
            terms: cost(None),
            latency_ms: None,
            ..cand_tied(9, None)
        },
        Candidate {
            terms: cost(None),
            latency_ms: None,
            ..cand_tied(2, None)
        },
    ];
    for name in ["cheapest", "fastest", "usage"] {
        assert_eq!(rank(name, &cands), Some(Verdict::Abstain), "{name}");
    }
    assert_eq!(
        rank("least_busy", &cands),
        Some(Verdict::Prefer(vec![2, 9]))
    );
}

/// A candidate with no recipe at all (no `C_COST_TERM`) is an unknown cost, so a pool of them abstains.
#[test]
fn a_pool_without_recipes_abstains_for_cheapest() {
    let cands = [
        Candidate {
            terms: Vec::new(),
            ..cand_tied(9, None)
        },
        Candidate {
            terms: Vec::new(),
            ..cand_tied(2, None)
        },
    ];
    assert_eq!(rank("cheapest", &cands), Some(Verdict::Abstain));
}

/// A ranked answer holds every candidate once, whether the pool is ordered in the stack buffer or (past it)
/// in the heap buffer the verdict then reuses.
#[test]
fn a_ranked_answer_orders_every_candidate_once() {
    for n in [1, 3, 16, 17, 40] {
        let pool: Vec<_> = (0..n)
            .map(|i| Candidate {
                terms: cost(Some(i as f64 / 8.0)),
                ..cand_tied((i * 7) % n, Some(i as f64 / 64.0))
            })
            .collect();
        for name in ["cheapest", "fastest", "least_busy", "usage"] {
            let Some(Verdict::Prefer(mut order)) = rank(name, &pool) else {
                panic!("{name} over {n} candidates must prefer an order");
            };
            assert_eq!(order.len(), n, "{name} over {n} candidates");
            order.sort();
            order.dedup();
            assert_eq!(order.len(), n, "{name} repeated a candidate over {n}");
        }
    }
}
