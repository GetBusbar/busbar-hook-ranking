// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The plugin's wire, byte for byte: the golden transcript (`wire_golden.txt`) of every crossing core makes into this
//! image (describe, check, open under valid, legacy-shaped and refused settings, every `on` over typical, empty and
//! malformed views at every point) was recorded from the image before its port to the typed interface, and the image
//! must answer exactly it. A changed byte fails here with the transcript.

mod golden;

use busbar_plugin_sdk::hook::{
    self as wire, tag, CandidateRec, CostTermRec, COST_UNPRICED, C_HAS_LATENCY, C_HAS_RATE_HEADROOM,
};
use busbar_plugin_sdk::records::tag::{FACT_TEXT, TEXT};
use busbar_plugin_sdk::records::{Reply, Writer};

/// One candidate: its index, latency, rate headroom, free concurrency and cost terms (class, price, units).
fn candidate(
    v: &mut Reply,
    index: u32,
    latency: Option<u64>,
    headroom: Option<u32>,
    concurrency: u32,
    terms: &[(&[u8], Option<f64>, f64)],
) {
    let mut flags = 0;
    if latency.is_some() {
        flags |= C_HAS_LATENCY;
    }
    if headroom.is_some() {
        flags |= C_HAS_RATE_HEADROOM;
    }
    let head = CandidateRec {
        index,
        flags,
        latency_ms: latency.unwrap_or(0),
        budget_remaining_micros: 0,
        error_rate_ppm: 0,
        breaker: 0,
        rate_headroom_ppm: headroom.unwrap_or(0),
        latency_p95_ms: 0,
        weight: 1,
        available_concurrency: concurrency,
    };
    let mut tail = Reply::new();
    tail.put_text(tag::C_MEMBER, "m").unwrap();
    tail.put_text(tag::C_PROVIDER, "p").unwrap();
    tail.put_text(tag::C_TIER, "t").unwrap();
    tail.put_text(tag::C_TAG, "fast").unwrap();
    tail.put_pair(tag::C_TAG_PAIR, "region", b"eu").unwrap();
    for (class, price, units) in terms {
        let term = CostTermRec {
            price_per_unit: price.unwrap_or(f64::NAN),
            expected_units: *units,
            flags: if price.is_none() { COST_UNPRICED } else { 0 },
            _r: 0,
        };
        tail.put_pod_tail(tag::C_COST_TERM, &term, class).unwrap();
    }
    v.put_pod_tail(tag::CANDIDATE, &head, tail.as_bytes())
        .unwrap();
}

/// A view: a group fact, the word (when given), then the candidates.
fn view(word: Option<&str>, build: impl FnOnce(&mut Reply)) -> Vec<u8> {
    let mut v = Reply::new();
    v.put_fact_text(wire::S_GROUP, "g").unwrap();
    v.put_fact(wire::S_ATTEMPT, 1).unwrap();
    if let Some(word) = word {
        v.put_fact_text(wire::S_ROUTING_POLICY, word).unwrap();
    }
    build(&mut v);
    v.as_bytes().to_vec()
}

const W: &[u8] = b"work";

