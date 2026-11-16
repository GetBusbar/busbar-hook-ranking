// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The SDK's conformance suites over this plugin (ABI-MIN3-INTERFACE §14): the hook suite's generic and hook
//! cases, and `migrate`, which `open`s an older bag through the registry and compares the settled answer. The
//! suites run the linked `PLUGIN` and, in CI, the release cdylib `BUSBAR_PLUGIN_CDYLIB` names, built in its own
//! step with no dev units. This plugin needs nothing from the host, so every `FakeNeeds` is empty.

use busbar_hook_ranking_plugin::PLUGIN;
use busbar_plugin_abi::fail::refused::R_CONFIG;
use busbar_plugin_test::fake_needs::FakeNeeds;
use busbar_plugin_test::suites::{self, MigrateExpect};

/// The hook suite over a current bag (the strategy is the view's word, so the bag holds no `policy`).
#[test]
fn the_hook_suite_passes() {
    suites::hook(
        &PLUGIN,
        br#"{"expected_units":{"input":2.5}}"#,
        FakeNeeds::new(),
    );
}

/// The hook suite over the empty bag, the most common one.
#[test]
fn the_hook_suite_passes_on_an_empty_bag() {
    suites::hook(&PLUGIN, b"{}", FakeNeeds::new());
}

/// A 1.5.5 bag converts on `open`: `policy` is dropped, `expected_units` kept, and the canonical bag is the
/// settled answer (no CORE_CFG: this plugin files nothing with core).
#[test]
fn a_1_5_5_bag_is_converted_by_open() {
    suites::migrate(
        &PLUGIN,
        br#"{"policy":"cheapest","expected_units":{"input":2.5}}"#,
        FakeNeeds::new(),
        MigrateExpect::Settled {
            config: Some(br#"{"expected_units":{"input":2.5}}"#),
            core_cfg: &[],
        },
    );
    suites::migrate(
        &PLUGIN,
        br#"{"policy":"usage"}"#,
        FakeNeeds::new(),
        MigrateExpect::Settled {
            config: Some(b"{}"),
            core_cfg: &[],
        },
    );
}

/// A current bag is canonical already: nothing is written back.
#[test]
fn a_current_bag_settles_nothing() {
    suites::migrate(
        &PLUGIN,
        br#"{"expected_units":{"input":2.5}}"#,
        FakeNeeds::new(),
        MigrateExpect::Settled {
            config: None,
            core_cfg: &[],
        },
    );
}

/// A 1.5.5 bag naming a strategy this plugin never claimed is refused, as 1.5.5 refused it.
#[test]
fn a_1_5_5_bag_with_an_unknown_strategy_is_refused() {
    suites::migrate(
        &PLUGIN,
        br#"{"policy":"weighted"}"#,
        FakeNeeds::new(),
        MigrateExpect::Refused(R_CONFIG),
    );
}
