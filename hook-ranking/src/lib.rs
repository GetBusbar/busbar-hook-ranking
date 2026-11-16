// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! The RANKING hook: `cheapest` / `fastest` / `least_busy` / `usage`, each a small sync sort over the
//! candidates a POINT_ROUTE view carries ([`rank`]). A `kind: hook` plugin on the MIN-3 interface
//! (ABI-MIN3-INTERFACE §8.4): `Hook::on` answers `VERDICT` + `ORDER`, `describe` declares the four strategy
//! words (`D_WORD`), and the strategy a call ranks by is the view's `FACT_TEXT(S_ROUTING_POLICY)`, never a
//! setting. `weighted` is NOT a word of this plugin: it is the engine's non-removable inline SWRR floor.
//!
//! The only setting is `expected_units`, an optional map of per-class expected-unit overrides for `cheapest`.
//! A 1.5.5 bag also carried `policy`; [`migrate`] drops it inside `open`, and `settled` hands the canonical
//! bag back (IF §7.2). Pushed configuration is core's reconfigure (`check`, then a new `open`): this plugin
//! has no configure, checkpoint or version-ordering code of its own.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![deny(missing_docs)]

mod migrate;
// busbar:request-path
#[cfg_attr(
    not(test),
    deny(
        clippy::disallowed_macros,
        clippy::disallowed_methods,
        clippy::disallowed_types,
        clippy::redundant_clone,
        clippy::format_push_string,
        clippy::needless_collect,
        clippy::or_fun_call,
        clippy::needless_pass_by_value,
        clippy::allow_attributes,
        clippy::allow_attributes_without_reason
    )
)]
mod rank;
mod settings;

use std::collections::BTreeMap;

use busbar_plugin_abi::fail::Fail;
use busbar_plugin_abi::hook::{self, Hook};
use busbar_plugin_abi::host::Host;
use busbar_plugin_abi::need::ChainBytes;
use busbar_plugin_abi::plugin::{Describe, Endpoints, Open};
use busbar_plugin_abi::records::{settled, Full, Out};
use busbar_plugin_abi::types::Bytes;

/// The error numbers this plugin raises (D_ERRORS; the docs are `docs/diagnostics.json`): a settings document
/// `check` or `open` refused. Strictly ascending.
pub const ERRORS: &[u16] = &[ERROR_SETTINGS_REFUSED];

/// 7150: the settings were refused (an unknown key, a non-string `policy`, a strategy word the plugin does not
/// claim, or an invalid `expected_units` map).
pub(crate) const ERROR_SETTINGS_REFUSED: u16 = 7150;

/// The alias an operator's 1.5.x `module:` names this plugin by (a `former_names` word), and the prefix of its
/// settings refusals.
pub(crate) const ALIAS: &str = "ranking";

/// The settings schema (D_SCHEMA): every shape `check` accepts, the 1.5.5 `policy` key included.
const SETTINGS_SCHEMA: &str = include_str!("../settings.schema.json");

/// One opened ranking: the live per-class expected-units overrides (empty = plane defaults), and the canonical
/// bag `settled` returns when the bag `open` read was a 1.5.5 shape.
#[derive(Debug)]
pub struct Ranking {
    expected_units: BTreeMap<String, f64>,
    canonical: Option<Vec<u8>>,
}

impl Hook for Ranking {
    /// POINT_ROUTE: rank the view's candidates by the strategy word it carries. It reads no prompt, no body
    /// and no caller (no `FB_*` fact is declared), and never needs I/O. Any other point is not this plugin's
    /// (it is declared only for POINT_ROUTE) and answers `Abstain`.
    fn on(&self, _h: &Host, point: u32, view: Bytes<'_>, out: &mut Out<'_>) -> Result<(), Fail> {
        if point == hook::POINT_ROUTE {
            rank::answer(view.get(), &self.expected_units, out)
        } else {
            rank::write(out, &rank::Verdict::Abstain).map_err(Fail::from)
        }
    }
}

impl Open for Ranking {
    /// Reads the settings (any shape [`migrate`] supports), converting a 1.5.5 bag on the way. No Need.
    async fn open(_h: &'static Host, config: ChainBytes) -> Result<Self, Fail> {
        let loaded = config.with(settings::load)?;
        Ok(Ranking {
            expected_units: loaded.expected_units,
            canonical: loaded.canonical,
        })
    }

    /// The canonical bag, only when `open` converted an older one (current = nothing written).
    fn settled(&self, w: &mut Out<'_>) -> Result<(), Full> {
        match &self.canonical {
            Some(bag) => settled::config(w, bag),
            None => Ok(()),
        }
    }

    /// DRY_RUN: the same parse `open` does, no state. This plugin names no endpoint.
    fn check(_h: &Host, config: &[u8], _ends: &mut Endpoints<'_>) -> Result<(), Fail> {
        settings::load(config).map(|_| ())
    }

    /// `on` is the one method; the four strategy words are declared for POINT_ROUTE.
    fn describe(d: &mut Describe<'_>) {
        d.methods(hook::M_ON);
        d.schema(SETTINGS_SCHEMA);
        d.errors(ERRORS);
        d.item(hook::tag::D_POINTS, &points(1 << hook::POINT_ROUTE));
        for word in rank::WORDS {
            d.item_text(hook::tag::D_WORD, word);
        }
    }
}

/// The body of a `D_POINTS` item: `Points { mask, _r: 0 }`, little-endian.
fn points(mask: u32) -> [u8; 8] {
    let mut body = [0_u8; 8];
    body[..4].copy_from_slice(&mask.to_le_bytes());
    body
}

busbar_plugin_abi::plugin!(Hook, Ranking, former_names: "ranking");

#[cfg(test)]
#[path = "tests/plugin_tests.rs"]
mod tests;
