// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! THE RANKING HOOK'S CONFORMANCE: its door, BOTH WAYS (#2 rule (1): compiled in or dropped in,
//! one contract, one loading path), and RANKING NEVER PENDS (ARCHITECT Q-SO9).
//!
//! The doors are loaded and driven through the SDK safe test host (`busbar_plugin_test`): the
//! linked door (`linked::door`) and this crate's dropped-in image (its built cdylib, the same door
//! behind `export_door!`), each admitted through the one loader.
//!
//! * [`the_linked_and_the_dropped_in_door_rank_every_shape_the_same`]: both doors run ONE script,
//!   a refused open, then every strategy word opened and asked to `decide` over every candidate
//!   shape the ranking parity cases use. The two transcripts (outcome, verbs, the order written)
//!   must be identical.
//! * RED ARM, kept: [`red_a_door_that_ranks_the_other_way_answers_differently`] runs the same script
//!   over the same door with its verdict reversed. Its transcript differs at the orders, so a door
//!   that ranked differently cannot pass for this one.
//! * [`every_strategy_word_answers_decide_ready_on_the_first_poll_never_pending`]: through both
//!   doors, `decide` answers READY for every word and shape. Ranking is pure compute: an answer of
//!   PENDING would hand the call to the dispatcher's deadline, where 1.5.5's in-process ranking
//!   could never time out.
//!
//! The recipe-signal, lifecycle and raw-`DecideIn` cases of the former version of this file are in
//! `hook-ranking/left-out/door_witness.rs` (see the handoff for the SDK rows they need).

use std::task::Poll;
use std::time::Duration;

use crate::WORDS;
use busbar_contract::abi::hook::{VERB_ABSTAIN, VERB_PREFER};
use busbar_contract::abi::host::hook::{DecideFrame, DecideView};
use busbar_contract::abi::mechanism::call::Outcome;
use busbar_contract::abi::sdk::exchange::Op;
use busbar_contract::abi::sdk::hook::{
    Decoded, DecodedCandidate, Hook as HookImpl, HookOpen, Verdict,
};
use busbar_contract::hook_calls::{Answered, HookCalls};
use busbar_contract::hooks::{Candidate, RoutingContext, RoutingRequest};
use busbar_contract::SignalBag;
use busbar_plugin_test::{
    both, rendering_of, Auth, Export, Hook, Host, Image, LoadError, Plane, Refused, Secret,
    StoreV4, Transport,
};

/// The dropped-in image's library (this repository's one cdylib).
const LIB: &str = "busbar_hook_ranking_plugin";

fn host() -> Host {
    Host::new(busbar_contract::services::test_caller_binding())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime")
}

/// The linked door, as a hook image.
fn linked() -> Image<Hook> {
    Image::linked(crate::linked::door)
}

/// This crate's dropped-in image, the freshly built cdylib (`busbar_hook_ranking_plugin`) named by
/// the absolute `BUSBAR_PLUGIN_CDYLIB` path, admitted against the Statement the linked door
/// renders. A missing artifact is a failure, never a skip: this IS the dropped-in door's proof.
fn dropped() -> Image<Hook> {
    Image::cdylib(LIB, crate::linked::door)
}

/// `img` opened over `settings`.
fn open(host: &Host, img: Image<Hook>, settings: &str) -> Result<impl HookCalls, Refused> {
    host.hook(img, "ranking", settings.as_bytes())
}

/// The outcome of an open: READY, or the FAILED a refusal answers.
fn outcome_of<T>(opened: &Result<T, Refused>) -> Outcome {
    match opened {
        Ok(_) => Outcome::Ready,
        Err(_) => Outcome::Failed,
    }
}

fn request() -> RoutingRequest<'static> {
    RoutingRequest {
        request_id: 1,
        pool: "p",
        ingress_protocol: "wire-a",
        requested_model: None,
        message_count: 1,
        tool_count: 0,
        has_tools: false,
        total_chars: 10,
        system_chars: 0,
        max_tokens: None,
        stream: false,
        prompt: None,
        identity: None,
        signals: SignalBag::new(),
        session: None,
    }
}

/// `(idx, cost, latency, concurrency, rate headroom)`.
type Row = (usize, Option<f64>, Option<f64>, usize, Option<f64>);