/// Every shape of view the plugin is called with.
fn views() -> Vec<(u32, Vec<u8>)> {
    let mixed = |v: &mut Reply| {
        candidate(v, 0, Some(120), Some(100_000), 2, &[(W, Some(15.0), 1.0)]);
        candidate(v, 1, Some(40), None, 5, &[(W, Some(3.0), 1.0)]);
        candidate(v, 2, Some(80), Some(900_000), 9, &[(W, None, 1.0)]);
        candidate(v, 3, None, None, 0, &[]);
    };
    let mut out = Vec::new();
    for word in ["cheapest", "fastest", "least_busy", "usage"] {
        out.push((wire::POINT_ROUTE, view(Some(word), mixed)));
    }
    out.push((wire::POINT_ROUTE, view(Some("weighted"), mixed)));
    out.push((wire::POINT_ROUTE, view(Some(""), mixed)));
    out.push((wire::POINT_ROUTE, view(None, mixed)));
    for word in ["cheapest", "fastest", "least_busy", "usage"] {
        out.push((wire::POINT_ROUTE, view(Some(word), |_| {})));
    }
    // Nothing carries the signal: abstain.
    out.push((
        wire::POINT_ROUTE,
        view(Some("cheapest"), |v| {
            candidate(v, 0, None, None, 1, &[(W, None, 1.0)]);
            candidate(v, 1, None, None, 1, &[]);
        }),
    ));
    out.push((
        wire::POINT_ROUTE,
        view(Some("fastest"), |v| {
            candidate(v, 0, None, None, 1, &[]);
        }),
    ));
    out.push((
        wire::POINT_ROUTE,
        view(Some("usage"), |v| {
            candidate(v, 0, None, None, 1, &[]);
        }),
    ));
    // Classes with an override, several terms, odd prices and units.
    out.push((
        wire::POINT_ROUTE,
        view(Some("cheapest"), |v| {
            candidate(
                v,
                4,
                None,
                None,
                1,
                &[
                    (&b"input"[..], Some(1.0), 10.0),
                    (&b"output"[..], Some(2.0), 5.0),
                ],
            );
            candidate(v, 2, None, None, 1, &[(W, Some(0.5), 100.0)]);
            candidate(v, 9, None, None, 1, &[(W, Some(-1.0), 1.0)]);
            candidate(v, 7, None, None, 1, &[(W, Some(f64::INFINITY), 1.0)]);
            candidate(v, 6, None, None, 1, &[(W, Some(1.0), f64::NAN)]);
            candidate(v, 5, None, None, 1, &[(W, Some(1.0), -2.0)]);
            candidate(v, 3, None, None, 1, &[(W, Some(0.0), 0.0)]);
        }),
    ));
    // Ties, extremes, and a pool past the stack's inline room (16) for every word.
    out.push((
        wire::POINT_ROUTE,
        view(Some("fastest"), |v| {
            candidate(v, 3, Some(u64::MAX), None, 1, &[]);
            candidate(v, 1, Some(0), None, 1, &[]);
            candidate(v, 2, Some(0), None, 1, &[]);
            candidate(v, 0, None, None, 1, &[]);
        }),
    ));
    for word in ["cheapest", "fastest", "least_busy", "usage"] {
        for n in [16_u32, 17, 40] {
            out.push((
                wire::POINT_ROUTE,
                view(Some(word), |v| {
                    for i in (0..n).rev() {
                        candidate(
                            v,
                            i,
                            (i % 3 != 0).then_some(u64::from(100 - i)),
                            (i % 2 == 0).then_some(i),
                            i % 5,
                            &[(W, (i % 4 != 0).then_some(f64::from(i % 7)), 1.0)],
                        );
                    }
                }),
            ));
        }
    }
    // The word after a candidate is not read; a second word before any candidate wins.
    out.push((
        wire::POINT_ROUTE,
        view(Some("fastest"), |v| {
            v.put_fact_text(wire::S_ROUTING_POLICY, "cheapest").unwrap();
            candidate(v, 0, Some(3), None, 1, &[(W, Some(1.0), 1.0)]);
            candidate(v, 1, Some(9), None, 1, &[(W, Some(0.5), 1.0)]);
            v.put_fact_text(wire::S_ROUTING_POLICY, "least_busy")
                .unwrap();
        }),
    ));
    // Other records between: a budget, a field, content, an unknown record.
    out.push((
        wire::POINT_ROUTE,
        view(Some("fastest"), |v| {
            v.put_pair(tag::P_FIELD, "tool_count", b"0").unwrap();
            v.put(tag::CONTENT, br#"{"q":1}"#).unwrap();
            candidate(v, 1, Some(9), None, 1, &[]);
            v.put(TEXT, b"unrelated").unwrap();
            candidate(v, 0, Some(3), None, 1, &[]);
        }),
    ));
    // The other points answer abstain; an unknown point too.
    for point in [wire::POINT_REWRITE, wire::POINT_NOTIFY, 9] {
        out.push((point, view(Some("fastest"), mixed)));
        out.push((point, Vec::new()));
    }
    // Malformed: a truncated view, a bad word, a bad nested tail, a bad cost class, a short head.
    let good = view(Some("fastest"), mixed);
    out.push((wire::POINT_ROUTE, good[..good.len() - 3].to_vec()));
    out.push((wire::POINT_ROUTE, good[..5].to_vec()));
    out.push((wire::POINT_ROUTE, vec![1, 2, 3]));
    let mut bad_word = Reply::new();
    bad_word.put(FACT_TEXT, &[0xff; 16]).unwrap();
    out.push((wire::POINT_ROUTE, bad_word.as_bytes().to_vec()));
    out.push((
        wire::POINT_ROUTE,
        view(Some("cheapest"), |v| {
            candidate(v, 0, None, None, 1, &[(&[0xff, 0xfe][..], Some(1.0), 1.0)]);
        }),
    ));
    out.push((
        wire::POINT_ROUTE,
        view(Some("fastest"), |v| {
            let head = CandidateRec {
                index: 0,
                flags: 0,
                latency_ms: 0,
                budget_remaining_micros: 0,
                error_rate_ppm: 0,
                breaker: 0,
                rate_headroom_ppm: 0,
                latency_p95_ms: 0,
                weight: 1,
                available_concurrency: 1,
            };
            v.put_pod_tail(tag::CANDIDATE, &head, &[1, 2, 3, 4, 5, 6, 7])
                .unwrap();
        }),
    ));
    out.push((
        wire::POINT_ROUTE,
        view(Some("usage"), |v| {
            v.put(tag::CANDIDATE, &[0; 4]).unwrap();
        }),
    ));
    out.push((
        wire::POINT_ROUTE,
        view(Some("fastest"), |v| {
            let mut tail = Reply::new();
            tail.put_text(tag::C_MEMBER, "ok").unwrap();
            tail.put(tag::C_PROVIDER, b"p").unwrap();
            let mut tail = tail.as_bytes().to_vec();
            tail.extend_from_slice(&[1, 2, 3]);
            v.put_pod_tail(
                tag::CANDIDATE,
                &CandidateRec {
                    index: 0,
                    flags: 0,
                    latency_ms: 0,
                    budget_remaining_micros: 0,
                    error_rate_ppm: 0,
                    breaker: 0,
                    rate_headroom_ppm: 0,
                    latency_p95_ms: 0,
                    weight: 1,
                    available_concurrency: 1,
                },
                &tail,
            )
            .unwrap();
        }),
    ));
    out
}

/// Every settings document core can bind: valid, legacy-shaped and refused.
const SETTINGS: [&[u8]; 17] = [
    b"{}",
    b"",
    b"  ",
    b"{\"expected_units\":{\"work\":2.0}}",
    b"{\"expected_units\":{}}",
    b"{\"expected_units\":{\"work\":3,\"input\":0.5}}",
    b"{\"policy\":\"cheapest\"}",
    b"{\"policy\":\"fastest\",\"expected_units\":{\"work\":1e2}}",
    b"{\"policy\":\"weighted\"}",
    b"{\"policy\":null}",
    b"{\"policy\":3}",
    b"{\"expected_units\":{\"\":1}}",
    b"{\"expected_units\":{\"a\":-1}}",
    b"{\"expected_units\":{\"a\":\"x\"}}",
    b"{\"bogus\":1}",
    b"[1]",
    b"{\"policy\":",
];

#[test]
fn the_wire_is_the_recorded_golden() {
    let views = views();
    let calls: Vec<(u32, &[u8])> = views.iter().map(|(p, v)| (*p, v.as_slice())).collect();
    let mut wire = String::new();
    for settings in SETTINGS {
        wire.push_str("# settings ");
        wire.push_str(&String::from_utf8_lossy(settings));
        wire.push('\n');
        wire += &golden::hook(&busbar_hook_ranking::PLUGIN, settings, &calls, |_| {
            Vec::new()
        });
    }
    assert!(
        wire == std::hint::black_box(include_str!("wire_golden.txt")),
        "the wire moved; this image answers:\n<<<GOLDEN\n{wire}GOLDEN>>>"
    );
}
