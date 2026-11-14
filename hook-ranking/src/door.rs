// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 Busbar Inc and contributors

//! THE DOOR: the ranking hook on the hook kind's memory ABI (`hook_door!`), on the SDK's safe
//! surface. No `unsafe` here.
//!
//! * `open` reads a `policy` from [`crate::WORDS`] and an optional `expected_units` map keyed by
//!   opaque billing class. Other keys, a non-object document, a non-string policy or an invalid
//!   `expected_units` map (including one too large for the complete configure checkpoint) refuse
//!   in words, as does an unknown word. An empty document is `{}`, so
//!   it refuses as a missing policy.
//! * `configure` validates the pushed map in `open`'s grammar (with `policy` optional) before
//!   comparing versions: a map this hook refuses is a NACK, even when stale, whose reason is
//!   written to its log under [`CONFIGURE_REFUSED`]. A valid version older than the last applied
//!   version is acknowledged without being applied. Equal or newer valid pushes commit on ack:
//!   absent fields retain their live values; a policy/profile update becomes live together. An
//!   empty `expected_units` object restores plane defaults. Every acknowledged push returns the
//!   complete configuration checkpoint. The SDK refuses a non-object push before calling this
//!   hook, without its diagnostic.
//! * `decide` ranks the view's candidates by the live strategy (`cheapest` with the live
//!   expected-units profile). It reads no prompt and no caller (the Statement's tail asks for
//!   none) and never pends: no need is declared.
//! * `transform` / `notify` / `status` / `describe` are the SDK's defaults.
//!
//! The Statement claims the strategy words ([`crate::WORDS`]) as hook word marks.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use busbar_contract::abi::hook::{Tail, CLASS_GATE, PROMPT_NO, USER_NO};
use busbar_contract::abi::mechanism::door::{MarkWord, Rewrite, Statement, MARK_WORD_HOOK};
use busbar_contract::abi::sdk::door::{abi_str, alias, statement};
use busbar_contract::abi::sdk::exchange::Op;
use busbar_contract::abi::sdk::hook::{
    statement_with_tail, tail, ConfigureCheckpoint, Decoded, Hook, Verdict,
};

pub use crate::settings::Open;
// The tests beside the door open hooks through the trait.
use crate::settings::{Configuration, Settings};
use crate::{rank_index, ALIAS, NAME, STRATEGY_CHEAPEST, WORDS};
#[cfg(test)]
use busbar_contract::abi::sdk::hook::HookOpen;

/// How many ops one instance holds in flight; the host clamps. Ranking is CPU-only.
pub const MAX_INFLIGHT: u32 = 64;

/// An order gate that reads neither the prompt nor the caller.
pub(crate) const TAIL: &Tail = &tail(CLASS_GATE, PROMPT_NO, USER_NO);

const fn word(w: &'static str) -> MarkWord {
    MarkWord {
        class: MARK_WORD_HOOK,
        _reserved: 0,
        word: abi_str(w),
    }
}

/// The hook words, one mark each: built from [`WORDS`] by mapping, so a word added there is claimed
/// here (and `rank` must answer it: `rank_knows_its_words_and_no_others` iterates [`WORDS`]).
const fn marks() -> [MarkWord; WORDS.len()] {
    let mut out = [word(WORDS[0]); WORDS.len()];
    let mut i = 1;
    while i < WORDS.len() {
        out[i] = word(WORDS[i]);
        i += 1;
    }
    out
}

pub(crate) const MARKS: &[MarkWord] = &marks();

/// The module name an operator writes, as the alias the registry holds beside [`NAME`].
pub(crate) const REWRITES: &[Rewrite] = &[alias(ALIAS)];

/// The catalogue code a refused `configure` is raised under (declared in `declares.json`).
pub(crate) const CONFIGURE_REFUSED: &str = "BUSBAR-7150";

busbar_contract::statement_extensions!(
    EXTENSIONS: [
        (
            busbar_contract::abi::mechanism::extensions::EXT_DECLARES,
            include_bytes!("../declares.json")
        ),
    ]
);

/// The Statement: name, version, the hook tail, the alias and the claimed [`WORDS`].
pub const STATEMENT: Statement = Statement {
    settings_schema: busbar_contract::abi::mechanism::call::Blob::json(include_bytes!(
        "../settings.schema.json"
    )),
    extensions: EXTENSIONS,
    rewrites: REWRITES.as_ptr(),
    rewrites_len: REWRITES.len(),
    mark_words: MARKS.as_ptr(),
    mark_words_len: MARKS.len(),
    ..statement_with_tail(
        statement(NAME, env!("CARGO_PKG_VERSION"), MAX_INFLIGHT),
        TAIL,
    )
};

/// Set beside the strategy index in [`Ranking`]'s atomic when the live expected-units profile is
/// known to be EMPTY (plane defaults). Only `open` and an applied configure set it, from the
/// profile they install, in the same store as the index, so one load reads a consistent
/// strategy/profile pair; a clear bit only means "read the profile under the mutex".
const UNITS_EMPTY: usize = 1 << (usize::BITS - 1);

/// The atomic state for strategy `index` with `units` live.
pub(crate) fn state(index: usize, units: &BTreeMap<String, f64>) -> usize {
    if units.is_empty() {
        index | UNITS_EMPTY
    } else {
        index
    }
}

/// One opened ranking: its strategy index (with [`UNITS_EMPTY`]) and the last applied version
/// with its immutable expected-units profile. Cheapest over plane defaults and every other
/// strategy read only the atomic; cheapest with an override profile snapshots strategy and
/// profile under the configure mutex, then releases it before sorting. No logging or foreign call
/// runs under this mutex.
#[derive(Debug)]
pub struct Ranking(pub(crate) AtomicUsize, pub(crate) Mutex<Configuration>);

impl Ranking {
    pub(crate) fn index(&self) -> usize {
        self.0.load(Ordering::Acquire) & !UNITS_EMPTY
    }

    pub(crate) fn word(&self) -> &'static str {
        WORDS[self.index()]
    }
}

impl Hook for Ranking {
    fn decide(
        &self,
        view: &Decoded<'_>,
        _: &Op<'_, busbar_contract::plugin::markers::HookKind>,
    ) -> Poll<Verdict> {
        let live = self.0.load(Ordering::Acquire);
        let index = live & !UNITS_EMPTY;
        if index != STRATEGY_CHEAPEST || live & UNITS_EMPTY != 0 {
            // Plane defaults (or a strategy that reads no profile): no lock, no refcount.
            return Poll::Ready(rank_index(index, &view.candidates, &BTreeMap::new()));
        }
        let (index, expected_units) = {
            let applied = self.1.lock().unwrap_or_else(|e| e.into_inner());
            (self.index(), Arc::clone(&applied.expected_units))
        };
        Poll::Ready(rank_index(index, &view.candidates, &expected_units))
    }

    fn configure(&self, settings: &Settings, version: u64) -> Result<(), String> {
        self.apply_configuration(settings, version).map(|_| ())
    }

    fn configure_checkpoint(
        &self,
        settings: &Settings,
        version: u64,
    ) -> Result<Option<ConfigureCheckpoint>, String> {
        self.apply_configuration(settings, version).map(Some)
    }
}

busbar_contract::hook_door! {
    open: Open,
    statement: STATEMENT,
}

#[cfg(test)]
#[path = "tests/door_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/settings_schema_tests.rs"]
mod settings_schema_tests;