/// The candidate shapes the ranking parity cases rank: signals present, partly absent, all absent,
/// a non-finite key, all saturated, one member, none.
const SHAPES: &[&[Row]] = &[
    &[
        (0, Some(15.0), Some(120.0), 2, Some(0.10)),
        (1, Some(3.0), Some(40.0), 9, Some(0.90)),
        (2, None, None, 5, None),
    ],
    &[(0, None, None, 1, None), (1, None, None, 1, None)],
    &[
        (0, Some(f64::NAN), Some(f64::INFINITY), 0, Some(f64::NAN)),
        (1, Some(1.0), None, 0, None),
    ],
    &[(0, Some(5.0), Some(30.0), 3, Some(0.5))],
    &[],
];

fn cost_signal(price: Option<f64>) -> SignalBag {
    use busbar_contract::signal::route_cost::{append, Term};
    let mut signals = SignalBag::new();
    append(
        &mut signals,
        [Term {
            class: "work",
            price_per_unit: price,
            expected_units: 1.0,
        }],
    );
    signals
}

fn candidates(rows: &[Row]) -> Vec<Candidate<'static>> {
    rows.iter()
        .map(|&(idx, cost, lat, conc, rate)| Candidate {
            idx,
            model: "m",
            provider: "p",
            weight: 1,
            context_max: None,
            tier: None,
            cost_per_mtok: cost,
            tags: &[],
            latency_ms: lat,
            available_concurrency: conc,
            budget_remaining: None,
            rate_headroom: rate,
            signals: cost_signal(cost),
        })
        .collect()
}

fn ctx() -> RoutingContext<'static> {
    RoutingContext {
        pool: "p",
        budget_remaining: None,
        budget: &[],
    }
}

/// One `decide` over `rows`: its outcome, verbs and the order it wrote.
fn decide(
    rt: &tokio::runtime::Runtime,
    p: &impl HookCalls,
    rows: &[Row],
) -> (Outcome, u32, Vec<usize>) {
    let frame = DecideFrame::first(DecideView::build(&request(), &candidates(rows), &ctx()));
    match rt.block_on(p.decide(frame, Duration::from_secs(10))) {
        Answered::Answer {
            outcome,
            out,
            frame,
            ..
        } => (outcome, out.verbs, frame.order(out.order_written)),
        Answered::TimedOut => panic!("decide timed out"),
        Answered::Broken(why) => panic!("decide broke: {why}"),
    }
}

