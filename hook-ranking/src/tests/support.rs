// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The rankings as the tests state them: candidates written out as values, and an answer read back as an
//! owned index list. The request path ranks borrowed view records ([`ViewCandidate`]); the tests rank these
//! values through the same [`Signals`] and the same ordering, and read the same [`Order`].

use super::*;

/// One routing candidate as a test states it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate<'a> {
    pub(crate) idx: usize,
    pub(crate) latency_ms: Option<f64>,
    pub(crate) rate_headroom: Option<f64>,
    pub(crate) available_concurrency: usize,
    pub(crate) terms: Vec<Term<'a>>,
}

impl Signals for &Candidate<'_> {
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
        estimated_cost(self.terms.iter().cloned(), expected_units)
    }
}

/// An answer read back: no opinion, or the candidate indices, best first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Verdict {
    Abstain,
    Prefer(Vec<usize>),
}

impl Verdict {
    /// The answer `order` gives over `candidates`, read back as [`write_order`] writes it.
    fn of(order: &Order, candidates: &[Candidate<'_>]) -> Self {
        match order.indices(candidates.iter()) {
            None => Self::Abstain,
            Some(indices) => Self::Prefer(indices.collect()),
        }
    }
}

/// [`order_word`] over stated candidates.
pub(crate) fn rank_word(
    word: &str,
    candidates: &[Candidate<'_>],
    expected_units: &BTreeMap<String, f64>,
) -> Option<Verdict> {
    let order = order_word(word, candidates.iter(), expected_units)?;
    Some(Verdict::of(&order, candidates))
}

/// [`order_by`] over stated candidates.
pub(crate) fn rank_by(
    candidates: &[Candidate<'_>],
    key: impl Fn(&Candidate<'_>) -> Option<f64>,
) -> Verdict {
    let order = order_by(candidates.iter(), |c: &&Candidate<'_>| key(c));
    Verdict::of(&order, candidates)
}

/// [`write_abstain`] or [`write_prefer`] for a stated answer.
pub(crate) fn write(w: &mut impl Writer, verdict: &Verdict) -> Result<(), Full> {
    match verdict {
        Verdict::Abstain => write_abstain(w),
        Verdict::Prefer(order) => write_prefer(w, order.iter().copied()),
    }
}
