// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! THE RANKING HOOK'S OPEN REFUSALS AND CODE, BOTH WAYS (the linked door and the dropped-in cdylib,
//! through the one loader, driven by the SDK safe test host).
//!
//! The `configure` ack/NACK, checkpoint, stale-push and diagnostic cases of the former version of
//! this file are in `hook-ranking-plugin/left-out/configure_witness.rs` (see the handoff for the
//! SDK rows they need).

use std::time::Duration;

use busbar_contract::abi::host::hook::{DecideFrame, DecideView};
use busbar_contract::abi::mechanism::call::Outcome;
use busbar_contract::hook_calls::{Answered, HookCalls};
use busbar_contract::hooks::{Candidate, RoutingContext, RoutingRequest};
use busbar_contract::SignalBag;
use busbar_plugin_test::{both, Hook, Host};

/// The dropped-in image's library (this repository's one cdylib).
const LIB: &str = "busbar_hook_ranking_plugin";

/// One `decide` over two candidates, idx 0 cheaper and idx 1 faster: the order written.
fn order(rt: &tokio::runtime::Runtime, p: &impl HookCalls) -> Vec<usize> {
    let request = RoutingRequest {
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
    };
    let candidate = |idx, cost, latency| Candidate {
        idx,
        model: "m",
        provider: "p",
        weight: 1,
        context_max: None,
        tier: None,
        cost_per_mtok: Some(cost),
        tags: &[],
        latency_ms: Some(latency),
        available_concurrency: 1,
        budget_remaining: None,
        rate_headroom: None,
        signals: {
            use busbar_contract::signal::route_cost::{append, Term};
            let mut signals = SignalBag::new();
            append(
                &mut signals,
                [Term {
                    class: "work",
                    price_per_unit: Some(cost),
                    expected_units: 1.0,
                }],
            );
            signals
        },
    };
    let candidates = [candidate(0, 1.0, 900.0), candidate(1, 9.0, 10.0)];
    let ctx = RoutingContext {
        pool: "p",
        budget_remaining: None,
        budget: &[],
    };
    let frame = DecideFrame::first(DecideView::build(&request, &candidates, &ctx));
    match rt.block_on(p.decide(frame, Duration::from_secs(10))) {
        Answered::Answer {
            outcome,
            out,
            frame,
            ..
        } => {
            assert_eq!(outcome, Outcome::Ready);
            frame.order(out.order_written)
        }
        Answered::TimedOut => panic!("decide timed out"),
        Answered::Broken(why) => panic!("decide broke: {why}"),
    }
}

fn host() -> Host {
    Host::new(busbar_contract::services::test_caller_binding())
}

fn is_refused<T>(opened: &Result<T, busbar_plugin_test::Refused>) -> bool {
    matches!(opened, Err(busbar_plugin_test::Refused::Open(_)))
}

#[test]
fn open_refuses_unclaimed_policy_spellings_and_null_both_ways() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime");
    let host = host();
    both::<Hook>(LIB, busbar_hook_ranking::linked::door, |image, img| {
        for policy in [
            serde_json::json!("weighted"),
            serde_json::json!("Cheapest"),
            serde_json::json!(" cheapest"),
            serde_json::json!("cheapest "),
            serde_json::json!(""),
            serde_json::Value::Null,
        ] {
            let settings = serde_json::json!({"policy": policy}).to_string();
            let refused = host.hook(img.clone(), "ranking", settings.as_bytes());
            assert!(
                is_refused(&refused),
                "{settings} must open FAILED ({image})"
            );
            let opened = host
                .hook(img.clone(), "ranking", br#"{"policy":"cheapest"}"#)
                .unwrap_or_else(|e| panic!("{image}: cheapest opens: {e:?}"));
            assert_eq!(order(&rt, &opened), vec![0, 1]);
        }
    });
}

/// The refusal's code is declared: `declares.json` carries 7150 as an actionable diagnostic.
#[test]
fn the_configure_refusal_code_is_declared() {
    let declares: serde_json::Value =
        serde_json::from_str(include_str!("../../hook-ranking/declares.json")).unwrap();
    let diags = declares["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0]["code"], 7150);
    assert_eq!(format!("BUSBAR-{}", diags[0]["code"]), "BUSBAR-7150");
    assert_eq!(diags[0]["severity"], "actionable");
    assert_eq!(diags[0]["since"], "1.6.0");
}