/// THE SCRIPT over the door `load` binds, one line per answer: an open that names no strategy,
/// then every strategy word opened and asked to rank every shape.
fn script(load: impl Fn() -> Image<Hook>) -> Vec<String> {
    let rt = runtime();
    let host = host();
    let mut lines = vec![format!(
        "open nope: {:?}",
        outcome_of(&open(&host, load(), r#"{"policy": "nope"}"#))
    )];
    for word in WORDS {
        let p = open(&host, load(), &format!(r#"{{"policy": "{word}"}}"#));
        lines.push(format!("open {word}: {:?}", outcome_of(&p)));
        let p = p.unwrap_or_else(|e| panic!("{word} opens: {e:?}"));
        for (n, rows) in SHAPES.iter().enumerate() {
            let (outcome, verbs, order) = decide(&rt, &p, rows);
            lines.push(format!(
                "{word} shape {n}: {outcome:?} verbs={verbs:#x} order={order:?}"
            ));
        }
    }
    lines
}

/// The order the pure ranking function gives `word` over `rows`: `Some(order)` for a Prefer, `None`
/// for an Abstain.
fn expected_order(word: &str, rows: &[Row]) -> Option<Vec<usize>> {
    let decoded: Vec<DecodedCandidate<'static>> = rows
        .iter()
        .map(|&(idx, cost, lat, conc, rate)| DecodedCandidate {
            idx,
            model: "m".into(),
            provider: "p".into(),
            weight: 1,
            context_max: None,
            tier: None,
            cost_per_mtok: cost,
            tags: Vec::new(),
            latency_ms: lat,
            available_concurrency: conc,
            budget_remaining: None,
            rate_headroom: rate,
            signals: cost_signal(cost),
        })
        .collect();
    match crate::rank(word, &decoded) {
        Some(Verdict::Prefer(order)) => Some(order),
        None | Some(Verdict::Abstain) => None,
        Some(other) => panic!("rank answered {other:?}"),
    }
}

#[test]
fn the_linked_and_the_dropped_in_door_rank_every_shape_the_same() {
    let linked = script(linked);
    assert_eq!(
        linked[0], "open nope: Failed",
        "a word no strategy spells opens nothing"
    );
    // Every word's open -> decide wiring is pinned to the pure ranking function, so a door that
    // wired a word to the wrong strategy (the same in both doors) cannot pass on parity alone.
    let verbs_of = |line: &str| -> String {
        let at = line.find("verbs=").expect("verbs in line") + "verbs=".len();
        line[at..].split(' ').next().unwrap().to_string()
    };
    let (mut abstain_verbs, mut prefer_verbs) = (Vec::new(), Vec::new());
    for word in WORDS {
        for (n, rows) in SHAPES.iter().enumerate() {
            let want = expected_order(word, rows);
            let prefix = format!("{word} shape {n}: ");
            let line = linked
                .iter()
                .find(|l| l.starts_with(&prefix))
                .unwrap_or_else(|| panic!("no line for {prefix}: {linked:#?}"));
            let order = want.clone().unwrap_or_default();
            assert!(
                line.ends_with(&format!("order={order:?}")),
                "{line} (want order={order:?})"
            );
            match want {
                None => abstain_verbs.push(verbs_of(line)),
                Some(_) => prefer_verbs.push(verbs_of(line)),
            }
        }
    }
    // An Abstain and a Prefer are told apart by the verbs the door writes, not by the order alone:
    // a door answering Prefer([]) where rank Abstains must fail here.
    assert!(!abstain_verbs.is_empty(), "no shape abstains");
    assert!(!prefer_verbs.is_empty(), "no shape prefers");
    assert!(
        abstain_verbs.iter().all(|v| *v == abstain_verbs[0]),
        "every Abstain writes the same verbs: {abstain_verbs:?}"
    );
    assert!(
        prefer_verbs.iter().all(|v| *v != abstain_verbs[0]),
        "a Prefer writes verbs unlike an Abstain ({abstain_verbs:?}): {prefer_verbs:?}"
    );
    assert_eq!(script(dropped), linked, "the dropped-in door");
}

/// Absolute results through each loading path: agreement alone could preserve the same wrong
/// direction in both doors. These expectations include absent signals, NaN, ties and empty pools.
#[test]
fn every_strategy_has_its_expected_orders_through_both_doors() {
    const EXPECTED: [(&str, [&[usize]; 5]); 4] = [
        ("cheapest", [&[1, 0, 2], &[], &[1, 0], &[0], &[]]),
        ("fastest", [&[1, 0, 2], &[], &[0, 1], &[0], &[]]),
        ("least_busy", [&[1, 2, 0], &[0, 1], &[0, 1], &[0], &[]]),
        ("usage", [&[1, 0, 2], &[], &[0, 1], &[0], &[]]),
    ];
    let rt = runtime();
    let host = host();
    both::<Hook>(LIB, crate::linked::door, |image, img| {
        for (word, orders) in EXPECTED {
            let opened = open(&host, img.clone(), &format!(r#"{{"policy":"{word}"}}"#));
            assert_eq!(outcome_of(&opened), Outcome::Ready, "{image}: {word} opens");
            let p = opened.unwrap_or_else(|e| panic!("{image}: {word}: {e:?}"));
            for (shape, (rows, order)) in SHAPES.iter().zip(orders).enumerate() {
                let verb = if order.is_empty() {
                    VERB_ABSTAIN
                } else {
                    VERB_PREFER
                };
                assert_eq!(
                    decide(&rt, &p, rows),
                    (Outcome::Ready, verb, order.to_vec()),
                    "{image}: {word}, shape {shape}"
                );
            }
        }
    });
}

/// The ranking door with its verdict REVERSED: the same Statement, the same strategies, every
/// preferred order read back to front. The red arm's door.
mod reversed {
    use super::{Decoded, HookImpl, HookOpen, Op, Poll, Verdict};

    struct Reversed(Box<dyn HookImpl>);

    impl HookImpl for Reversed {
        fn decide(
            &self,
            view: &Decoded<'_>,
            op: &Op<'_, busbar_contract::plugin::markers::HookKind>,
        ) -> Poll<Verdict> {
            self.0.decide(view, op).map(|v| match v {
                Verdict::Prefer(mut order) => {
                    order.reverse();
                    Verdict::Prefer(order)
                }
                other => other,
            })
        }
    }

    pub struct Open;

    impl HookOpen for Open {
        fn open(settings: &str) -> Result<Box<dyn HookImpl>, String> {
            crate::door::Open::open(settings).map(|h| Box::new(Reversed(h)) as Box<dyn HookImpl>)
        }
    }

    busbar_contract::hook_door! {
        open: Open,
        statement: crate::door::STATEMENT,
    }
}

#[test]
fn red_a_door_that_ranks_the_other_way_answers_differently() {
    let honest = script(linked);
    let red = script(|| Image::linked(reversed::door));
    assert_eq!(red.len(), honest.len());
    let differ: Vec<(&String, &String)> = honest.iter().zip(&red).filter(|(a, b)| a != b).collect();
    assert!(
        !differ.is_empty(),
        "a reversed ranking must answer differently"
    );
    assert!(
        differ.iter().all(|(a, _)| a.contains(" shape ")),
        "the two differ at the orders, nowhere else: {differ:#?}"
    );
}

#[test]
fn every_strategy_word_answers_decide_ready_on_the_first_poll_never_pending() {
    let rt = runtime();
    let host = host();
    both::<Hook>(LIB, crate::linked::door, |image, img| {
        for word in WORDS {
            let opened = open(&host, img.clone(), &format!(r#"{{"policy": "{word}"}}"#));
            assert_eq!(outcome_of(&opened), Outcome::Ready, "{image}: {word}");
            let p = opened.unwrap_or_else(|e| panic!("{image}: {word}: {e:?}"));
            for rows in SHAPES {
                let (outcome, ..) = decide(&rt, &p, rows);
                assert_eq!(
                    outcome,
                    Outcome::Ready,
                    "{image}: `{word}` must answer READY on its first poll (pure compute), never \
                     {outcome:?}, over {} candidates",
                    rows.len()
                );
            }
        }
    });
}

/// THE RENDERED STATEMENT CLAIMS THE FOUR WORDS, as hook word marks, in [`WORDS`]' order: the
/// rendering carries the mark count and then, per mark, its class (`MARK_WORD_HOOK`), the word's
/// length and the word.
#[test]
fn the_rendered_statement_claims_every_word_as_a_hook_mark() {
    use busbar_contract::abi::mechanism::door::MARK_WORD_HOOK;
    let rendering = rendering_of(crate::linked::door).expect("the door renders");
    let mut want = Vec::new();
    want.extend_from_slice(&(WORDS.len() as u32).to_le_bytes());
    for w in WORDS {
        want.extend_from_slice(&MARK_WORD_HOOK.to_le_bytes());
        want.extend_from_slice(&(w.len() as u32).to_le_bytes());
        want.extend_from_slice(w.as_bytes());
    }
    assert!(
        rendering.windows(want.len()).any(|w| w == want.as_slice()),
        "the word marks are not in the rendering: {:?}",
        String::from_utf8_lossy(&rendering)
    );
}

#[test]
fn declared_needs_and_requested_profile_match_the_actual_ranking_image() {
    assert!(
        !(cfg!(debug_assertions) && std::env::var_os("BUSBAR_EXPECT_RELEASE").is_some()),
        "BUSBAR_EXPECT_RELEASE requires cargo test --release"
    );
    let declared: serde_json::Value =
        serde_json::from_str(include_str!("../../declares.json")).unwrap();
    assert!(declared
        .get("needs")
        .is_none_or(|needs| needs.as_array().is_some_and(Vec::is_empty)));
    let statement = rendering_of(crate::linked::door).expect("actual ranking Statement");
    assert!(busbar_contract::abi::mechanism::rendering::read(&statement)
        .unwrap()
        .needs
        .is_empty());
    // The dropped image is admitted only against the linked rendering, so it states the same needs;
    // both images load as the hook kind.
    let host = host();
    both::<Hook>(LIB, crate::linked::door, |image, img| {
        open(&host, img, r#"{"policy":"cheapest"}"#)
            .unwrap_or_else(|e| panic!("{image} loads as a hook: {e:?}"));
    });
}

/// Both origins of the ranking image refused as `$k`: the Statement states the hook kind.
macro_rules! refused_as {
    ($($k:ty => $code:ident),+ $(,)?) => {$({
        use busbar_contract::abi::mechanism::KindCode;
        let want = Some(Refused::Load(LoadError::ManifestKind {
            stated: KindCode::Hook,
            want: KindCode::$code,
        }));
        let h = host();
        assert_eq!(
            h.open(Image::<$k>::linked(crate::linked::door), "ranking", b"{}")
                .map(|_| ())
                .err(),
            want.clone(),
            "linked as {}",
            stringify!($k)
        );
        assert_eq!(
            h.open(Image::<$k>::cdylib(LIB, crate::linked::door), "ranking", b"{}")
                .map(|_| ())
                .err(),
            want,
            "dropped as {}",
            stringify!($k)
        );
    })+};
}

#[test]
fn the_actual_image_is_refused_as_every_other_kind_through_both_origins() {
    refused_as! {
        Auth => Auth,
        Export => Export,
        Plane => Plane,
        Secret => Secret,
        StoreV4 => Store,
        Transport => Transport,
    }
}
